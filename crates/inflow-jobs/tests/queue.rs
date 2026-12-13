//! Behavioural tests for the M2/T1 job queue (`inflow_jobs::JobQueue`).
//!
//! Every test runs against a fresh database inside an [`inflow_testkit::TempDataDir`];
//! nothing touches the real `%USERPROFILE%\.infoworld` directory. The suite
//! covers the frozen review-round-11 §2.3 contract: idempotent item and memory
//! enqueue, key conflicts, argument validation, priority/attempt ordering,
//! guarded state transitions, retry backoff (default, explicit, capped),
//! cancellation, lease renewal and reclaim, exact six-state counts, combined
//! filters with pagination, outer-transaction rollback, reopen persistence and
//! two connections claiming concurrently without duplicates.

use std::collections::HashSet;
use std::sync::{Arc, Barrier};
use std::thread;

use chrono::{DateTime, TimeZone, Utc};

use inflow_domain::enums::{JobStatus, JobSubjectType, JobType};
use inflow_domain::ids::{ItemId, JobId};
use inflow_domain::models::Item;
use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::{
    EnqueueResult, Job, JobCounts, JobListQuery, JobQueue, DEFAULT_MAX_RETRY_SECONDS,
    DEFAULT_MEMORY_ALGORITHM_VERSION, DEFAULT_MEMORY_SUBJECT_ID, DEFAULT_RETRY_BASE_SECONDS,
    LEASE_EXPIRED_CODE, LEASE_EXPIRED_MESSAGE, MAX_LEASE_SECONDS,
};
use inflow_storage::db::Db;
use inflow_storage::repositories::{get_item, insert_item, update_item};
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// fixtures and helpers
// ---------------------------------------------------------------------------

/// Fixed base timestamp (2026-05-28T08:53:20Z), in UTC microseconds.
const BASE_MICROS: i64 = 1_780_000_000_000_000;

fn ts(micros: i64) -> DateTime<Utc> {
    Utc.timestamp_micros(micros)
        .single()
        .expect("valid timestamp")
}

/// `BASE_MICROS` plus `seconds` (all test timestamps are micro-aligned).
fn at(seconds: i64) -> DateTime<Utc> {
    ts(BASE_MICROS + seconds * 1_000_000)
}

fn add(now: DateTime<Utc>, seconds: i64) -> DateTime<Utc> {
    ts(now.timestamp_micros() + seconds * 1_000_000)
}

fn fixture() -> (TempDataDir, Arc<Db>, JobQueue) {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    let queue = JobQueue::new(Arc::clone(&db));
    (dir, db, queue)
}

fn seed_item(db: &Db, revision: u32) -> Item {
    let item = Item::new(ItemId::new_v7(), "queue test item")
        .expect("valid item")
        .with_current_revision(revision)
        .expect("valid revision");
    db.write(|tx| insert_item(tx, &item)).expect("insert item");
    item
}

fn seed_deleted_item(db: &Db, deleted_at: DateTime<Utc>) -> Item {
    let item = Item::new(ItemId::new_v7(), "deleted queue item")
        .expect("valid item")
        .with_deleted_at(Some(deleted_at));
    db.write(|tx| insert_item(tx, &item)).expect("insert item");
    item
}

fn enqueue_parse(
    queue: &JobQueue,
    item: ItemId,
    key: &str,
    priority: i32,
    max_attempts: u32,
    now: DateTime<Utc>,
) -> Job {
    queue
        .enqueue(
            item,
            JobType::ParseDocument,
            priority,
            max_attempts,
            Some(key),
            now,
        )
        .expect("enqueue parse job")
        .job
}

fn claim(queue: &JobQueue, now: DateTime<Utc>, lease_seconds: u32) -> Job {
    queue
        .claim_next(now, lease_seconds, None)
        .expect("claim a job")
        .expect("a ready job")
}

fn ids(jobs: &[Job]) -> Vec<JobId> {
    jobs.iter().map(Job::id).collect()
}

fn expect_error<T: std::fmt::Debug>(result: inflow_domain::Result<T>, code: ErrorCode) -> IwError {
    let error = result.expect_err("expected an error");
    assert_eq!(error.code(), code, "unexpected error code: {error}");
    error
}

fn expect_field_error<T: std::fmt::Debug>(
    result: inflow_domain::Result<T>,
    code: ErrorCode,
    field: &str,
) -> IwError {
    let error = expect_error(result, code);
    assert_eq!(
        error.details()["field"].as_str(),
        Some(field),
        "unexpected field: {error}"
    );
    error
}

fn expect_state_error<T: std::fmt::Debug>(
    result: inflow_domain::Result<T>,
    current: &str,
    target: &str,
) -> IwError {
    let error = expect_error(result, ErrorCode::JobStateError);
    assert_eq!(
        error.details()["current_status"].as_str(),
        Some(current),
        "details: {error}"
    );
    assert_eq!(
        error.details()["target_status"].as_str(),
        Some(target),
        "details: {error}"
    );
    assert!(
        error.details()["job_id"].as_str().is_some(),
        "details: {error}"
    );
    error
}

fn expect_not_found<T: std::fmt::Debug>(result: inflow_domain::Result<T>) -> IwError {
    let error = expect_error(result, ErrorCode::JobNotFound);
    assert!(
        error.details()["job_id"].as_str().is_some(),
        "details: {error}"
    );
    error
}

// ---------------------------------------------------------------------------
// enqueue: defaults, idempotency, conflicts and validation
// ---------------------------------------------------------------------------

#[test]
fn enqueue_records_the_current_revision_and_default_key() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 3);

    let first = queue
        .enqueue(item.id(), JobType::ParseDocument, 0, 3, None, at(0))
        .expect("enqueue parse job");
    assert!(first.created);
    assert_eq!(
        first.job.idempotency_key(),
        format!("parse_document:{}:r3", item.id())
    );
    assert_eq!(first.job.status(), JobStatus::Queued);
    assert_eq!(first.job.job_type(), JobType::ParseDocument);
    assert_eq!(first.job.subject_type(), JobSubjectType::Item);
    assert_eq!(first.job.subject_id(), item.id().to_string());
    assert_eq!(first.job.item_id(), Some(item.id()));
    assert_eq!(first.job.item_revision(), Some(3));
    assert_eq!(first.job.index_generation(), None);
    assert_eq!(first.job.embedding_generation(), None);
    assert_eq!(first.job.attempts(), 0);
    assert_eq!(first.job.max_attempts(), 3);
    assert_eq!(first.job.progress(), 0);
    assert_eq!(first.job.lease_expires_at(), None);
    assert_eq!(first.job.next_attempt_at(), None);
    assert_eq!(first.job.started_at(), None);
    assert_eq!(first.job.finished_at(), None);
    assert_eq!(first.job.created_at(), at(0));
    assert_eq!(first.job.updated_at(), at(0));

    let repeated = queue
        .enqueue(item.id(), JobType::ParseDocument, 5, 7, None, at(60))
        .expect("repeat the same revision");
    assert!(!repeated.created);
    assert_eq!(repeated.job.id(), first.job.id());
    assert_eq!(repeated.job.priority(), 0);
    assert_eq!(repeated.job.max_attempts(), 3);

    let embed = queue
        .enqueue(item.id(), JobType::EmbedDocument, 0, 3, None, at(0))
        .expect("enqueue embed job");
    assert!(embed.created);
    assert_ne!(embed.job.id(), first.job.id());
    assert_eq!(
        embed.job.idempotency_key(),
        format!("embed_document:{}:r3", item.id())
    );

    let convenience = queue
        .enqueue_item(item.id(), 0, at(120))
        .expect("enqueue_item");
    assert_eq!(convenience.id(), first.job.id());
    assert_eq!(queue.count_by_status().expect("counts").queued, 2);

    let bumped = item
        .clone()
        .with_current_revision(4)
        .expect("revision bump");
    let updated = db
        .write(|tx| update_item(tx, &bumped))
        .expect("update item revision");
    assert!(updated);
    let new_revision = queue
        .enqueue(item.id(), JobType::ParseDocument, 0, 3, None, at(180))
        .expect("enqueue after the revision bump");
    assert!(new_revision.created);
    assert_ne!(new_revision.job.id(), first.job.id());
    assert_eq!(new_revision.job.item_revision(), Some(4));
    assert_eq!(
        new_revision.job.idempotency_key(),
        format!("parse_document:{}:r4", item.id())
    );
    assert_eq!(queue.count_by_status().expect("counts").queued, 3);
}

#[test]
fn enqueue_requires_a_registered_live_item() {
    let (_dir, db, queue) = fixture();
    let missing = ItemId::new_v7();
    let missing_text = missing.to_string();
    let error = expect_error(
        queue.enqueue(missing, JobType::ParseDocument, 0, 3, None, at(0)),
        ErrorCode::ItemNotFound,
    );
    assert_eq!(
        error.details()["item_id"].as_str(),
        Some(missing_text.as_str())
    );

    let deleted = seed_deleted_item(&db, at(0));
    let error = expect_error(
        queue.enqueue_item(deleted.id(), 0, at(0)),
        ErrorCode::ItemNotFound,
    );
    assert_eq!(
        error.details()["item_id"].as_str(),
        Some(deleted.id().to_string().as_str())
    );
    assert_eq!(
        queue.count_by_status().expect("counts"),
        JobCounts::default()
    );
}

#[test]
fn explicit_keys_conflict_across_items_and_types() {
    let (_dir, db, queue) = fixture();
    let item_a = seed_item(&db, 1);
    let item_b = seed_item(&db, 1);
    let first = queue
        .enqueue(
            item_a.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("shared"),
            at(0),
        )
        .expect("enqueue first");
    assert!(first.created);
    assert_eq!(first.job.idempotency_key(), "shared");

    let repeated = queue
        .enqueue(
            item_a.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("  shared  "),
            at(1),
        )
        .expect("same key, same job");
    assert!(!repeated.created);
    assert_eq!(repeated.job.id(), first.job.id());

    let first_job_text = first.job.id().to_string();
    let item_a_text = item_a.id().to_string();
    let item_b_text = item_b.id().to_string();

    let error = expect_error(
        queue.enqueue(
            item_b.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("shared"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert_eq!(
        error.details()["job_id"].as_str(),
        Some(first_job_text.as_str())
    );
    assert_eq!(error.details()["idempotency_key"].as_str(), Some("shared"));
    assert_eq!(
        error.details()["existing_item_id"].as_str(),
        Some(item_a_text.as_str())
    );
    assert_eq!(
        error.details()["requested_item_id"].as_str(),
        Some(item_b_text.as_str())
    );
    assert_eq!(
        error.details()["existing_type"].as_str(),
        Some("parse_document")
    );
    assert_eq!(
        error.details()["requested_type"].as_str(),
        Some("parse_document")
    );

    let error = expect_error(
        queue.enqueue(
            item_a.id(),
            JobType::EmbedDocument,
            0,
            3,
            Some("shared"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert_eq!(
        error.details()["existing_type"].as_str(),
        Some("parse_document")
    );
    assert_eq!(
        error.details()["requested_type"].as_str(),
        Some("embed_document")
    );

    let memory = queue
        .enqueue_memory(
            JobType::MemoryRebuild,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            Some("memory-key"),
            at(0),
        )
        .expect("enqueue memory job");
    assert!(memory.created);
    let error = expect_error(
        queue.enqueue(
            item_a.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("memory-key"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert!(error.details()["existing_item_id"].is_null());
    assert_eq!(
        error.details()["requested_item_id"].as_str(),
        Some(item_a_text.as_str())
    );
    assert_eq!(
        error.details()["existing_type"].as_str(),
        Some("memory_rebuild")
    );
}

#[test]
fn concurrent_enqueue_persists_exactly_one_job() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let threads = 8;
    let barrier = Arc::new(Barrier::new(threads));
    let mut handles = Vec::new();
    for _ in 0..threads {
        let queue = queue.clone();
        let barrier = Arc::clone(&barrier);
        let item_id = item.id();
        handles.push(thread::spawn(move || {
            barrier.wait();
            queue.enqueue(item_id, JobType::ParseDocument, 0, 3, None, at(0))
        }));
    }
    let results = handles
        .into_iter()
        .map(|handle| handle.join().expect("enqueue thread"))
        .collect::<inflow_domain::Result<Vec<EnqueueResult>>>()
        .expect("every concurrent enqueue succeeds");
    assert_eq!(results.iter().filter(|result| result.created).count(), 1);
    let job_id = results[0].job.id();
    assert!(results.iter().all(|result| result.job.id() == job_id));
    assert_eq!(queue.count_by_status().expect("counts").queued, 1);
}

#[test]
fn enqueue_rejects_invalid_arguments() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);

    expect_field_error(
        queue.enqueue(item.id(), JobType::MemoryRebuild, 0, 3, None, at(0)),
        ErrorCode::ValidationError,
        "job_type",
    );
    expect_field_error(
        queue.enqueue(item.id(), JobType::ParseDocument, 5000, 3, None, at(0)),
        ErrorCode::ValidationError,
        "priority",
    );
    expect_field_error(
        queue.enqueue(item.id(), JobType::ParseDocument, -1001, 3, None, at(0)),
        ErrorCode::ValidationError,
        "priority",
    );
    expect_field_error(
        queue.enqueue(item.id(), JobType::ParseDocument, 0, 0, None, at(0)),
        ErrorCode::ValidationError,
        "max_attempts",
    );
    expect_field_error(
        queue.enqueue(item.id(), JobType::ParseDocument, 0, 101, None, at(0)),
        ErrorCode::ValidationError,
        "max_attempts",
    );
    let long_key = "k".repeat(301);
    expect_field_error(
        queue.enqueue(
            item.id(),
            JobType::ParseDocument,
            0,
            3,
            Some(&long_key),
            at(0),
        ),
        ErrorCode::ValidationError,
        "idempotency_key",
    );
    expect_field_error(
        queue.enqueue(item.id(), JobType::ParseDocument, 0, 3, Some("   "), at(0)),
        ErrorCode::ValidationError,
        "idempotency_key",
    );
    assert_eq!(
        queue.count_by_status().expect("counts"),
        JobCounts::default()
    );
}

// ---------------------------------------------------------------------------
// memory jobs
// ---------------------------------------------------------------------------

#[test]
fn enqueue_memory_is_global_and_idempotent() {
    // No item exists: memory enqueue must not look one up or fabricate an id.
    let (_dir, _db, queue) = fixture();
    let first = queue
        .enqueue_memory(
            JobType::MemoryBootstrap,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            None,
            at(0),
        )
        .expect("enqueue memory job");
    assert!(first.created);
    assert_eq!(first.job.item_id(), None);
    assert_eq!(first.job.subject_type(), JobSubjectType::MemoryGlobal);
    assert_eq!(first.job.subject_id(), "global");
    assert_eq!(first.job.job_type(), JobType::MemoryBootstrap);
    assert_eq!(first.job.status(), JobStatus::Queued);
    assert_eq!(first.job.item_revision(), None);
    assert_eq!(first.job.index_generation(), None);
    assert_eq!(first.job.embedding_generation(), None);
    assert_eq!(
        first.job.idempotency_key(),
        "memory_bootstrap:memory_global:global:memory-v1"
    );

    let second = queue
        .enqueue_memory(
            JobType::MemoryBootstrap,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            None,
            at(180),
        )
        .expect("repeat memory enqueue");
    assert!(!second.created);
    assert_eq!(second.job.id(), first.job.id());

    let other = queue
        .enqueue_memory(
            JobType::MemoryRebuild,
            "scope:current",
            "memory-v2",
            5,
            3,
            None,
            at(0),
        )
        .expect("scoped memory job");
    assert!(other.created);
    assert_eq!(
        other.job.idempotency_key(),
        "memory_rebuild:memory_global:scope:current:memory-v2"
    );
    assert_eq!(other.job.subject_id(), "scope:current");
    assert_eq!(other.job.priority(), 5);

    let memory_only = queue
        .list(&JobListQuery::default().with_subject_type(JobSubjectType::MemoryGlobal))
        .expect("list memory jobs");
    assert_eq!(ids(&memory_only), vec![other.job.id(), first.job.id()]);
    let item_only = queue
        .list(&JobListQuery::default().with_subject_type(JobSubjectType::Item))
        .expect("list item jobs");
    assert!(item_only.is_empty());
    assert_eq!(queue.count_by_status().expect("counts").queued, 2);
}

#[test]
fn enqueue_memory_validates_arguments_and_conflicts() {
    let (_dir, db, queue) = fixture();
    expect_field_error(
        queue.enqueue_memory(
            JobType::ParseDocument,
            "global",
            "memory-v1",
            0,
            3,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "job_type",
    );
    expect_field_error(
        queue.enqueue_memory(JobType::MemoryVerify, "   ", "memory-v1", 0, 3, None, at(0)),
        ErrorCode::ValidationError,
        "subject_id",
    );
    let long_subject = "s".repeat(301);
    expect_field_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            &long_subject,
            "memory-v1",
            0,
            3,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "subject_id",
    );
    expect_field_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "Bad Version",
            0,
            3,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "algorithm_version",
    );
    expect_field_error(
        queue.enqueue_memory(JobType::MemoryVerify, "global", "-bad", 0, 3, None, at(0)),
        ErrorCode::ValidationError,
        "algorithm_version",
    );
    let long_algorithm = "a".repeat(101);
    expect_field_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            "global",
            &long_algorithm,
            0,
            3,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "algorithm_version",
    );
    expect_field_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "memory-v1",
            5000,
            3,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "priority",
    );
    expect_field_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "memory-v1",
            0,
            0,
            None,
            at(0),
        ),
        ErrorCode::ValidationError,
        "max_attempts",
    );

    let existing = queue
        .enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "memory-v1",
            0,
            3,
            Some("memory-shared"),
            at(0),
        )
        .expect("enqueue memory job");
    let existing_id_text = existing.job.id().to_string();
    let repeated = queue
        .enqueue_memory(
            JobType::MemoryVerify,
            "global",
            "memory-v1",
            0,
            3,
            Some("memory-shared"),
            at(1),
        )
        .expect("repeat with the same subject");
    assert!(!repeated.created);
    assert_eq!(repeated.job.id(), existing.job.id());

    let error = expect_error(
        queue.enqueue_memory(
            JobType::MemoryCleanup,
            "global",
            "memory-v1",
            0,
            3,
            Some("memory-shared"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert_eq!(
        error.details()["job_id"].as_str(),
        Some(existing_id_text.as_str())
    );
    assert_eq!(
        error.details()["existing_type"].as_str(),
        Some("memory_verify")
    );
    assert_eq!(
        error.details()["requested_type"].as_str(),
        Some("memory_cleanup")
    );

    let error = expect_error(
        queue.enqueue_memory(
            JobType::MemoryVerify,
            "other",
            "memory-v1",
            0,
            3,
            Some("memory-shared"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert_eq!(
        error.details()["existing_subject_id"].as_str(),
        Some("global")
    );
    assert_eq!(
        error.details()["requested_subject_id"].as_str(),
        Some("other")
    );

    let item = seed_item(&db, 1);
    let error = expect_error(
        queue.enqueue(
            item.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("memory-shared"),
            at(0),
        ),
        ErrorCode::JobStateError,
    );
    assert!(error.details()["existing_item_id"].is_null());
}

#[test]
fn memory_jobs_share_the_lease_and_retry_state_machine() {
    let (_dir, _db, queue) = fixture();
    let job = queue
        .enqueue_memory(
            JobType::MemoryVerify,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            None,
            at(0),
        )
        .expect("enqueue memory job")
        .job;
    let claimed = queue
        .claim_next(at(0), 30, Some(JobType::MemoryVerify))
        .expect("claim memory job")
        .expect("memory job is ready");
    assert_eq!(claimed.id(), job.id());
    assert_eq!(claimed.item_id(), None);
    assert_eq!(claimed.subject_type(), JobSubjectType::MemoryGlobal);
    assert_eq!(claimed.attempts(), 1);

    let waiting = queue
        .fail(job.id(), "memory_busy", None, true, at(0), Some(30))
        .expect("fail memory job");
    assert_eq!(waiting.status(), JobStatus::RetryWait);
    assert_eq!(waiting.next_attempt_at(), Some(at(30)));
    assert_eq!(queue.reclaim_expired_leases(at(300)).expect("reclaim"), 0);
    assert!(queue
        .claim_next(at(0), 30, Some(JobType::ParseDocument))
        .expect("claim parse job")
        .is_none());

    let reclaimed = claim(&queue, at(30), 30);
    assert_eq!(reclaimed.id(), job.id());
    assert_eq!(reclaimed.attempts(), 2);
    assert_eq!(reclaimed.error_code(), None);
}

// ---------------------------------------------------------------------------
// claiming
// ---------------------------------------------------------------------------

#[test]
fn claim_orders_by_priority_then_creation() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let low = enqueue_parse(&queue, item.id(), "low", 0, 3, at(0));
    let high = enqueue_parse(&queue, item.id(), "high", 50, 3, at(0));
    let middle = enqueue_parse(&queue, item.id(), "middle", 10, 3, at(0));

    let first = claim(&queue, at(0), 30);
    assert_eq!(first.id(), high.id());
    assert_eq!(first.status(), JobStatus::Running);
    assert_eq!(first.attempts(), 1);
    assert_eq!(first.started_at(), Some(at(0)));
    assert_eq!(first.lease_expires_at(), Some(at(30)));
    assert_eq!(first.error_code(), None);
    assert_eq!(first.next_attempt_at(), None);
    assert_eq!(first.progress(), 0);

    let second = claim(&queue, at(0), 30);
    assert_eq!(second.id(), middle.id());
    let third = claim(&queue, at(0), 30);
    assert_eq!(third.id(), low.id());
    assert!(queue.claim_next(at(0), 30, None).expect("claim").is_none());
}

#[test]
fn claim_breaks_ties_by_created_at_then_id() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let early = enqueue_parse(&queue, item.id(), "early", 0, 3, at(0));
    let late = enqueue_parse(&queue, item.id(), "late", 0, 3, at(5));

    let first = claim(&queue, at(10), 30);
    assert_eq!(
        first.id(),
        early.id(),
        "older job must win at equal priority"
    );
    let second = claim(&queue, at(10), 30);
    assert_eq!(second.id(), late.id());

    let same_a = enqueue_parse(&queue, item.id(), "same-a", 0, 3, at(20));
    let same_b = enqueue_parse(&queue, item.id(), "same-b", 0, 3, at(20));
    let expected_first = same_a.id().min(same_b.id());
    let expected_last = same_a.id().max(same_b.id());
    let third = claim(&queue, at(30), 30);
    assert_eq!(third.id(), expected_first, "equal timestamps use id ASC");
    let fourth = claim(&queue, at(30), 30);
    assert_eq!(fourth.id(), expected_last);
}

#[test]
fn claim_filters_by_job_type_and_validates_the_lease() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let parse_a = enqueue_parse(&queue, item.id(), "parse-a", 0, 3, at(0));
    let embed = queue
        .enqueue(
            item.id(),
            JobType::EmbedDocument,
            0,
            3,
            Some("embed"),
            at(1),
        )
        .expect("enqueue embed job")
        .job;
    let parse_c = enqueue_parse(&queue, item.id(), "parse-c", 0, 3, at(2));

    let claimed = queue
        .claim_next(at(10), 30, Some(JobType::EmbedDocument))
        .expect("claim embed job")
        .expect("embed job is ready");
    assert_eq!(claimed.id(), embed.id());
    assert_eq!(claimed.job_type(), JobType::EmbedDocument);
    assert!(queue
        .claim_next(at(10), 30, Some(JobType::EmbedDocument))
        .expect("claim embed job")
        .is_none());

    let next = claim(&queue, at(10), 30);
    assert_eq!(next.id(), parse_a.id());
    let last = claim(&queue, at(10), 30);
    assert_eq!(last.id(), parse_c.id());

    expect_field_error(
        queue.claim_next(at(10), 0, None),
        ErrorCode::ValidationError,
        "lease_seconds",
    );
    expect_field_error(
        queue.claim_next(at(10), MAX_LEASE_SECONDS + 1, None),
        ErrorCode::ValidationError,
        "lease_seconds",
    );
}

// ---------------------------------------------------------------------------
// retry policy, backoff and terminal failures
// ---------------------------------------------------------------------------

#[test]
fn retry_policy_defaults_and_validation() {
    let (_dir, db, queue) = fixture();
    assert_eq!(queue.retry_base_seconds(), DEFAULT_RETRY_BASE_SECONDS);
    assert_eq!(queue.max_retry_seconds(), DEFAULT_MAX_RETRY_SECONDS);
    assert!(Arc::ptr_eq(&queue.database(), &db));

    let custom = JobQueue::with_retry_policy(Arc::clone(&db), 10, 100).expect("custom policy");
    assert_eq!(custom.retry_base_seconds(), 10);
    assert_eq!(custom.max_retry_seconds(), 100);
    let cloned = custom.clone();
    assert!(Arc::ptr_eq(&cloned.database(), &db));
    let no_wait = JobQueue::with_retry_policy(Arc::clone(&db), 0, 0).expect("zero policy");
    assert_eq!(no_wait.retry_base_seconds(), 0);
    assert_eq!(no_wait.max_retry_seconds(), 0);

    let error = expect_error(
        JobQueue::with_retry_policy(Arc::clone(&db), -1, 10),
        ErrorCode::ValidationError,
    );
    assert_eq!(
        error.details()["field"].as_str(),
        Some("retry_base_seconds")
    );
    let error = expect_error(
        JobQueue::with_retry_policy(Arc::clone(&db), 10, 5),
        ErrorCode::ValidationError,
    );
    assert_eq!(error.details()["field"].as_str(), Some("max_retry_seconds"));
    let error = expect_error(
        JobQueue::with_retry_policy(Arc::clone(&db), 10, -1),
        ErrorCode::ValidationError,
    );
    assert_eq!(error.details()["field"].as_str(), Some("max_retry_seconds"));
}

#[test]
fn default_backoff_doubles_until_attempts_are_exhausted() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "default-backoff", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).attempts(), 1);

    let waiting = queue
        .fail(
            job.id(),
            "transient_failure",
            Some("try later"),
            true,
            at(0),
            None,
        )
        .expect("fail first attempt");
    assert_eq!(waiting.status(), JobStatus::RetryWait);
    assert_eq!(waiting.next_attempt_at(), Some(at(30)));
    assert_eq!(waiting.lease_expires_at(), None);
    assert_eq!(waiting.error_code(), Some("transient_failure"));
    assert_eq!(waiting.error_message(), Some("try later"));
    assert!(queue.claim_next(at(29), 30, None).expect("claim").is_none());

    let second = claim(&queue, at(30), 30);
    assert_eq!(second.attempts(), 2);
    assert_eq!(second.started_at(), Some(at(0)));
    let waiting = queue
        .fail(job.id(), "transient_failure", None, true, at(30), None)
        .expect("fail second attempt");
    assert_eq!(waiting.next_attempt_at(), Some(at(90)));

    let third = claim(&queue, at(90), 30);
    assert_eq!(third.attempts(), 3);
    let failed = queue
        .fail(job.id(), "transient_failure", None, true, at(90), None)
        .expect("fail last attempt");
    assert_eq!(failed.status(), JobStatus::Failed);
    assert_eq!(failed.finished_at(), Some(at(90)));
    assert_eq!(failed.lease_expires_at(), None);
    assert!(queue
        .claim_next(at(10_000), 30, None)
        .expect("claim")
        .is_none());
}

#[test]
fn custom_backoff_caps_at_the_configured_maximum() {
    let (_dir, db, _default_queue) = fixture();
    let item = seed_item(&db, 1);
    let queue = JobQueue::with_retry_policy(Arc::clone(&db), 2, 100).expect("custom policy");
    let job = enqueue_parse(&queue, item.id(), "cap", 0, 8, at(0));

    let mut current = at(0);
    let delays = [2_i64, 4, 8, 16, 32, 64, 100];
    for (index, delay) in delays.iter().enumerate() {
        let claimed = claim(&queue, current, 30);
        assert_eq!(
            claimed.attempts(),
            u32::try_from(index + 1).expect("attempt")
        );
        let waiting = queue
            .fail(job.id(), "transient_failure", None, true, current, None)
            .expect("fail attempt");
        let expected_next = add(current, *delay);
        assert_eq!(
            waiting.next_attempt_at(),
            Some(expected_next),
            "attempt {} delay",
            index + 1
        );
        current = expected_next;
    }

    let claimed = claim(&queue, current, 30);
    assert_eq!(claimed.attempts(), 8);
    let failed = queue
        .fail(job.id(), "transient_failure", None, true, current, None)
        .expect("fail exhausted attempt");
    assert_eq!(failed.status(), JobStatus::Failed);
}

#[test]
fn backoff_exponent_is_capped_at_sixteen() {
    let (_dir, db, _default_queue) = fixture();
    let item = seed_item(&db, 1);
    let queue = JobQueue::with_retry_policy(Arc::clone(&db), 1, 1_000_000).expect("policy");
    let job = enqueue_parse(&queue, item.id(), "exponent", 0, 100, at(0));

    for _ in 0..17 {
        claim(&queue, at(0), 30);
        let waiting = queue
            .fail(job.id(), "transient_failure", None, true, at(0), Some(0))
            .expect("fail attempt");
        assert_eq!(waiting.status(), JobStatus::RetryWait);
        assert_eq!(waiting.next_attempt_at(), Some(at(0)));
    }

    let claimed = claim(&queue, at(0), 30);
    assert_eq!(claimed.attempts(), 18);
    let waiting = queue
        .fail(job.id(), "transient_failure", None, true, at(0), None)
        .expect("fail eighteenth attempt");
    assert_eq!(
        waiting.next_attempt_at(),
        Some(at(65_536)),
        "2^16 is the largest exponent"
    );
}

#[test]
fn explicit_retry_delay_and_terminal_failures() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "explicit", 0, 2, at(0));
    claim(&queue, at(0), 30);
    let waiting = queue
        .fail(job.id(), "transient_failure", None, true, at(0), Some(0))
        .expect("fail with explicit zero delay");
    assert_eq!(waiting.next_attempt_at(), Some(at(0)));

    let second = claim(&queue, at(0), 30);
    assert_eq!(second.attempts(), 2);
    let failed = queue
        .fail(job.id(), "transient_failure", None, true, at(0), Some(99))
        .expect("exhausted attempt is terminal");
    assert_eq!(failed.status(), JobStatus::Failed);

    let negative = enqueue_parse(&queue, item.id(), "negative-delay", 0, 3, at(0));
    claim(&queue, at(0), 30);
    expect_field_error(
        queue.fail(
            negative.id(),
            "transient_failure",
            None,
            true,
            at(0),
            Some(-1),
        ),
        ErrorCode::ValidationError,
        "retry_delay_seconds",
    );

    let non_retryable = enqueue_parse(&queue, item.id(), "non-retryable", 0, 3, at(0));
    claim(&queue, at(0), 30);
    let failed = queue
        .fail(
            non_retryable.id(),
            "unsupported_format",
            Some("bad input"),
            false,
            at(5),
            None,
        )
        .expect("non-retryable failure");
    assert_eq!(failed.status(), JobStatus::Failed);
    assert_eq!(failed.finished_at(), Some(at(5)));
    assert_eq!(failed.progress(), 0);
    assert_eq!(failed.error_code(), Some("unsupported_format"));

    let single = enqueue_parse(&queue, item.id(), "single-attempt", 0, 1, at(0));
    claim(&queue, at(0), 30);
    let failed = queue
        .fail(single.id(), "transient_failure", None, true, at(0), None)
        .expect("one attempt is exhausted immediately");
    assert_eq!(failed.status(), JobStatus::Failed);
}

#[test]
fn fail_validates_error_codes_and_truncates_messages() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "codes", 0, 3, at(0));
    claim(&queue, at(0), 30);

    for bad_code in ["Bad Code", "-bad", "", "with space"] {
        expect_field_error(
            queue.fail(job.id(), bad_code, None, false, at(0), None),
            ErrorCode::ValidationError,
            "error_code",
        );
    }
    let long_code = "a".repeat(101);
    expect_field_error(
        queue.fail(job.id(), &long_code, None, false, at(0), None),
        ErrorCode::ValidationError,
        "error_code",
    );
    let max_code = "a".repeat(100);
    let failed = queue
        .fail(job.id(), &max_code, Some("kept"), false, at(0), None)
        .expect("fail with a 100-character code");
    assert_eq!(failed.error_code(), Some(max_code.as_str()));

    let long_job = enqueue_parse(&queue, item.id(), "long-message", 0, 3, at(0));
    claim(&queue, at(0), 30);
    let long_message = format!("{} \u{0} tail", "x".repeat(1200));
    let failed = queue
        .fail(
            long_job.id(),
            "parse_failed",
            Some(&long_message),
            false,
            at(0),
            None,
        )
        .expect("fail with a long message");
    let message = failed.error_message().expect("truncated message");
    assert_eq!(message.chars().count(), 1000);
    assert!(message.ends_with('…'));
    assert!(!message.contains('\u{0}'), "NUL must be replaced");
    assert_eq!(message, format!("{}…", "x".repeat(999)));

    let exact_job = enqueue_parse(&queue, item.id(), "exact-message", 0, 3, at(0));
    claim(&queue, at(0), 30);
    let exact = "y".repeat(1000);
    let failed = queue
        .fail(
            exact_job.id(),
            "parse_failed",
            Some(&exact),
            false,
            at(0),
            None,
        )
        .expect("fail with a 1000-character message");
    assert_eq!(failed.error_message(), Some(exact.as_str()));

    let blank_job = enqueue_parse(&queue, item.id(), "blank-message", 0, 3, at(0));
    claim(&queue, at(0), 30);
    let failed = queue
        .fail(
            blank_job.id(),
            "parse_failed",
            Some("  \u{0}  "),
            false,
            at(0),
            None,
        )
        .expect("fail with a blank message");
    assert_eq!(failed.error_message(), None);
}

// ---------------------------------------------------------------------------
// state guards, idempotent terminal transitions and cancellation/retry
// ---------------------------------------------------------------------------

#[test]
fn state_guards_reject_illegal_sources_and_missing_jobs() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "guards", 0, 3, at(0));
    let job_id = job.id();
    let job_id_text = job_id.to_string();

    let error = expect_state_error(queue.succeed(job_id, 100, at(0)), "queued", "succeeded");
    assert_eq!(
        error.details()["job_id"].as_str(),
        Some(job_id_text.as_str())
    );
    expect_state_error(
        queue.fail(job_id, "transient_failure", None, true, at(0), None),
        "queued",
        "retry_wait",
    );
    expect_state_error(
        queue.fail(job_id, "unsupported_format", None, false, at(0), None),
        "queued",
        "failed",
    );
    expect_state_error(
        queue.update_progress(job_id, 10, at(0)),
        "queued",
        "running",
    );
    expect_state_error(queue.renew_lease(job_id, 30, at(0)), "queued", "running");

    let missing = JobId::new_v7();
    let missing_text = missing.to_string();
    let error = expect_not_found(queue.get(missing));
    assert_eq!(
        error.details()["job_id"].as_str(),
        Some(missing_text.as_str())
    );
    assert!(queue.find(missing).expect("find").is_none());
    expect_not_found(queue.succeed(missing, 100, at(0)));
    expect_not_found(queue.fail(missing, "parse_failed", None, true, at(0), None));
    expect_not_found(queue.update_progress(missing, 1, at(0)));
    expect_not_found(queue.renew_lease(missing, 30, at(0)));
    expect_not_found(queue.cancel(missing, at(0)));
    expect_not_found(queue.retry(missing, true, at(0)));

    assert_eq!(claim(&queue, at(0), 30).id(), job_id);
    let succeeded = queue.succeed(job_id, 100, at(1)).expect("succeed");
    assert_eq!(succeeded.status(), JobStatus::Succeeded);
    expect_state_error(
        queue.fail(job_id, "late_failure", None, false, at(2), None),
        "succeeded",
        "failed",
    );
    expect_state_error(
        queue.update_progress(job_id, 10, at(2)),
        "succeeded",
        "running",
    );
    expect_state_error(queue.renew_lease(job_id, 30, at(2)), "succeeded", "running");
    expect_state_error(queue.cancel(job_id, at(2)), "succeeded", "cancelled");
    expect_state_error(queue.retry(job_id, true, at(2)), "succeeded", "queued");
}

#[test]
fn succeed_is_idempotent_and_requires_running() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "succeed", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), job.id());

    let first = queue.succeed(job.id(), 100, at(1)).expect("succeed");
    assert_eq!(first.status(), JobStatus::Succeeded);
    assert_eq!(first.progress(), 100);
    assert_eq!(first.finished_at(), Some(at(1)));
    assert_eq!(first.lease_expires_at(), None);
    assert_eq!(first.next_attempt_at(), None);
    assert_eq!(first.error_code(), None);

    let second = queue
        .succeed(job.id(), 55, at(2))
        .expect("idempotent succeed");
    assert_eq!(second.id(), first.id());
    assert_eq!(second.progress(), 100);
    assert_eq!(second.finished_at(), Some(at(1)));
    assert_eq!(second.updated_at(), first.updated_at());

    expect_field_error(
        queue.succeed(job.id(), 101, at(2)),
        ErrorCode::ValidationError,
        "progress",
    );
}

#[test]
fn cancel_is_idempotent_across_allowed_states() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);

    let queued = enqueue_parse(&queue, item.id(), "cancel-queued", 0, 3, at(0));
    let cancelled = queue.cancel(queued.id(), at(0)).expect("cancel queued");
    assert_eq!(cancelled.status(), JobStatus::Cancelled);
    assert_eq!(cancelled.finished_at(), Some(at(0)));
    assert_eq!(cancelled.lease_expires_at(), None);
    let again = queue.cancel(queued.id(), at(9)).expect("cancel twice");
    assert_eq!(again.id(), queued.id());
    assert_eq!(again.finished_at(), Some(at(0)));
    assert_eq!(again.updated_at(), cancelled.updated_at());
    assert!(queue.claim_next(at(0), 30, None).expect("claim").is_none());

    let running = enqueue_parse(&queue, item.id(), "cancel-running", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 60).id(), running.id());
    let cancelled = queue.cancel(running.id(), at(1)).expect("cancel running");
    assert_eq!(cancelled.status(), JobStatus::Cancelled);
    assert_eq!(cancelled.lease_expires_at(), None);
    assert_eq!(
        queue.reclaim_expired_leases(at(10_000)).expect("reclaim"),
        0
    );

    let waiting = enqueue_parse(&queue, item.id(), "cancel-waiting", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), waiting.id());
    let waiting = queue
        .fail(
            waiting.id(),
            "transient_failure",
            None,
            true,
            at(0),
            Some(100),
        )
        .expect("schedule retry");
    assert_eq!(waiting.status(), JobStatus::RetryWait);
    let cancelled = queue.cancel(waiting.id(), at(1)).expect("cancel waiting");
    assert_eq!(cancelled.status(), JobStatus::Cancelled);
    assert_eq!(cancelled.next_attempt_at(), None);

    let failed = enqueue_parse(&queue, item.id(), "cancel-failed", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), failed.id());
    queue
        .fail(failed.id(), "unsupported_format", None, false, at(0), None)
        .expect("fail");
    expect_state_error(queue.cancel(failed.id(), at(1)), "failed", "cancelled");

    let succeeded = enqueue_parse(&queue, item.id(), "cancel-succeeded", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), succeeded.id());
    queue.succeed(succeeded.id(), 100, at(0)).expect("succeed");
    expect_state_error(
        queue.cancel(succeeded.id(), at(1)),
        "succeeded",
        "cancelled",
    );
}

#[test]
fn retry_resets_or_preserves_attempts() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);

    let failed = enqueue_parse(&queue, item.id(), "retry-failed", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), failed.id());
    queue
        .update_progress(failed.id(), 40, at(0))
        .expect("progress");
    queue
        .fail(
            failed.id(),
            "unsupported_format",
            Some("bad"),
            false,
            at(0),
            None,
        )
        .expect("fail");
    let retried = queue.retry(failed.id(), true, at(5)).expect("retry");
    assert_eq!(retried.status(), JobStatus::Queued);
    assert_eq!(retried.attempts(), 0);
    assert_eq!(retried.progress(), 0);
    assert_eq!(retried.error_code(), None);
    assert_eq!(retried.error_message(), None);
    assert_eq!(retried.finished_at(), None);
    assert_eq!(retried.lease_expires_at(), None);
    assert_eq!(retried.next_attempt_at(), None);
    assert_eq!(retried.started_at(), Some(at(0)));
    let claimed = claim(&queue, at(6), 30);
    assert_eq!(claimed.id(), failed.id());
    assert_eq!(claimed.attempts(), 1);

    let waiting = enqueue_parse(&queue, item.id(), "retry-waiting", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), waiting.id());
    queue
        .fail(
            waiting.id(),
            "transient_failure",
            None,
            true,
            at(0),
            Some(100),
        )
        .expect("schedule retry");
    let retried = queue.retry(waiting.id(), false, at(1)).expect("retry");
    assert_eq!(retried.status(), JobStatus::Queued);
    assert_eq!(retried.attempts(), 1);
    assert_eq!(retried.progress(), 0);
    assert_eq!(retried.error_code(), None);
    assert_eq!(retried.finished_at(), None);
    assert_eq!(retried.next_attempt_at(), None);
    let claimed = claim(&queue, at(2), 30);
    assert_eq!(claimed.id(), waiting.id());
    assert_eq!(claimed.attempts(), 2);

    let cancelled = enqueue_parse(&queue, item.id(), "retry-cancelled", 0, 3, at(0));
    queue.cancel(cancelled.id(), at(0)).expect("cancel");
    let retried = queue
        .retry(cancelled.id(), true, at(1))
        .expect("retry cancelled");
    assert_eq!(retried.status(), JobStatus::Queued);
    assert_eq!(retried.attempts(), 0);
    assert_eq!(retried.finished_at(), None);

    let queued = enqueue_parse(&queue, item.id(), "retry-queued", 0, 3, at(0));
    let unchanged = queue.retry(queued.id(), true, at(1)).expect("retry queued");
    assert_eq!(unchanged.id(), queued.id());
    assert_eq!(unchanged.status(), JobStatus::Queued);
    assert_eq!(unchanged.updated_at(), queued.updated_at());

    let succeeded = enqueue_parse(&queue, item.id(), "retry-succeeded", 100, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), succeeded.id());
    queue.succeed(succeeded.id(), 100, at(0)).expect("succeed");
    expect_state_error(
        queue.retry(succeeded.id(), true, at(2)),
        "succeeded",
        "queued",
    );
}

#[test]
fn renew_lease_and_progress_require_running() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "lease", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 10).id(), job.id());

    let progressed = queue
        .update_progress(job.id(), 40, at(1))
        .expect("report progress");
    assert_eq!(progressed.progress(), 40);
    assert_eq!(progressed.updated_at(), at(1));

    let renewed = queue
        .renew_lease(job.id(), 120, at(2))
        .expect("renew the lease");
    assert_eq!(renewed.lease_expires_at(), Some(at(122)));
    assert_eq!(renewed.updated_at(), at(2));
    assert_eq!(queue.reclaim_expired_leases(at(100)).expect("reclaim"), 0);

    expect_field_error(
        queue.update_progress(job.id(), 101, at(2)),
        ErrorCode::ValidationError,
        "progress",
    );
    expect_field_error(
        queue.renew_lease(job.id(), 0, at(2)),
        ErrorCode::ValidationError,
        "lease_seconds",
    );
    expect_field_error(
        queue.renew_lease(job.id(), MAX_LEASE_SECONDS + 1, at(2)),
        ErrorCode::ValidationError,
        "lease_seconds",
    );
    queue.succeed(job.id(), 100, at(3)).expect("succeed");
    expect_state_error(
        queue.renew_lease(job.id(), 30, at(4)),
        "succeeded",
        "running",
    );
    expect_state_error(
        queue.update_progress(job.id(), 10, at(4)),
        "succeeded",
        "running",
    );
}

#[test]
fn reclaim_expired_leases_retries_then_fails() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "reclaim", 0, 2, at(0));
    assert_eq!(claim(&queue, at(0), 10).id(), job.id());

    let queued = enqueue_parse(&queue, item.id(), "untouched-queued", 0, 3, at(0));
    let done = enqueue_parse(&queue, item.id(), "untouched-done", 100, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), done.id());
    queue.succeed(done.id(), 100, at(0)).expect("succeed");

    assert_eq!(queue.reclaim_expired_leases(at(9)).expect("reclaim"), 0);
    assert_eq!(
        queue.get(job.id()).expect("get").status(),
        JobStatus::Running
    );

    assert_eq!(queue.reclaim_expired_leases(at(10)).expect("reclaim"), 1);
    let waiting = queue.get(job.id()).expect("get");
    assert_eq!(waiting.status(), JobStatus::RetryWait);
    assert_eq!(waiting.error_code(), Some(LEASE_EXPIRED_CODE));
    assert_eq!(waiting.error_message(), Some(LEASE_EXPIRED_MESSAGE));
    assert_eq!(waiting.lease_expires_at(), None);
    assert_eq!(waiting.next_attempt_at(), Some(at(10)));
    assert_eq!(waiting.finished_at(), None);

    let reclaimed = claim(&queue, at(10), 10);
    assert_eq!(reclaimed.id(), job.id());
    assert_eq!(reclaimed.attempts(), 2);
    assert_eq!(queue.reclaim_expired_leases(at(20)).expect("reclaim"), 1);
    let failed = queue.get(job.id()).expect("get");
    assert_eq!(failed.status(), JobStatus::Failed);
    assert_eq!(failed.attempts(), 2);
    assert_eq!(failed.error_code(), Some(LEASE_EXPIRED_CODE));
    assert_eq!(failed.finished_at(), Some(at(20)));
    assert_eq!(failed.next_attempt_at(), None);

    assert_eq!(
        queue.get(queued.id()).expect("get").status(),
        JobStatus::Queued
    );
    assert_eq!(
        queue.get(done.id()).expect("get").status(),
        JobStatus::Succeeded
    );
    assert_eq!(queue.reclaim_expired_leases(at(100)).expect("reclaim"), 0);
}

// ---------------------------------------------------------------------------
// inspection: counts, filters and pagination
// ---------------------------------------------------------------------------

#[test]
fn six_status_counts_are_exact() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let first_queued = enqueue_parse(&queue, item.id(), "q1", 0, 3, at(0));
    let second_queued = enqueue_parse(&queue, item.id(), "q2", 0, 3, at(0));

    let running = enqueue_parse(&queue, item.id(), "run", 100, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), running.id());

    let retrying = enqueue_parse(&queue, item.id(), "retry", 90, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), retrying.id());
    queue
        .fail(
            retrying.id(),
            "transient_failure",
            None,
            true,
            at(0),
            Some(100),
        )
        .expect("schedule retry");

    let succeeded = enqueue_parse(&queue, item.id(), "ok", 80, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), succeeded.id());
    queue.succeed(succeeded.id(), 100, at(0)).expect("succeed");

    let failed = enqueue_parse(&queue, item.id(), "bad", 70, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), failed.id());
    queue
        .fail(failed.id(), "unsupported_format", None, false, at(0), None)
        .expect("fail");

    let cancelled = enqueue_parse(&queue, item.id(), "cancel", 60, 3, at(0));
    queue.cancel(cancelled.id(), at(0)).expect("cancel");

    assert_eq!(
        queue.count_by_status().expect("counts"),
        JobCounts {
            queued: 2,
            running: 1,
            retry_wait: 1,
            succeeded: 1,
            failed: 1,
            cancelled: 1,
        }
    );
    assert_eq!(
        queue.get(first_queued.id()).expect("get").id(),
        first_queued.id()
    );
    assert_eq!(
        queue.get(second_queued.id()).expect("get").status(),
        JobStatus::Queued
    );

    queue.cancel(first_queued.id(), at(10)).expect("cancel one");
    assert_eq!(
        queue.count_by_status().expect("counts"),
        JobCounts {
            queued: 1,
            running: 1,
            retry_wait: 1,
            succeeded: 1,
            failed: 1,
            cancelled: 2,
        }
    );
}

#[test]
fn list_combines_filters_and_paginates() {
    let (_dir, db, queue) = fixture();
    let item_a = seed_item(&db, 1);
    let item_b = seed_item(&db, 1);
    let parse_a = queue
        .enqueue(
            item_a.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("a-parse"),
            at(0),
        )
        .expect("enqueue")
        .job;
    let embed_a = queue
        .enqueue(
            item_a.id(),
            JobType::EmbedDocument,
            0,
            3,
            Some("a-embed"),
            at(1),
        )
        .expect("enqueue")
        .job;
    let parse_b = queue
        .enqueue(
            item_b.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("b-parse"),
            at(2),
        )
        .expect("enqueue")
        .job;
    let memory = queue
        .enqueue_memory(
            JobType::MemoryRebuild,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            Some("memory-list"),
            at(3),
        )
        .expect("enqueue memory job")
        .job;

    let all = queue.list(&JobListQuery::default()).expect("list all");
    assert_eq!(
        ids(&all),
        vec![memory.id(), parse_b.id(), embed_a.id(), parse_a.id()]
    );

    let queued = queue
        .list(&JobListQuery::default().with_status(JobStatus::Queued))
        .expect("list queued");
    assert_eq!(ids(&queued), ids(&all));

    let item_jobs = queue
        .list(&JobListQuery::default().with_item_id(item_a.id()))
        .expect("list by item");
    assert_eq!(ids(&item_jobs), vec![embed_a.id(), parse_a.id()]);

    let parse_jobs = queue
        .list(&JobListQuery::default().with_job_type(JobType::ParseDocument))
        .expect("list by type");
    assert_eq!(ids(&parse_jobs), vec![parse_b.id(), parse_a.id()]);

    let item_subject = queue
        .list(&JobListQuery::default().with_subject_type(JobSubjectType::Item))
        .expect("list item subjects");
    assert_eq!(
        ids(&item_subject),
        vec![parse_b.id(), embed_a.id(), parse_a.id()]
    );

    let memory_subject = queue
        .list(&JobListQuery::default().with_subject_type(JobSubjectType::MemoryGlobal))
        .expect("list memory subjects");
    assert_eq!(ids(&memory_subject), vec![memory.id()]);

    let combined = queue
        .list(
            &JobListQuery::default()
                .with_status(JobStatus::Queued)
                .with_item_id(item_a.id())
                .with_job_type(JobType::EmbedDocument)
                .with_subject_type(JobSubjectType::Item),
        )
        .expect("combined filters");
    assert_eq!(ids(&combined), vec![embed_a.id()]);

    let page = queue
        .list(&JobListQuery::default().with_limit(2))
        .expect("first page");
    assert_eq!(ids(&page), vec![memory.id(), parse_b.id()]);
    let second_page = queue
        .list(&JobListQuery::default().with_limit(2).with_offset(2))
        .expect("second page");
    assert_eq!(ids(&second_page), vec![embed_a.id(), parse_a.id()]);
    let empty_page = queue
        .list(&JobListQuery::default().with_limit(2).with_offset(4))
        .expect("past the end");
    assert!(empty_page.is_empty());

    expect_field_error(
        queue.list(&JobListQuery::default().with_limit(0)),
        ErrorCode::ValidationError,
        "limit",
    );
    expect_field_error(
        queue.list(&JobListQuery::default().with_limit(501)),
        ErrorCode::ValidationError,
        "limit",
    );

    let same_a = queue
        .enqueue(
            item_b.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("same-a"),
            at(4),
        )
        .expect("enqueue")
        .job;
    let same_b = queue
        .enqueue(
            item_b.id(),
            JobType::ParseDocument,
            0,
            3,
            Some("same-b"),
            at(4),
        )
        .expect("enqueue")
        .job;
    let mut expected_front = [same_a.id(), same_b.id()];
    expected_front.sort_by(|left, right| right.cmp(left));
    let tied = queue
        .list(&JobListQuery::default())
        .expect("list tied jobs");
    assert_eq!(&ids(&tied)[..2], expected_front.as_slice());

    let claimed = claim(&queue, at(10), 30);
    assert_eq!(claimed.id(), parse_a.id());
    let running = queue
        .list(&JobListQuery::default().with_status(JobStatus::Running))
        .expect("list running");
    assert_eq!(ids(&running), vec![parse_a.id()]);
}

// ---------------------------------------------------------------------------
// transactions, persistence and cross-connection claiming
// ---------------------------------------------------------------------------

#[test]
fn enqueue_participates_in_an_outer_transaction() {
    let (_dir, db, queue) = fixture();
    let rolled_back = Item::new(ItemId::new_v7(), "rolled back item").expect("valid item");
    let outcome = db.write(|tx| -> inflow_domain::Result<()> {
        insert_item(tx, &rolled_back)?;
        let result = JobQueue::enqueue_in(
            tx,
            rolled_back.id(),
            JobType::ParseDocument,
            0,
            3,
            None,
            at(0),
        )?;
        assert!(result.created);
        Err(IwError::internal("capture failed"))
    });
    assert!(outcome.is_err());
    assert_eq!(queue.count_by_status().expect("counts").queued, 0);
    assert!(db
        .read(|conn| get_item(conn, rolled_back.id(), false))
        .expect("read item")
        .is_none());

    let committed = Item::new(ItemId::new_v7(), "committed item").expect("valid item");
    let result = db
        .write(|tx| {
            insert_item(tx, &committed)?;
            JobQueue::enqueue_in(
                tx,
                committed.id(),
                JobType::ParseDocument,
                0,
                3,
                None,
                at(5),
            )
        })
        .expect("commit item and job together");
    assert!(result.created);
    assert_eq!(
        queue.get(result.job.id()).expect("get").status(),
        JobStatus::Queued
    );
    assert!(db
        .read(|conn| get_item(conn, committed.id(), false))
        .expect("read item")
        .is_some());
    assert_eq!(queue.count_by_status().expect("counts").queued, 1);
}

#[test]
fn jobs_and_transitions_persist_across_reopen() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let (job_id, item_id) = {
        let db = Arc::new(Db::open(&path).expect("open database"));
        let queue = JobQueue::new(Arc::clone(&db));
        let item = Item::new(ItemId::new_v7(), "persisted item").expect("valid item");
        db.write(|tx| insert_item(tx, &item)).expect("insert item");
        let job = queue.enqueue_item(item.id(), 0, at(0)).expect("enqueue");
        assert_eq!(claim(&queue, at(0), 30).id(), job.id());
        let waiting = queue
            .fail(
                job.id(),
                "transient_failure",
                Some("first pass"),
                true,
                at(0),
                Some(100),
            )
            .expect("fail");
        assert_eq!(waiting.status(), JobStatus::RetryWait);
        (job.id(), item.id())
    };

    {
        let db = Arc::new(Db::open(&path).expect("reopen database"));
        let queue = JobQueue::new(Arc::clone(&db));
        assert_eq!(queue.retry_base_seconds(), DEFAULT_RETRY_BASE_SECONDS);
        let loaded = queue.get(job_id).expect("get persisted job");
        assert_eq!(loaded.status(), JobStatus::RetryWait);
        assert_eq!(loaded.item_id(), Some(item_id));
        assert_eq!(loaded.attempts(), 1);
        assert_eq!(loaded.error_code(), Some("transient_failure"));
        assert_eq!(loaded.error_message(), Some("first pass"));
        assert_eq!(loaded.next_attempt_at(), Some(at(100)));

        assert!(queue.claim_next(at(99), 30, None).expect("claim").is_none());
        let claimed = claim(&queue, at(100), 30);
        assert_eq!(claimed.id(), job_id);
        assert_eq!(claimed.attempts(), 2);
        queue.succeed(job_id, 100, at(101)).expect("succeed");
    }

    let db = Arc::new(Db::open(&path).expect("reopen database again"));
    let queue = JobQueue::new(db);
    let loaded = queue.get(job_id).expect("get persisted job");
    assert_eq!(loaded.status(), JobStatus::Succeeded);
    assert_eq!(loaded.progress(), 100);
    assert_eq!(loaded.finished_at(), Some(at(101)));
    assert_eq!(loaded.lease_expires_at(), None);
    assert_eq!(loaded.next_attempt_at(), None);
}

#[test]
fn two_connections_claim_without_duplicates() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db_a = Arc::new(Db::open(&path).expect("open first handle"));
    let queue_a = JobQueue::new(Arc::clone(&db_a));
    let item = Item::new(ItemId::new_v7(), "concurrent item").expect("valid item");
    db_a.write(|tx| insert_item(tx, &item))
        .expect("insert item");

    let total = 24_usize;
    let mut expected = HashSet::new();
    for index in 0..total {
        let key = format!("concurrent-{index}");
        let job = queue_a
            .enqueue(item.id(), JobType::ParseDocument, 0, 3, Some(&key), at(0))
            .expect("enqueue")
            .job;
        expected.insert(job.id());
    }

    let db_b = Arc::new(Db::open(&path).expect("open second handle"));
    let queue_b = JobQueue::new(db_b);
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for queue in [queue_a.clone(), queue_b] {
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            barrier.wait();
            let mut claimed = Vec::new();
            while let Some(job) = queue.claim_next(at(0), 300, None).expect("claim") {
                claimed.push(job.id());
            }
            claimed
        }));
    }

    let mut claimed = Vec::new();
    for handle in handles {
        claimed.extend(handle.join().expect("claim thread"));
    }
    assert_eq!(claimed.len(), total);
    let unique: HashSet<JobId> = claimed.iter().copied().collect();
    assert_eq!(unique.len(), total, "no job may be claimed twice");
    assert_eq!(unique, expected);
    assert!(queue_a
        .claim_next(at(0), 300, None)
        .expect("claim")
        .is_none());
    for job_id in &claimed {
        let job = queue_a.get(*job_id).expect("get claimed job");
        assert_eq!(job.status(), JobStatus::Running);
        assert_eq!(job.attempts(), 1);
    }
    assert_eq!(
        queue_a.reclaim_expired_leases(at(1_000)).expect("reclaim"),
        u64::try_from(total).expect("total")
    );
    assert_eq!(
        queue_a.count_by_status().expect("counts").retry_wait,
        u64::try_from(total).expect("total")
    );
}

#[test]
fn memory_jobs_survive_reopen_without_an_item() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let job_id = {
        let db = Arc::new(Db::open(&path).expect("open database"));
        let queue = JobQueue::new(db);
        queue
            .enqueue_memory(
                JobType::MemoryBootstrap,
                DEFAULT_MEMORY_SUBJECT_ID,
                DEFAULT_MEMORY_ALGORITHM_VERSION,
                0,
                3,
                None,
                at(0),
            )
            .expect("enqueue memory job")
            .job
            .id()
    };

    let db = Arc::new(Db::open(&path).expect("reopen database"));
    let queue = JobQueue::new(db);
    let loaded = queue.get(job_id).expect("get persisted memory job");
    assert_eq!(loaded.item_id(), None);
    assert_eq!(loaded.subject_type(), JobSubjectType::MemoryGlobal);
    assert_eq!(loaded.subject_id(), "global");
    assert_eq!(loaded.status(), JobStatus::Queued);
    let repeated = queue
        .enqueue_memory(
            JobType::MemoryBootstrap,
            DEFAULT_MEMORY_SUBJECT_ID,
            DEFAULT_MEMORY_ALGORITHM_VERSION,
            0,
            3,
            None,
            at(10),
        )
        .expect("repeat memory enqueue after reopen");
    assert!(!repeated.created);
    assert_eq!(repeated.job.id(), job_id);
}

#[test]
fn concurrent_terminal_transitions_keep_exactly_one_winner() {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db = Arc::new(Db::open(&path).expect("open first handle"));
    let queue = JobQueue::new(Arc::clone(&db));
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "terminal-race", 0, 3, at(0));
    assert_eq!(claim(&queue, at(0), 30).id(), job.id());
    let other_db = Arc::new(Db::open(&path).expect("open second handle"));
    let other_queue = JobQueue::new(other_db);

    let barrier = Arc::new(Barrier::new(2));
    let job_id = job.id();
    let queue_win = queue.clone();
    let barrier_win = Arc::clone(&barrier);
    let succeed = thread::spawn(move || {
        barrier_win.wait();
        queue_win.succeed(job_id, 100, at(1))
    });
    let cancel = thread::spawn(move || {
        barrier.wait();
        other_queue.cancel(job_id, at(1))
    });

    let succeeded = succeed.join().expect("succeed thread");
    let cancelled = cancel.join().expect("cancel thread");
    let winners = [succeeded.is_ok(), cancelled.is_ok()]
        .iter()
        .filter(|won| **won)
        .count();
    assert_eq!(winners, 1, "exactly one terminal transition may win");

    let final_status = queue.get(job.id()).expect("get final job").status();
    assert!(
        matches!(final_status, JobStatus::Succeeded | JobStatus::Cancelled),
        "unexpected final status: {final_status}"
    );
    if final_status == JobStatus::Succeeded {
        assert!(succeeded.is_ok());
        let loser = cancelled.expect_err("losing cancel");
        assert_eq!(loser.code(), ErrorCode::JobStateError);
        assert_eq!(
            loser.details()["current_status"].as_str(),
            Some("succeeded")
        );
    } else {
        assert!(cancelled.is_ok());
        let loser = succeeded.expect_err("losing succeed");
        assert_eq!(loser.code(), ErrorCode::JobStateError);
        assert_eq!(
            loser.details()["current_status"].as_str(),
            Some("cancelled")
        );
    }
}

#[test]
fn has_active_item_job_only_sees_queued_running_and_retry_wait() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let now = at(0);
    let active = |job_type: JobType| {
        db.write(|transaction| JobQueue::has_active_item_job(transaction, item.id(), job_type))
            .expect("inspect active item jobs")
    };

    // No job at all.
    assert!(!active(JobType::ParseDocument));
    assert!(!active(JobType::ProcessPipeline));

    // A queued job is active, and only for its own type.
    let parse = enqueue_parse(&queue, item.id(), "active-queued", 0, 2, now);
    assert!(active(JobType::ParseDocument));
    assert!(
        !active(JobType::ProcessPipeline),
        "the filter is per job type"
    );
    assert!(!active(JobType::EmbedDocument));

    // A running job stays active.
    let claimed = claim(&queue, now, 60);
    assert_eq!(claimed.id(), parse.id());
    assert!(active(JobType::ParseDocument));

    // A terminal job is no longer active.
    queue
        .succeed(claimed.id(), 100, now)
        .expect("succeed the parse job");
    assert!(!active(JobType::ParseDocument));

    // A retryable failure becomes retry_wait, which is active again.
    let retried = enqueue_parse(&queue, item.id(), "active-retry", 0, 3, now);
    let claimed = claim(&queue, now, 60);
    assert_eq!(claimed.id(), retried.id());
    queue
        .fail(claimed.id(), "transient", None, true, now, None)
        .expect("schedule a retry");
    assert_eq!(
        queue.get(retried.id()).expect("get the job").status(),
        JobStatus::RetryWait
    );
    assert!(active(JobType::ParseDocument));
}

#[test]
fn delete_removes_single_job_across_statuses_and_rejects_missing() {
    let (dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let now = at(0);

    let queued = enqueue_parse(&queue, item.id(), "del-queued", 0, 3, now);
    let running = enqueue_parse(&queue, item.id(), "del-running", 0, 3, now);
    let retrying = enqueue_parse(&queue, item.id(), "del-retrying", 0, 3, now);
    let succeeded = enqueue_parse(&queue, item.id(), "del-succeeded", 0, 3, now);
    let failed = enqueue_parse(&queue, item.id(), "del-failed", 0, 3, now);
    let cancelled = enqueue_parse(&queue, item.id(), "del-cancelled", 0, 3, now);

    // Move rows into all 6 statuses.
    // Note: claim_next orders by priority DESC, created_at ASC, id ASC.
    let c1 = claim(&queue, now, 60);
    assert_eq!(c1.id(), queued.id());
    queue.cancel(c1.id(), now).expect("cancel first");

    let c2 = claim(&queue, now, 60);
    assert_eq!(c2.id(), running.id());
    // leave c2 running

    let c3 = claim(&queue, now, 60);
    assert_eq!(c3.id(), retrying.id());
    queue
        .fail(c3.id(), "transient", None, true, now, Some(120))
        .expect("retry_wait");

    let c4 = claim(&queue, now, 60);
    assert_eq!(c4.id(), succeeded.id());
    queue.succeed(c4.id(), 100, now).expect("succeed");

    let c5 = claim(&queue, now, 60);
    assert_eq!(c5.id(), failed.id());
    queue
        .fail(c5.id(), "fatal", None, false, now, None)
        .expect("fail");

    // `cancelled` remains queued; cancel one queued job directly and enqueue one fresh queued job.
    let kept_queued = enqueue_parse(&queue, item.id(), "del-kept", 0, 3, now);
    queue.cancel(cancelled.id(), now).expect("cancel queued");
    // Delete the freshly queued row and also delete the cancelled/running/retry_wait/succeeded/failed rows.
    for target in [
        kept_queued.id(),
        running.id(),
        retrying.id(),
        succeeded.id(),
        failed.id(),
        c1.id(),
    ] {
        queue.delete(target).expect("delete job");
        assert!(queue.find(target).expect("find deleted").is_none());
        expect_not_found(queue.delete(target));
    }

    // Only `cancelled` remains, and deleted queued/retry_wait jobs cannot be claimed.
    assert!(queue
        .claim_next(add(now, 500), 60, None)
        .expect("claim")
        .is_none());
    let counts = queue.count_by_status().expect("counts after deletes");
    assert_eq!(
        counts,
        JobCounts {
            cancelled: 1,
            ..JobCounts::default()
        }
    );

    // Unknown id fails cleanly with job_not_found.
    expect_not_found(queue.delete(JobId::new_v7()));

    // Persistence across database reopen.
    drop(queue);
    drop(db);
    let reopened_db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("reopen database"));
    let reopened_queue = JobQueue::new(reopened_db);
    assert!(reopened_queue.find(running.id()).expect("find").is_none());
    assert!(reopened_queue
        .find(cancelled.id())
        .expect("find remaining")
        .is_some());
}

#[test]
fn clear_all_deletes_every_status_and_persists_zero_counts() {
    let (dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let now = at(0);

    // Empty queue clears 0 rows.
    assert_eq!(queue.clear_all().expect("clear empty"), 0);

    let j1 = enqueue_parse(&queue, item.id(), "clr-1", 0, 3, now);
    let j2 = enqueue_parse(&queue, item.id(), "clr-2", 0, 3, now);
    let j3 = enqueue_parse(&queue, item.id(), "clr-3", 0, 3, now);
    let _j4 = enqueue_parse(&queue, item.id(), "clr-4", 0, 3, now);

    assert_eq!(claim(&queue, now, 60).id(), j1.id()); // running
    assert_eq!(claim(&queue, now, 60).id(), j2.id());
    queue.succeed(j2.id(), 100, now).expect("succeed");
    assert_eq!(claim(&queue, now, 60).id(), j3.id());
    queue
        .fail(j3.id(), "fatal", None, false, now, None)
        .expect("fail");

    let cleared = queue.clear_all().expect("clear all jobs");
    assert_eq!(cleared, 4);
    assert_eq!(
        queue.count_by_status().expect("counts after clear"),
        JobCounts::default()
    );
    assert!(queue
        .list(&JobListQuery::default())
        .expect("list after clear")
        .is_empty());
    assert_eq!(queue.clear_all().expect("second clear"), 0);

    // Item remains intact and counts stay zero across DB reopen.
    drop(queue);
    let reopened = Db::open(dir.path().join("infoworld.db")).expect("reopen database");
    reopened
        .read(|conn| {
            let found = get_item(conn, item.id(), false)?;
            assert!(found.is_some(), "clear_all must never delete items");
            Ok(())
        })
        .expect("verify item preserved");
    let reopened_queue = JobQueue::new(Arc::new(reopened));
    assert_eq!(
        reopened_queue.count_by_status().expect("counts"),
        JobCounts::default()
    );
}

#[test]
fn attempt_guarded_transitions_reject_stale_attempts_without_mutating_newer_attempt() {
    let (_dir, db, queue) = fixture();
    let item = seed_item(&db, 1);
    let job = enqueue_parse(&queue, item.id(), "attempt-guard", 0, 3, at(0));

    let attempt1 = claim(&queue, at(0), 10);
    assert_eq!(attempt1.attempts(), 1);
    // Lease expires and attempt 2 takes over.
    assert_eq!(queue.reclaim_expired_leases(at(10)).expect("reclaim"), 1);
    let attempt2 = claim(&queue, at(10), 60);
    assert_eq!(attempt2.attempts(), 2);
    assert_eq!(attempt2.lease_expires_at(), Some(at(70)));

    for err in [
        expect_state_error(
            queue.renew_lease_for_attempt(job.id(), 1, 120, at(11)),
            "running",
            "running",
        ),
        expect_state_error(
            queue.update_progress_for_attempt(job.id(), 1, 90, at(11)),
            "running",
            "running",
        ),
        expect_state_error(
            queue.succeed_for_attempt(job.id(), 1, 100, at(11)),
            "running",
            "succeeded",
        ),
        expect_state_error(
            queue.fail_for_attempt(job.id(), 1, "fatal", Some("stale"), false, at(11), None),
            "running",
            "failed",
        ),
    ] {
        assert_eq!(err.details()["expected_attempts"], 1);
        assert_eq!(err.details()["actual_attempts"], 2);
    }

    // Attempt 2 remains untouched.
    let current = queue.get(job.id()).expect("get job");
    assert_eq!(current.status(), JobStatus::Running);
    assert_eq!(current.attempts(), 2);
    assert_eq!(current.progress(), 0);
    assert_eq!(current.lease_expires_at(), Some(at(70)));

    // Current attempt transitions work normally.
    let progressed = queue
        .update_progress_for_attempt(job.id(), 2, 50, at(12))
        .expect("progress for attempt 2");
    assert_eq!(progressed.progress(), 50);
    let renewed = queue
        .renew_lease_for_attempt(job.id(), 2, 120, at(12))
        .expect("renew for attempt 2");
    assert_eq!(renewed.lease_expires_at(), Some(at(132)));
    let done = queue
        .succeed_for_attempt(job.id(), 2, 100, at(13))
        .expect("succeed for attempt 2");
    assert_eq!(done.status(), JobStatus::Succeeded);
    // Idempotent for the matching attempt, still rejects stale attempt 1.
    assert_eq!(
        queue
            .succeed_for_attempt(job.id(), 2, 100, at(14))
            .expect("idempotent succeed")
            .status(),
        JobStatus::Succeeded
    );
    expect_state_error(
        queue.succeed_for_attempt(job.id(), 1, 100, at(14)),
        "succeeded",
        "succeeded",
    );
}
