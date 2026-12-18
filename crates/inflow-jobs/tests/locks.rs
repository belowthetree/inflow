//! Behavioural tests for the cross-process lock (`inflow_jobs::ProcessLock`).
//!
//! Every test uses a fresh database under [`inflow_testkit::TempDataDir`] and an
//! explicit `now`, so leases are expired without sleeping. The suite covers the
//! review-round-11 §2.4 contract: first acquisition, foreign-owner rejection,
//! same-owner renewal, expired takeover with fencing, stale-owner renew/release
//! rejection, Drop release, boundary validation and lost-lock reporting.

use std::sync::{Arc, Barrier};
use std::thread;

use chrono::{DateTime, TimeZone, Utc};
use rusqlite::OptionalExtension;

use inflow_domain::{ErrorCode, IwError};
use inflow_jobs::{ProcessLock, MAX_LOCK_LEASE_SECONDS, MAX_LOCK_NAME_LENGTH};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

// ---------------------------------------------------------------------------
// fixtures and helpers
// ---------------------------------------------------------------------------

const BASE_MICROS: i64 = 1_780_000_000_000_000;

const OWNER_A: &str = "11111111-1111-4111-8111-111111111111";
const OWNER_B: &str = "22222222-2222-4222-8222-222222222222";
const OWNER_C: &str = "33333333-3333-4333-8333-333333333333";

fn at(seconds: i64) -> DateTime<Utc> {
    Utc.timestamp_micros(BASE_MICROS + seconds * 1_000_000)
        .single()
        .expect("valid timestamp")
}

fn fixture() -> (TempDataDir, Arc<Db>) {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("open fresh database"));
    (dir, db)
}

fn acquire(
    db: &Arc<Db>,
    name: &str,
    owner: &str,
    now: DateTime<Utc>,
    lease_seconds: u32,
) -> inflow_domain::Result<ProcessLock> {
    ProcessLock::acquire(Arc::clone(db), name, owner, now, lease_seconds)
}

fn must_acquire(
    db: &Arc<Db>,
    name: &str,
    owner: &str,
    now: DateTime<Utc>,
    lease_seconds: u32,
) -> ProcessLock {
    acquire(db, name, owner, now, lease_seconds).expect("acquire lock")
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
    assert_eq!(error.details()["field"], field);
    error
}

#[derive(Debug, PartialEq, Eq)]
struct StoredLock {
    owner_id: String,
    fencing_token: i64,
    acquired_at: i64,
    expires_at: i64,
}

fn stored_lock(db: &Db, name: &str) -> Option<StoredLock> {
    db.read(|connection| {
        connection
            .query_row(
                "SELECT owner_id, fencing_token, acquired_at, expires_at
                 FROM locks WHERE name = ?1",
                [name],
                |row| {
                    Ok(StoredLock {
                        owner_id: row.get(0)?,
                        fencing_token: row.get(1)?,
                        acquired_at: row.get(2)?,
                        expires_at: row.get(3)?,
                    })
                },
            )
            .optional()
            .map_err(|error| IwError::storage(format!("read locks: {error}")))
    })
    .expect("read the locks table")
}

// ---------------------------------------------------------------------------
// acquisition
// ---------------------------------------------------------------------------

#[test]
fn acquiring_a_free_name_inserts_fencing_token_one() {
    let (_dir, db) = fixture();
    let lock = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 30);

    assert_eq!(lock.name(), "jobs.worker");
    assert_eq!(lock.owner_id(), OWNER_A);
    assert_eq!(lock.fencing_token(), 1);
    assert_eq!(lock.acquired_at(), at(0));
    assert_eq!(lock.expires_at(), at(30));
    assert!(!lock.is_expired(at(29)));
    assert!(lock.is_expired(at(30)));

    assert_eq!(
        stored_lock(&db, "jobs.worker"),
        Some(StoredLock {
            owner_id: OWNER_A.to_owned(),
            fencing_token: 1,
            acquired_at: at(0).timestamp_micros(),
            expires_at: at(30).timestamp_micros(),
        })
    );
}

#[test]
fn a_foreign_unexpired_lock_is_rejected() {
    let (_dir, db) = fixture();
    let held = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 30);

    let error = expect_error(
        acquire(&db, "jobs.worker", OWNER_B, at(10), 30),
        ErrorCode::JobStateError,
    );
    assert!(error.message().contains("another owner"));
    assert_eq!(error.details()["name"], "jobs.worker");

    // The rejection is not a takeover: A still owns the original token/expiry.
    assert_eq!(held.fencing_token(), 1);
    assert_eq!(
        stored_lock(&db, "jobs.worker"),
        Some(StoredLock {
            owner_id: OWNER_A.to_owned(),
            fencing_token: 1,
            acquired_at: at(0).timestamp_micros(),
            expires_at: at(30).timestamp_micros(),
        })
    );
}

#[test]
fn same_owner_reacquire_renews_without_changing_the_token() {
    let (_dir, db) = fixture();
    let _first = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);

    let renewed = must_acquire(&db, "jobs.worker", OWNER_A, at(5), 20);
    assert_eq!(renewed.fencing_token(), 1);
    assert_eq!(renewed.acquired_at(), at(0));
    assert_eq!(renewed.expires_at(), at(25));

    let stored = stored_lock(&db, "jobs.worker").expect("row");
    assert_eq!(stored.owner_id, OWNER_A);
    assert_eq!(stored.fencing_token, 1);
    assert_eq!(stored.acquired_at, at(0).timestamp_micros());
    assert_eq!(stored.expires_at, at(25).timestamp_micros());
}

#[test]
fn an_expired_lock_is_taken_over_with_a_higher_fencing_token() {
    let (_dir, db) = fixture();
    let first = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);

    let second = must_acquire(&db, "jobs.worker", OWNER_B, at(10), 10);
    assert_eq!(second.owner_id(), OWNER_B);
    assert_eq!(second.fencing_token(), first.fencing_token() + 1);
    assert_eq!(second.acquired_at(), at(10));
    assert_eq!(second.expires_at(), at(20));

    let third = must_acquire(&db, "jobs.worker", OWNER_C, at(20), 5);
    assert_eq!(third.fencing_token(), 3);
    assert_eq!(
        stored_lock(&db, "jobs.worker"),
        Some(StoredLock {
            owner_id: OWNER_C.to_owned(),
            fencing_token: 3,
            acquired_at: at(20).timestamp_micros(),
            expires_at: at(25).timestamp_micros(),
        })
    );
}

#[test]
fn an_old_owner_can_neither_renew_nor_release_the_new_owner_lock() {
    let (_dir, db) = fixture();
    let mut stale = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);
    let mut current = must_acquire(&db, "jobs.worker", OWNER_B, at(10), 100);
    assert_eq!(current.fencing_token(), 2);

    let renewal = expect_error(stale.renew(at(11), 5), ErrorCode::JobStateError);
    assert!(renewal.message().contains("no longer owned"));
    assert!(!stale.release().expect("release attempt"));
    assert!(!stale.verify(at(11)).expect("verify stale"));

    // The successor is untouched and can still renew/release.
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").owner_id,
        OWNER_B
    );
    current.renew(at(12), 100).expect("current owner renews");
    assert!(current.release().expect("current owner releases"));
    assert_eq!(stored_lock(&db, "jobs.worker"), None);
    assert!(!stale.release().expect("release twice"));
}

#[test]
fn drop_releases_the_row_for_the_next_owner() {
    let (_dir, db) = fixture();
    {
        let lock = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 30);
        assert_eq!(lock.fencing_token(), 1);
    }
    assert_eq!(stored_lock(&db, "jobs.worker"), None);

    let next = must_acquire(&db, "jobs.worker", OWNER_B, at(0), 30);
    assert_eq!(next.fencing_token(), 1);
}

#[test]
fn dropping_a_stale_owner_does_not_delete_the_successors_row() {
    let (_dir, db) = fixture();
    let stale = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);
    let mut current = must_acquire(&db, "jobs.worker", OWNER_B, at(10), 30);
    drop(stale);

    let stored = stored_lock(&db, "jobs.worker").expect("row survives");
    assert_eq!(stored.owner_id, OWNER_B);
    assert_eq!(stored.fencing_token, current.fencing_token());
    current.renew(at(11), 30).expect("successor still holds it");
}

// ---------------------------------------------------------------------------
// renewal and verification
// ---------------------------------------------------------------------------

#[test]
fn renew_advances_local_expiry_and_never_shortens_the_lease() {
    let (_dir, db) = fixture();
    let mut lock = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);
    assert_eq!(lock.expires_at(), at(10));

    // First renewal: the local snapshot must move to the new expiry.
    lock.renew(at(20), 100).expect("first renewal");
    assert_eq!(lock.expires_at(), at(120));
    assert_eq!(lock.fencing_token(), 1);
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").expires_at,
        at(120).timestamp_micros()
    );

    // Second renewal uses a shorter lease and starts after the *original*
    // expiry; the accepted lease must not shrink back to the short candidate.
    lock.renew(at(25), 5).expect("second renewal");
    assert_eq!(lock.expires_at(), at(120));
    assert_eq!(lock.fencing_token(), 1);
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").expires_at,
        at(120).timestamp_micros()
    );
    assert!(!lock.is_expired(at(119)));
    assert!(lock.is_expired(at(120)));
}

#[test]
fn renew_after_release_reports_a_lost_lock() {
    let (_dir, db) = fixture();
    let mut lock = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 30);
    assert!(lock.release().expect("release"));
    let error = expect_error(lock.renew(at(1), 30), ErrorCode::JobStateError);
    assert!(error.message().contains("no longer owned"));
    assert_eq!(error.details()["fencing_token"], 1);
}

#[test]
fn verify_requires_owner_token_and_an_unexpired_row() {
    let (_dir, db) = fixture();
    let first = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 10);
    assert!(first.verify(at(0)).expect("fresh"));
    assert!(first.verify(at(9)).expect("before expiry"));
    assert!(!first.verify(at(10)).expect("expired"));

    let second = must_acquire(&db, "jobs.worker", OWNER_B, at(10), 10);
    assert!(!first.verify(at(11)).expect("stale"));
    assert!(second.verify(at(11)).expect("current"));

    assert!(second.release().expect("release"));
    assert!(!second.verify(at(12)).expect("released"));
}

// ---------------------------------------------------------------------------
// validation and boundaries
// ---------------------------------------------------------------------------

#[test]
fn name_and_owner_and_lease_boundaries_are_validated() {
    let (_dir, db) = fixture();

    for name in ["", "   "] {
        let error = expect_field_error(
            acquire(&db, name, OWNER_A, at(0), 30),
            ErrorCode::ValidationError,
            "name",
        );
        assert!(error.message().contains("between 1 and 100"));
    }
    let too_long = "n".repeat(MAX_LOCK_NAME_LENGTH + 1);
    expect_field_error(
        acquire(&db, &too_long, OWNER_A, at(0), 30),
        ErrorCode::ValidationError,
        "name",
    );

    for owner in ["not-a-uuid", "", "123e4567e89b42d3a456426614174000"] {
        expect_field_error(
            acquire(&db, "jobs.worker", owner, at(0), 30),
            ErrorCode::ValidationError,
            "owner_id",
        );
    }

    for lease in [0, MAX_LOCK_LEASE_SECONDS + 1] {
        expect_field_error(
            acquire(&db, "jobs.worker", OWNER_A, at(0), lease),
            ErrorCode::ValidationError,
            "lease_seconds",
        );
    }

    // Exactly at both limits is accepted.
    let at_limit = "n".repeat(MAX_LOCK_NAME_LENGTH);
    let mut lock = must_acquire(&db, &at_limit, OWNER_A, at(0), MAX_LOCK_LEASE_SECONDS);
    assert_eq!(lock.name().chars().count(), MAX_LOCK_NAME_LENGTH);
    assert_eq!(lock.expires_at(), at(i64::from(MAX_LOCK_LEASE_SECONDS)));
    expect_field_error(
        lock.renew(at(1), 0),
        ErrorCode::ValidationError,
        "lease_seconds",
    );
    lock.renew(at(1), 1)
        .expect("renew at the lower lease bound");
}

#[test]
fn names_are_trimmed_and_owners_are_normalised_to_lowercase() {
    let (_dir, db) = fixture();
    let upper_owner = OWNER_A.to_uppercase();
    let lock = must_acquire(&db, "  jobs.worker  ", &upper_owner, at(0), 30);
    assert_eq!(lock.name(), "jobs.worker");
    assert_eq!(lock.owner_id(), OWNER_A);
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").owner_id,
        OWNER_A
    );
}

#[test]
fn timestamps_are_stored_at_microsecond_granularity() {
    let (_dir, db) = fixture();
    let now = at(0) + chrono::Duration::nanoseconds(1234);
    let lock = must_acquire(&db, "jobs.worker", OWNER_A, now, 1);
    assert_eq!(lock.acquired_at().timestamp_subsec_nanos() % 1000, 0);
    assert_eq!(
        lock.acquired_at(),
        at(0) + chrono::Duration::microseconds(1)
    );
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").expires_at,
        (at(1) + chrono::Duration::microseconds(1)).timestamp_micros()
    );
}

#[test]
fn only_one_of_many_concurrent_owners_can_acquire() {
    let (_dir, db) = fixture();
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for index in 0..8 {
        let db = Arc::clone(&db);
        let barrier = Arc::clone(&barrier);
        handles.push(thread::spawn(move || {
            let owner = format!("00000000-0000-4000-8000-{index:012}");
            barrier.wait();
            ProcessLock::acquire(db, "jobs.worker", &owner, at(0), 60)
        }));
    }

    let mut winners = Vec::new();
    let mut rejections = 0;
    for handle in handles {
        match handle.join().expect("acquirer thread") {
            Ok(lock) => winners.push(lock),
            Err(error) => {
                assert_eq!(error.code(), ErrorCode::JobStateError);
                rejections += 1;
            }
        }
    }
    assert_eq!(winners.len(), 1, "exactly one acquirer may win");
    assert_eq!(rejections, 7);
    assert_eq!(winners[0].fencing_token(), 1);
}

#[test]
fn acquire_reclaiming_owner_reclaims_matching_dead_owner_and_protects_others() {
    let (_dir, db) = fixture();
    let mut stale = must_acquire(&db, "jobs.worker", OWNER_A, at(0), 300);
    assert_eq!(stale.fencing_token(), 1);

    // Mismatched dead_owner_id must still refuse takeover while unexpired.
    let mismatch_err = ProcessLock::acquire_reclaiming_owner(
        Arc::clone(&db),
        "jobs.worker",
        OWNER_B,
        Some(OWNER_C),
        at(10),
        300,
    )
    .expect_err("non-matching active owner must not be stolen");
    assert_eq!(mismatch_err.code(), ErrorCode::JobStateError);
    assert_eq!(
        stored_lock(&db, "jobs.worker").expect("row").owner_id,
        OWNER_A
    );

    // Matching dead_owner_id reclaims immediately before expiry and bumps fencing_token.
    let reclaimed = ProcessLock::acquire_reclaiming_owner(
        Arc::clone(&db),
        "jobs.worker",
        OWNER_B,
        Some(&OWNER_A.to_uppercase()),
        at(10),
        300,
    )
    .expect("matching dead owner must be reclaimed immediately");
    assert_eq!(reclaimed.owner_id(), OWNER_B);
    assert_eq!(reclaimed.fencing_token(), 2);

    // Stale owner is fenced out for renew/release.
    expect_error(stale.renew(at(20), 60), ErrorCode::JobStateError);
    assert!(!stale.release().expect("stale release does not error"));
    assert!(reclaimed.verify(at(20)).expect("verify current lock"));
    let stored = stored_lock(&db, "jobs.worker").expect("reclaimed lock stays intact");
    assert_eq!(stored.owner_id, OWNER_B);
    assert_eq!(stored.fencing_token, 2);

    reclaimed.release().expect("release reclaimed lock");
    assert_eq!(stored_lock(&db, "jobs.worker"), None);
}

#[test]
fn lock_token_verify_in_tx_detects_expiry_and_takeover() {
    let (_dir, db) = fixture();
    let first = must_acquire(&db, "subscription.digest.d1", OWNER_A, at(0), 10);
    let token = first.token();

    db.write(|tx| {
        assert!(token.verify_in_tx(tx, at(9))?);
        assert!(!token.verify_in_tx(tx, at(10))?);
        Ok(())
    })
    .expect("in-tx verify before and at expiry");

    let second = must_acquire(&db, "subscription.digest.d1", OWNER_B, at(10), 20);
    db.write(|tx| {
        assert!(!token.verify_in_tx(tx, at(11))?);
        assert!(second.verify_in_tx(tx, at(11))?);
        Ok(())
    })
    .expect("in-tx verify after takeover");
}
