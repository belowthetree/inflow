//! Integration tests for `inflow_storage::subscriptions`.

use chrono::{Duration, Utc};
use inflow_domain::enums::{
    CloudPolicy, ItemType, SecurityLevel, SourceKind, SubscriptionAutoPipelineMode,
    SubscriptionKind, SubscriptionRunStatus, SubscriptionRunTrigger, SubscriptionStatus,
};
use inflow_domain::ids::{ItemId, SourceId};
use inflow_domain::models::{Item, JsonMap, Source};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_storage::subscriptions::{
    delete_subscription, find_active_item_by_source_uri, find_active_item_by_url_source,
    finish_subscription_run, get_subscription, get_subscription_item, get_subscription_run,
    ingested_counts_by_subscription, insert_subscription, insert_subscription_run,
    latest_runs_by_subscription, list_subscription_runs, list_subscriptions,
    mark_subscription_items_deleted_for_item, plan_subscription_item_deletion,
    prune_subscription_runs, subscription_items_by_keys, update_subscription_sync_state,
    upsert_subscription_item, FinishSubscriptionRun, SubscriptionItemOwnership,
    SubscriptionItemRecord, SubscriptionItemStatus, SubscriptionRecord, SubscriptionRunRecord,
    SubscriptionSyncStatePatch,
};
use inflow_testkit::TempDataDir;
use uuid::Uuid;

fn open_db() -> (TempDataDir, Db) {
    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
    (dir, db)
}

fn sample_sub(id: &str, name: &str, now: chrono::DateTime<Utc>) -> SubscriptionRecord {
    SubscriptionRecord {
        id: id.to_owned(),
        kind: SubscriptionKind::RssAtom,
        name: name.to_owned(),
        enabled: true,
        status: SubscriptionStatus::Active,
        config_json: r#"{"url":"https://example.com/feed.xml"}"#.to_owned(),
        cursor_json: "{}".to_owned(),
        poll_interval_sec: 1800,
        security_level: SecurityLevel::Normal,
        cloud_policy: CloudPolicy::CloudAllowed,
        default_category: Some("Tech".to_owned()),
        default_tags: vec!["rss".to_owned()],
        auto_pipeline_mode: SubscriptionAutoPipelineMode::FollowGlobal,
        max_items_per_sync: 20,
        last_synced_at: None,
        next_sync_at: Some(now),
        consecutive_failures: 0,
        backoff_until: None,
        last_error_code: None,
        last_error_message: None,
        created_at: now,
        updated_at: now,
    }
}

fn seed_item(db: &Db, now: chrono::DateTime<Utc>, title: &str) -> ItemId {
    let item = Item::new(ItemId::new_v7(), title)
        .expect("construct item")
        .with_primary_type(ItemType::Webpage)
        .with_timestamps(now, now)
        .expect("timestamps");
    let id = item.id();
    db.write(|tx| repositories::insert_item(tx, &item))
        .expect("insert item");
    id
}

#[test]
fn subscription_crud_ledger_ownership_and_runs_round_trip() {
    let (_dir, db) = open_db();
    let now = inflow_domain::validate::utc_now();
    let sub_a = "11111111-1111-4111-8111-111111111111";
    let sub_b = "22222222-2222-4222-8222-222222222222";

    db.write(|tx| {
        insert_subscription(tx, &sample_sub(sub_a, "Sub A", now))?;
        insert_subscription(tx, &sample_sub(sub_b, "Sub B", now + Duration::seconds(1)))?;
        Ok(())
    })
    .expect("insert two subscriptions");

    let list = db.read(list_subscriptions).expect("list");
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, sub_a);
    assert_eq!(
        db.read(|c| get_subscription(c, sub_a))
            .expect("get")
            .expect("present")
            .name,
        "Sub A"
    );

    // Seed three items:
    // 1. exclusive created by Sub A
    // 2. created by Sub A and also linked by Sub B (shared)
    // 3. user-captured item linked_existing by Sub A
    let item_exclusive = seed_item(&db, now, "Exclusive");
    let item_shared = seed_item(&db, now, "Shared");
    let item_manual = seed_item(&db, now, "Manual");
    let hash = "b".repeat(64);

    db.write(|tx| {
        for (idx, (sub, item_id, own, key)) in [
            (
                sub_a,
                item_exclusive,
                SubscriptionItemOwnership::Created,
                "k1",
            ),
            (sub_a, item_shared, SubscriptionItemOwnership::Created, "k2"),
            (
                sub_b,
                item_shared,
                SubscriptionItemOwnership::LinkedExisting,
                "k2b",
            ),
            (
                sub_a,
                item_manual,
                SubscriptionItemOwnership::LinkedExisting,
                "k3",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            upsert_subscription_item(
                tx,
                &SubscriptionItemRecord {
                    id: Uuid::now_v7().hyphenated().to_string(),
                    subscription_id: sub.to_owned(),
                    external_key: key.to_owned(),
                    content_hash: hash.clone(),
                    item_id: Some(item_id),
                    ownership: own,
                    published_at: Some(now + Duration::seconds(idx as i64)),
                    first_seen_at: now,
                    last_seen_at: now,
                    status: SubscriptionItemStatus::Ingested,
                },
            )?;
        }
        Ok(())
    })
    .expect("seed ledger items");

    let batch = db
        .read(|c| {
            subscription_items_by_keys(
                c,
                sub_a,
                &["k1".to_owned(), "k2".to_owned(), "missing".to_owned()],
            )
        })
        .expect("batch read");
    assert_eq!(batch.len(), 2);
    assert_eq!(batch["k1"].ownership, SubscriptionItemOwnership::Created);

    let counts = db.read(ingested_counts_by_subscription).expect("counts");
    assert_eq!(counts.get(sub_a), Some(&3));
    assert_eq!(counts.get(sub_b), Some(&1));

    // Ownership deletion plan for Sub A: only item_exclusive can be deleted;
    // item_shared (referenced by Sub B) and item_manual (linked_existing) must be retained!
    let plan = db
        .read(|c| plan_subscription_item_deletion(c, sub_a))
        .expect("plan deletion");
    assert_eq!(plan.deletable_exclusive_item_ids, vec![item_exclusive]);
    assert_eq!(plan.retained_shared_count, 2);

    // User deletes item_shared directly -> both ledgers mark deleted_by_user.
    db.write(|tx| {
        let marked =
            mark_subscription_items_deleted_for_item(tx, item_shared, now + Duration::seconds(5))?;
        assert_eq!(marked, 2);
        Ok(())
    })
    .expect("mark deleted");
    assert_eq!(
        db.read(|c| get_subscription_item(c, sub_b, "k2b"))
            .expect("get sub_b ledger")
            .expect("present")
            .status,
        SubscriptionItemStatus::DeletedByUser
    );

    // Update sync state and verify run lifecycle + pruning.
    db.write(|tx| {
        update_subscription_sync_state(
            tx,
            &SubscriptionSyncStatePatch {
                id: sub_a.to_owned(),
                status: SubscriptionStatus::Active,
                config_json: None,
                cursor_json: r#"{"etag":"\"v1\""}"#.to_owned(),
                last_synced_at: Some(now),
                next_sync_at: Some(now + Duration::minutes(30)),
                consecutive_failures: 0,
                backoff_until: None,
                last_error_code: None,
                last_error_message: None,
                updated_at: now,
            },
        )?;
        for i in 0..5_i64 {
            let run_id = Uuid::now_v7().hyphenated().to_string();
            let started = now + Duration::seconds(i * 10);
            insert_subscription_run(
                tx,
                &SubscriptionRunRecord {
                    id: run_id.clone(),
                    subscription_id: sub_a.to_owned(),
                    trigger: SubscriptionRunTrigger::Manual,
                    status: SubscriptionRunStatus::Running,
                    fetched_count: 0,
                    ingested_count: 0,
                    deduped_count: 0,
                    filtered_count: 0,
                    error_code: None,
                    error_message: None,
                    started_at: started,
                    finished_at: None,
                    duration_ms: None,
                },
            )?;
            finish_subscription_run(
                tx,
                &FinishSubscriptionRun {
                    id: run_id.clone(),
                    status: SubscriptionRunStatus::Succeeded,
                    fetched_count: 3,
                    ingested_count: 2,
                    deduped_count: 1,
                    filtered_count: 0,
                    error_code: None,
                    error_message: None,
                    finished_at: started + Duration::seconds(2),
                    duration_ms: 2000,
                },
            )?;
        }
        // An in-flight running row older than newer rows must NOT be pruned and must remain
        // directly readable via get_subscription_run regardless of sort order.
        let active_run_id = Uuid::now_v7().hyphenated().to_string();
        insert_subscription_run(
            tx,
            &SubscriptionRunRecord {
                id: active_run_id.clone(),
                subscription_id: sub_a.to_owned(),
                trigger: SubscriptionRunTrigger::Manual,
                status: SubscriptionRunStatus::Running,
                fetched_count: 0,
                ingested_count: 0,
                deduped_count: 0,
                filtered_count: 0,
                error_code: None,
                error_message: None,
                started_at: now - Duration::seconds(5),
                finished_at: None,
                duration_ms: None,
            },
        )?;
        prune_subscription_runs(tx, sub_a, 3)?;
        assert_eq!(
            get_subscription_run(tx, &active_run_id)?
                .expect("in-flight run preserved")
                .status,
            SubscriptionRunStatus::Running
        );
        finish_subscription_run(
            tx,
            &FinishSubscriptionRun {
                id: active_run_id,
                status: SubscriptionRunStatus::Failed,
                fetched_count: 0,
                ingested_count: 0,
                deduped_count: 0,
                filtered_count: 0,
                error_code: Some("test".to_owned()),
                error_message: Some("cleanup".to_owned()),
                finished_at: now,
                duration_ms: 100,
            },
        )?;
        prune_subscription_runs(tx, sub_a, 3)?;
        Ok(())
    })
    .expect("sync state and runs");

    let runs = db
        .read(|c| list_subscription_runs(c, sub_a, 10, 0))
        .expect("list runs");
    assert_eq!(runs.len(), 3);
    assert_eq!(runs[0].status, SubscriptionRunStatus::Succeeded);
    let latest = db.read(latest_runs_by_subscription).expect("latest map");
    assert_eq!(latest.get(sub_a).map(|r| &r.id), Some(&runs[0].id));

    assert!(db
        .write(|tx| delete_subscription(tx, sub_a))
        .expect("delete sub_a"));
    assert!(db
        .read(|c| get_subscription(c, sub_a))
        .expect("get deleted")
        .is_none());
}

#[test]
fn find_active_item_by_url_source_skips_soft_deleted() {
    let (_dir, db) = open_db();
    let now = Utc::now();
    let url = "https://example.com/articles/42";
    let item_id = ItemId::new_v7();

    db.write(|tx| {
        let item = Item::new(item_id, "Article 42")?
            .with_primary_type(ItemType::Webpage)
            .with_timestamps(now, now)?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Url,
            url,
            now,
            None,
            JsonMap::new(),
        )?;
        repositories::insert_item(tx, &item)?;
        repositories::add_source(tx, &source)?;
        Ok(())
    })
    .expect("seed active url item");

    assert_eq!(
        db.read(|c| find_active_item_by_url_source(c, url))
            .expect("lookup active"),
        Some(item_id)
    );
    assert_eq!(
        db.read(|c| find_active_item_by_url_source(c, "https://example.com/missing"))
            .expect("lookup missing"),
        None
    );

    db.write(|tx| {
        let stored = repositories::get_item(tx, item_id, false)?.expect("item");
        let deleted = stored.with_deleted_at(Some(now));
        repositories::update_item(tx, &deleted)?;
        Ok(())
    })
    .expect("soft delete");

    assert_eq!(
        db.read(|c| find_active_item_by_url_source(c, url))
            .expect("lookup soft deleted"),
        None
    );
}

#[test]
fn find_active_item_by_source_uri_dedups_email_message_ids() {
    let (_dir, db) = open_db();
    let now = Utc::now();
    let uri = "email:msgid:news-42@digest.example";
    let item_id = ItemId::new_v7();

    db.write(|tx| {
        let item = Item::new(item_id, "Digest 42")?
            .with_primary_type(ItemType::Email)
            .with_timestamps(now, now)?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Text,
            uri,
            now,
            Some("subscription_email"),
            JsonMap::new(),
        )?;
        repositories::insert_item(tx, &item)?;
        repositories::add_source(tx, &source)?;
        Ok(())
    })
    .expect("seed active email item");

    assert_eq!(
        db.read(|c| find_active_item_by_source_uri(c, SourceKind::Text, uri))
            .expect("lookup active email"),
        Some(item_id)
    );
    assert_eq!(
        db.read(|c| find_active_item_by_source_uri(c, SourceKind::Url, uri))
            .expect("wrong source kind must not match"),
        None
    );
}
