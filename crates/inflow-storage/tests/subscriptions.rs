//! Integration tests for `inflow_storage::subscriptions`.

use chrono::{Duration, Utc};
use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemType, SecurityLevel, SourceKind, SubscriptionAutoPipelineMode,
    SubscriptionDigestCadence, SubscriptionDigestGenerationMode, SubscriptionDigestRunStatus,
    SubscriptionDigestScopeKind, SubscriptionKind, SubscriptionRunStatus, SubscriptionRunTrigger,
    SubscriptionStatus,
};
use inflow_domain::ids::{DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::models::{Document, Item, JsonMap, Revision, Source};
use inflow_storage::db::Db;
use inflow_storage::repositories;
use inflow_storage::subscriptions::{
    delete_subscription, delete_subscription_digest, find_active_item_by_source_uri,
    find_active_item_by_url_source, finish_subscription_digest_run, finish_subscription_run,
    get_subscription, get_subscription_digest, get_subscription_digest_run, get_subscription_item,
    get_subscription_run, ingested_counts_by_subscription, insert_subscription,
    insert_subscription_digest, insert_subscription_digest_run, insert_subscription_run,
    latest_digest_runs_by_digest, latest_runs_by_subscription, list_digest_candidate_items,
    list_digest_generated_item_ids, list_subscription_digest_runs, list_subscription_digests,
    list_subscription_runs, list_subscriptions, mark_subscription_items_deleted_for_item,
    plan_subscription_item_deletion, prune_subscription_digest_runs, prune_subscription_runs,
    subscription_items_by_keys, update_subscription_digest, update_subscription_digest_state,
    update_subscription_sync_state, upsert_subscription_item, FinishSubscriptionDigestRun,
    FinishSubscriptionRun, SubscriptionDigestRecord, SubscriptionDigestRunRecord,
    SubscriptionDigestStatePatch, SubscriptionItemOwnership, SubscriptionItemRecord,
    SubscriptionItemStatus, SubscriptionRecord, SubscriptionRunRecord, SubscriptionSyncStatePatch,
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

#[test]
fn digest_crud_runs_pruning_candidates_and_generated_item_lookup() {
    let (_dir, db) = open_db();
    let now = Utc::now();
    let sub_a = "11111111-1111-4111-8111-111111111111";
    let sub_b = "22222222-2222-4222-8222-222222222222";
    let digest_id = "33333333-3333-4333-8333-333333333333";

    let shared_item_id = ItemId::new_v7();
    let secret_item_id = ItemId::new_v7();
    let digest_item_id = ItemId::new_v7();
    let other_digest_item_id = ItemId::new_v7();

    db.write(|tx| {
        insert_subscription(tx, &sample_sub(sub_a, "Feed A", now))?;
        insert_subscription(tx, &sample_sub(sub_b, "Feed B", now))?;

        // Shared ingested article referenced by both sub_a (created) and sub_b (linked_existing)
        let shared = Item::new(shared_item_id, "Shared Rust Release")?
            .with_primary_type(ItemType::Webpage)
            .with_timestamps(now - Duration::hours(2), now - Duration::hours(2))?;
        let shared_doc = Document::from_parts(
            DocumentId::new_v7(),
            shared_item_id,
            1,
            "Rust 1.90 brings faster compilation and better diagnostics.",
            "builtin.subscription_feed",
            "1",
            &"a".repeat(64),
            now - Duration::hours(2),
            Some("https://blog.rust-lang.org/1.90"),
        )?;
        let mut meta = JsonMap::new();
        meta.insert("author".to_owned(), serde_json::json!("Rust Team"));
        let shared_src = Source::from_parts(
            SourceId::new_v7(),
            shared_item_id,
            SourceKind::Url,
            "https://blog.rust-lang.org/1.90",
            now - Duration::hours(2),
            Some("subscription_feed"),
            meta,
        )?;
        let rev = Revision::from_parts(
            RevisionId::new_v7(),
            shared_item_id,
            1,
            JsonMap::new(),
            ActorKind::Parser,
            now - Duration::hours(2),
        )?;
        repositories::insert_item(tx, &shared)?;
        repositories::add_source(tx, &shared_src)?;
        repositories::add_document(tx, &shared_doc, shared.title())?;
        repositories::add_revision(tx, &rev)?;

        upsert_subscription_item(
            tx,
            &SubscriptionItemRecord {
                id: Uuid::now_v7().hyphenated().to_string(),
                subscription_id: sub_a.to_owned(),
                external_key: "shared-1".to_owned(),
                content_hash: "b".repeat(64),
                item_id: Some(shared_item_id),
                ownership: SubscriptionItemOwnership::Created,
                published_at: Some(now - Duration::hours(2)),
                first_seen_at: now - Duration::hours(2),
                last_seen_at: now - Duration::hours(2),
                status: SubscriptionItemStatus::Ingested,
            },
        )?;
        upsert_subscription_item(
            tx,
            &SubscriptionItemRecord {
                id: Uuid::now_v7().hyphenated().to_string(),
                subscription_id: sub_b.to_owned(),
                external_key: "shared-1-b".to_owned(),
                content_hash: "b".repeat(64),
                item_id: Some(shared_item_id),
                ownership: SubscriptionItemOwnership::LinkedExisting,
                published_at: Some(now - Duration::hours(1)),
                first_seen_at: now - Duration::hours(1),
                last_seen_at: now - Duration::hours(1),
                status: SubscriptionItemStatus::Ingested,
            },
        )?;

        // Secret item (must never be surfaced by candidate query)
        let secret = Item::new(secret_item_id, "Secret Vault")?
            .with_security_level(SecurityLevel::Secret)
            .with_cloud_policy(CloudPolicy::LocalOnly)
            .with_timestamps(now - Duration::hours(1), now - Duration::hours(1))?;
        repositories::insert_item(tx, &secret)?;
        upsert_subscription_item(
            tx,
            &SubscriptionItemRecord {
                id: Uuid::now_v7().hyphenated().to_string(),
                subscription_id: sub_a.to_owned(),
                external_key: "sec-1".to_owned(),
                content_hash: "c".repeat(64),
                item_id: Some(secret_item_id),
                ownership: SubscriptionItemOwnership::Created,
                published_at: Some(now - Duration::hours(1)),
                first_seen_at: now - Duration::hours(1),
                last_seen_at: now - Duration::hours(1),
                status: SubscriptionItemStatus::Ingested,
            },
        )?;

        // Generated digest items
        let d_item = Item::new(digest_item_id, "Daily Digest")?.with_timestamps(now, now)?;
        let d_src = Source::from_parts(
            SourceId::new_v7(),
            digest_item_id,
            SourceKind::Text,
            &format!("subscription-digest:{digest_id}/run-1"),
            now,
            Some("subscription_digest"),
            JsonMap::new(),
        )?;
        repositories::insert_item(tx, &d_item)?;
        repositories::add_source(tx, &d_src)?;

        let other_item =
            Item::new(other_digest_item_id, "Other Digest")?.with_timestamps(now, now)?;
        let other_src = Source::from_parts(
            SourceId::new_v7(),
            other_digest_item_id,
            SourceKind::Text,
            "subscription-digest:99999999-9999-4999-8999-999999999999/run-1",
            now,
            Some("subscription_digest"),
            JsonMap::new(),
        )?;
        repositories::insert_item(tx, &other_item)?;
        repositories::add_source(tx, &other_src)?;

        // Digest CRUD
        let mut digest = SubscriptionDigestRecord {
            id: digest_id.to_owned(),
            name: "Daily Rust Brief".to_owned(),
            enabled: true,
            scope_kind: SubscriptionDigestScopeKind::Subscriptions,
            scope_subscription_ids: vec![sub_a.to_owned(), sub_b.to_owned()],
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: 9,
            schedule_minute: 30,
            schedule_weekday: 1,
            tz_offset_minutes: 480,
            max_source_items: 30,
            skip_when_empty: true,
            custom_prompt: Some("Focus on breaking changes".to_owned()),
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::CloudAllowed,
            output_category: Some("Tech".to_owned()),
            output_tags: vec!["digest".to_owned()],
            last_run_at: None,
            last_window_end_at: None,
            next_run_at: Some(now + Duration::hours(12)),
            last_digest_item_id: None,
            last_error_code: None,
            last_error_message: None,
            created_at: now,
            updated_at: now,
        };
        insert_subscription_digest(tx, &digest)?;
        digest.name = "Updated Rust Brief".to_owned();
        assert!(update_subscription_digest(tx, &digest)?);

        // Insert 5 finished runs + 1 running run, prune to 2 -> running preserved + 1 newest finished = 2 total
        let mut run_ids = Vec::new();
        for idx in 0..5 {
            let rid = Uuid::now_v7().hyphenated().to_string();
            insert_subscription_digest_run(
                tx,
                &SubscriptionDigestRunRecord {
                    id: rid.clone(),
                    digest_id: digest_id.to_owned(),
                    trigger: SubscriptionRunTrigger::Schedule,
                    status: SubscriptionDigestRunStatus::Running,
                    generation_mode: SubscriptionDigestGenerationMode::LocalExtractive,
                    window_start_at: now - Duration::days(1),
                    window_end_at: now,
                    source_item_count: 1,
                    cited_item_count: 0,
                    excluded_private_count: 0,
                    digest_item_id: None,
                    model_id: None,
                    error_code: None,
                    error_message: None,
                    started_at: now - Duration::minutes((5 - idx) * 10),
                    finished_at: None,
                    duration_ms: None,
                },
            )?;
            finish_subscription_digest_run(
                tx,
                &FinishSubscriptionDigestRun {
                    id: rid.clone(),
                    status: SubscriptionDigestRunStatus::Succeeded,
                    generation_mode: SubscriptionDigestGenerationMode::Llm,
                    source_item_count: 2,
                    cited_item_count: 1,
                    excluded_private_count: 0,
                    digest_item_id: Some(digest_item_id),
                    model_id: Some("gpt-5".to_owned()),
                    error_code: None,
                    error_message: None,
                    finished_at: now - Duration::minutes((5 - idx) * 10 - 1),
                    duration_ms: 420,
                },
            )?;
            run_ids.push(rid);
        }
        let active_run_id = Uuid::now_v7().hyphenated().to_string();
        insert_subscription_digest_run(
            tx,
            &SubscriptionDigestRunRecord {
                id: active_run_id.clone(),
                digest_id: digest_id.to_owned(),
                trigger: SubscriptionRunTrigger::Manual,
                status: SubscriptionDigestRunStatus::Running,
                generation_mode: SubscriptionDigestGenerationMode::LocalExtractive,
                window_start_at: now - Duration::hours(12),
                window_end_at: now,
                source_item_count: 0,
                cited_item_count: 0,
                excluded_private_count: 0,
                digest_item_id: None,
                model_id: None,
                error_code: None,
                error_message: None,
                started_at: now - Duration::hours(2),
                finished_at: None,
                duration_ms: None,
            },
        )?;
        prune_subscription_digest_runs(tx, digest_id, 2)?;
        assert_eq!(
            get_subscription_digest_run(tx, &active_run_id)?
                .expect("running digest run preserved")
                .status,
            SubscriptionDigestRunStatus::Running
        );
        update_subscription_digest_state(
            tx,
            &SubscriptionDigestStatePatch {
                id: digest_id.to_owned(),
                last_run_at: Some(now),
                last_window_end_at: Some(now),
                next_run_at: Some(now + Duration::hours(24)),
                last_digest_item_id: Some(digest_item_id),
                last_error_code: None,
                last_error_message: None,
                updated_at: now,
            },
        )?;
        Ok(())
    })
    .expect("digest storage operations");

    let fetched = db
        .read(|c| get_subscription_digest(c, digest_id))
        .expect("get digest")
        .expect("exists");
    assert_eq!(fetched.name, "Updated Rust Brief");
    assert_eq!(fetched.last_digest_item_id, Some(digest_item_id));
    assert_eq!(db.read(list_subscription_digests).expect("list").len(), 1);

    let candidates = db
        .read(|c| {
            list_digest_candidate_items(
                c,
                &[sub_a.to_owned(), sub_b.to_owned()],
                now - Duration::hours(24),
                now,
                30,
            )
        })
        .expect("candidates");
    assert_eq!(
        candidates.len(),
        1,
        "shared item must dedup across group and exclude secret item"
    );
    assert_eq!(candidates[0].item_id, shared_item_id);
    assert_eq!(
        candidates[0].subscription_id, sub_a,
        "prefers Created ownership"
    );
    assert_eq!(candidates[0].author.as_deref(), Some("Rust Team"));
    assert_eq!(
        candidates[0].source_url.as_deref(),
        Some("https://blog.rust-lang.org/1.90")
    );

    let gen_ids = db
        .read(|c| list_digest_generated_item_ids(c, digest_id))
        .expect("generated items");
    assert_eq!(gen_ids, vec![digest_item_id]);

    let latest = db.read(latest_digest_runs_by_digest).expect("latest map");
    assert!(latest.contains_key(digest_id));
    let runs = db
        .read(|c| list_subscription_digest_runs(c, digest_id, 10, 0))
        .expect("list digest runs");
    assert_eq!(runs.len(), 3); // top 2 + preserved active running

    assert!(db
        .write(|tx| delete_subscription_digest(tx, digest_id))
        .expect("delete digest"));
    assert!(db
        .read(|c| get_subscription_digest(c, digest_id))
        .expect("after delete")
        .is_none());
}
