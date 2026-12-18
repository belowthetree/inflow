//! Atomic incremental synchronization, L1/L2 deduplication, backlog-safe
//! cursor commits, HTTP failure/backoff state transitions, and job outbox queuing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use inflow_domain::enums::{
    ActorKind, ItemFormat, ItemType, JobType, SourceKind, SubscriptionAutoPipelineMode,
    SubscriptionKind, SubscriptionRunStatus, SubscriptionRunTrigger, SubscriptionStatus,
};
use inflow_domain::ids::{DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Document, Item, JsonMap, Revision, Source};
use inflow_domain::validate::{normalize_category, normalize_title};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::locks::ProcessLock;
use inflow_jobs::queue::JobQueue;
use inflow_parsing::classification::classify_item;
use inflow_parsing::TextChunker;
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::repositories;
use inflow_storage::secrets::SecretFile;
use inflow_storage::subscriptions::{
    self as sub_store, FinishSubscriptionRun, SubscriptionItemOwnership, SubscriptionItemRecord,
    SubscriptionItemStatus, SubscriptionRecord, SubscriptionRunRecord, SubscriptionSyncStatePatch,
};
use inflow_subscriptions::{
    normalize_external_key, partition_pending_entries_with_updates, url_origin_key, FeedConnector,
    FeedSubscriptionConfig, FetchBatchOutcome, FetchedEntry, SeenEntryState, SubscriptionConnector,
    SubscriptionCredential, SubscriptionHttpTransport, SyncCursor,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::webpage::subscription_full_fetch_key;

pub const SUBSCRIPTION_FEED_PARSER_ID: &str = "builtin.subscription_feed";
pub const SUBSCRIPTION_FEED_PARSER_VERSION: &str = "1";
pub const SUBSCRIPTION_FEED_SOURCE_APP: &str = "subscription_feed";

const BACKOFF_SCHEDULE_SEC: &[u64] = &[300, 900, 3600, 21_600, 86_400];
const PARTIAL_FOLLOWUP_SEC: i64 = 60;
const CONSECUTIVE_FAILURES_ERROR_THRESHOLD: u32 = 5;
const SYNC_LOCK_LEASE_SEC: u32 = 120;
const MANUAL_SYNC_LOCK_WAIT_MAX: Duration = Duration::from_secs(30);
const MANUAL_SYNC_LOCK_POLL_MS: u64 = 50;

/// Outcome of one synchronization execution, used both for immediate UI responses
/// and to decide whether to wake the background worker pool.
#[derive(Debug, Clone)]
pub struct SyncExecutionResult {
    pub subscription: SubscriptionRecord,
    pub run: SubscriptionRunRecord,
    pub enqueued_jobs: u32,
}

fn acquire_subscription_sync_lock(
    db: &Arc<Db>,
    subscription_id: &str,
    trigger: SubscriptionRunTrigger,
) -> Result<ProcessLock> {
    let lock_name = format!("subscription.sync.{subscription_id}");
    let owner_id = Uuid::now_v7().hyphenated().to_string();
    let deadline = Instant::now() + MANUAL_SYNC_LOCK_WAIT_MAX;
    loop {
        match ProcessLock::acquire(
            Arc::clone(db),
            &lock_name,
            &owner_id,
            Utc::now(),
            SYNC_LOCK_LEASE_SEC,
        ) {
            Ok(guard) => return Ok(guard),
            Err(err)
                if err.code() == ErrorCode::JobStateError
                    && trigger == SubscriptionRunTrigger::Manual
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(MANUAL_SYNC_LOCK_POLL_MS));
            }
            Err(err) if err.code() == ErrorCode::JobStateError => {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "subscription sync is already in progress",
                )
                .with_detail("reason", "sync_in_progress"));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Execute one complete fetch + dedup + ingest cycle for `subscription_id`.
pub fn sync_subscription_once(
    db: &Arc<Db>,
    chunker: &TextChunker,
    secrets: &SecretFile,
    transport: &Arc<dyn SubscriptionHttpTransport>,
    subscription_id: &str,
    trigger: SubscriptionRunTrigger,
    started_at: DateTime<Utc>,
) -> Result<SyncExecutionResult> {
    let mono_start = Instant::now();
    let Some(initial_sub) =
        db.snapshot(|conn| sub_store::get_subscription(conn, subscription_id))?
    else {
        return Err(IwError::subscription_not_found(subscription_id));
    };

    // Serialize sync attempts for the same subscription across threads and CLI processes so
    // cursors, deduplication ledgers, and `subscription_runs` cannot race.
    let _sync_lock = acquire_subscription_sync_lock(db, &initial_sub.id, trigger)?;

    // Re-read the subscription after acquiring the lock so we always observe the latest
    // persisted cursor, redirected URL, and failure streak written by the prior holder.
    let Some(sub) = db.snapshot(|conn| sub_store::get_subscription(conn, &initial_sub.id))? else {
        return Err(IwError::subscription_not_found(&initial_sub.id));
    };

    let config_val: Value = serde_json::from_str(&sub.config_json)
        .map_err(|e| IwError::validation("config", format!("corrupt subscription config: {e}")))?;

    let feed_cfg = match sub.kind {
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
            FeedSubscriptionConfig::from_value(&config_val)?
        }
        SubscriptionKind::EmailImap | SubscriptionKind::WebPage => {
            return Err(IwError::unsupported_operation(format!(
                "subscription kind '{}' is scheduled for a later phase",
                sub.kind.as_str()
            )));
        }
    };

    let credential = match secrets.read_subscription_secret(&sub.id)? {
        Some(raw) if !raw.trim().is_empty() => {
            Some(SubscriptionCredential::from_secret_json(&raw)?)
        }
        _ => None,
    };

    let run_id = Uuid::now_v7().hyphenated().to_string();
    let running_row = SubscriptionRunRecord {
        id: run_id.clone(),
        subscription_id: sub.id.clone(),
        trigger,
        status: SubscriptionRunStatus::Running,
        fetched_count: 0,
        ingested_count: 0,
        deduped_count: 0,
        filtered_count: 0,
        error_code: None,
        error_message: None,
        started_at,
        finished_at: None,
        duration_ms: None,
    };
    db.write(|tx| sub_store::insert_subscription_run(tx, &running_row))?;

    let exec_result = execute_locked_sync_body(
        db,
        chunker,
        transport,
        &sub,
        &feed_cfg,
        &config_val,
        credential.as_ref(),
        &run_id,
        mono_start,
    );
    if let Err(ref err) = exec_result {
        let msg = redact_error_message(err.message());
        let code = err.code().as_str().to_owned();
        let finished_at = Utc::now();
        let duration_ms = elapsed_ms(mono_start);
        let _ = db.write(|tx| {
            if matches!(
                sub_store::get_subscription_run(tx, &run_id)?,
                Some(ref existing) if existing.status == SubscriptionRunStatus::Running
            ) {
                sub_store::finish_subscription_run(
                    tx,
                    &FinishSubscriptionRun {
                        id: run_id.clone(),
                        status: SubscriptionRunStatus::Failed,
                        fetched_count: 0,
                        ingested_count: 0,
                        deduped_count: 0,
                        filtered_count: 0,
                        error_code: Some(code.clone()),
                        error_message: Some(msg.clone()),
                        finished_at,
                        duration_ms,
                    },
                )?;
            }
            Ok(())
        });
    }
    exec_result
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn execute_locked_sync_body(
    db: &Db,
    chunker: &TextChunker,
    transport: &Arc<dyn SubscriptionHttpTransport>,
    sub: &SubscriptionRecord,
    feed_cfg: &FeedSubscriptionConfig,
    config_val: &Value,
    credential: Option<&SubscriptionCredential>,
    run_id: &str,
    mono_start: Instant,
) -> Result<SyncExecutionResult> {
    let connector = FeedConnector::with_kind(Arc::clone(transport), sub.kind);
    let cursor = SyncCursor::from_raw_json(&sub.cursor_json);
    let outcome = connector.fetch_incremental(config_val, &cursor, credential);

    match outcome {
        Ok(FetchBatchOutcome::NotModified) => {
            let finished_at = Utc::now();
            let duration_ms = elapsed_ms(mono_start);
            let next_at =
                Some(finished_at + ChronoDuration::seconds(i64::from(sub.poll_interval_sec)));
            let patch = SubscriptionSyncStatePatch {
                id: sub.id.clone(),
                status: SubscriptionStatus::Active,
                config_json: None,
                cursor_json: sub.cursor_json.clone(),
                last_synced_at: Some(finished_at),
                next_sync_at: next_at,
                consecutive_failures: 0,
                backoff_until: None,
                last_error_code: None,
                last_error_message: None,
                updated_at: finished_at,
            };
            let finish = FinishSubscriptionRun {
                id: run_id.to_owned(),
                status: SubscriptionRunStatus::Succeeded,
                fetched_count: 0,
                ingested_count: 0,
                deduped_count: 0,
                filtered_count: 0,
                error_code: None,
                error_message: None,
                finished_at,
                duration_ms,
            };
            let (updated_sub, updated_run) = commit_sync_outcome(db, &patch, &finish)?;
            Ok(SyncExecutionResult {
                subscription: updated_sub,
                run: updated_run,
                enqueued_jobs: 0,
            })
        }
        Ok(FetchBatchOutcome::Gone) => finish_terminal_failure(
            db,
            sub,
            run_id,
            mono_start,
            SubscriptionStatus::Gone,
            ErrorCode::SubscriptionSyncError.as_str(),
            "remote feed returned HTTP 410 Gone",
            None,
        ),
        Ok(FetchBatchOutcome::AuthFailed { status }) => finish_terminal_failure(
            db,
            sub,
            run_id,
            mono_start,
            SubscriptionStatus::AuthRequired,
            ErrorCode::SubscriptionAuthError.as_str(),
            &format!("feed authentication failed with HTTP {status}"),
            None,
        ),
        Ok(FetchBatchOutcome::RateLimited { retry_after_sec }) => {
            let wait_sec = retry_after_sec.unwrap_or(600).clamp(60, 86_400);
            finish_retryable_failure(
                db,
                sub,
                run_id,
                mono_start,
                ErrorCode::SubscriptionSyncError.as_str(),
                &format!("feed rate-limited sync (retry after {wait_sec}s)"),
                Some(wait_sec),
            )
        }
        Err(err) => {
            let msg = redact_error_message(err.message());
            finish_retryable_failure(db, sub, run_id, mono_start, err.code().as_str(), &msg, None)
        }
        Ok(FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            permanent_redirect_url,
        }) => process_entries_batch(
            db,
            chunker,
            sub,
            feed_cfg,
            config_val,
            run_id,
            mono_start,
            entries,
            &candidate_cursor,
            permanent_redirect_url.as_deref(),
        ),
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn process_entries_batch(
    db: &Db,
    chunker: &TextChunker,
    sub: &SubscriptionRecord,
    feed_cfg: &FeedSubscriptionConfig,
    config_val: &Value,
    run_id: &str,
    mono_start: Instant,
    entries: Vec<FetchedEntry>,
    candidate_cursor: &SyncCursor,
    permanent_redirect_url: Option<&str>,
) -> Result<SyncExecutionResult> {
    let fetched_count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    let keys: Vec<String> = entries
        .iter()
        .map(|entry| normalize_external_key(&entry.external_id))
        .collect();

    // Preload seen ledger rows and check L2 active URL hits inside one read snapshot
    // before entering the atomic write transaction.
    let existing_ledger =
        db.snapshot(|conn| sub_store::subscription_items_by_keys(conn, &sub.id, &keys))?;
    let mut seen_states: HashMap<String, SeenEntryState> =
        HashMap::with_capacity(existing_ledger.len());
    for (k, rec) in &existing_ledger {
        let state = if feed_cfg.follow_item_updates
            && rec.status == SubscriptionItemStatus::Ingested
            && rec.ownership == SubscriptionItemOwnership::Created
            && rec.item_id.is_some()
        {
            SeenEntryState::UpdateIfChanged(rec.content_hash.clone())
        } else {
            SeenEntryState::Skip
        };
        seen_states.insert(k.clone(), state);
    }

    // Touch last_seen_at for already-known entries appearing in the current feed payload
    // that are not scheduled for an update in this pass.
    let seen_now = Utc::now();
    let seen_existing_keys: Vec<String> = keys
        .iter()
        .filter(|k| existing_ledger.contains_key(*k))
        .cloned()
        .collect();

    let is_initial = sub.last_synced_at.is_none();
    let cap = if is_initial {
        feed_cfg.initial_max_items
    } else {
        sub.max_items_per_sync
    };

    let partition = partition_pending_entries_with_updates(entries, &seen_states, is_initial, cap);
    let to_process_keys: HashSet<String> = partition
        .to_process
        .iter()
        .map(|e| normalize_external_key(&e.external_id))
        .collect();

    let updated_config_json = permanent_redirect_url
        .and_then(|new_url| rebuild_config_with_redirect(config_val, new_url));

    let result = db.write(|tx| {
        let generation = index::active_generation(tx)?;
        if generation < 1 {
            return Err(IwError::internal(
                "no ready index generation is available for subscription ingestion",
            ));
        }

        for k in &seen_existing_keys {
            if to_process_keys.contains(k) {
                continue;
            }
            if let Some(prev) = existing_ledger.get(k) {
                let mut touched = prev.clone();
                touched.last_seen_at = seen_now;
                sub_store::upsert_subscription_item(tx, &touched)?;
            }
        }

        // Persist overflow from initial window as `skipped_initial` so cold-start
        // backlog is never imported later.
        for skipped in &partition.skipped_initial {
            let ext_key = normalize_external_key(&skipped.external_id);
            sub_store::upsert_subscription_item(
                tx,
                &SubscriptionItemRecord {
                    id: Uuid::now_v7().hyphenated().to_string(),
                    subscription_id: sub.id.clone(),
                    external_key: ext_key,
                    content_hash: skipped.content_hash.clone(),
                    item_id: None,
                    ownership: SubscriptionItemOwnership::LinkedExisting,
                    published_at: skipped.published_at,
                    first_seen_at: seen_now,
                    last_seen_at: seen_now,
                    status: SubscriptionItemStatus::SkippedInitial,
                },
            )?;
        }

        let mut ingested_count: u32 = 0;
        let mut deduped_count: u32 = 0;
        let mut filtered_count: u32 = 0;
        let mut enqueued_jobs: u32 = 0;
        // Track canonical URLs created inside THIS same transaction so two items inside
        // the same batch sharing one canonical URL reuse the first item rather than cloning.
        let mut batch_url_items: HashMap<String, ItemId> = HashMap::new();

        for entry in &partition.to_process {
            let ext_key = normalize_external_key(&entry.external_id);
            let passes_filters = feed_cfg.filters.matches_entry(
                &entry.title,
                &entry.body_markdown,
                entry.author.as_deref(),
            );
            if let Some(prev) = existing_ledger.get(&ext_key) {
                // `follow_item_updates`: update owned `Created` item to a new revision.
                if !passes_filters {
                    filtered_count = filtered_count.saturating_add(1);
                    let mut touched = prev.clone();
                    touched.last_seen_at = seen_now;
                    sub_store::upsert_subscription_item(tx, &touched)?;
                    continue;
                }
                if let Some(owned_item_id) = prev.item_id {
                    let updated = update_existing_entry_in_tx(
                        tx,
                        chunker,
                        generation,
                        sub,
                        prev,
                        owned_item_id,
                        entry,
                        seen_now,
                        &mut enqueued_jobs,
                    )?;
                    if updated {
                        ingested_count = ingested_count.saturating_add(1);
                    }
                }
                continue;
            }
            if !passes_filters {
                filtered_count = filtered_count.saturating_add(1);
                sub_store::upsert_subscription_item(
                    tx,
                    &SubscriptionItemRecord {
                        id: Uuid::now_v7().hyphenated().to_string(),
                        subscription_id: sub.id.clone(),
                        external_key: ext_key,
                        content_hash: entry.content_hash.clone(),
                        item_id: None,
                        ownership: SubscriptionItemOwnership::LinkedExisting,
                        published_at: entry.published_at,
                        first_seen_at: seen_now,
                        last_seen_at: seen_now,
                        status: SubscriptionItemStatus::Filtered,
                    },
                )?;
                continue;
            }

            // L2 cross-subscription / prior manual capture deduplication by canonical URL.
            let existing_item_id = if let Some(url) = entry.canonical_url.as_deref() {
                if let Some(id) = batch_url_items.get(url) {
                    Some(*id)
                } else {
                    sub_store::find_active_item_by_url_source(tx, url)?
                }
            } else {
                None
            };

            if let Some(shared_item_id) = existing_item_id {
                deduped_count = deduped_count.saturating_add(1);
                sub_store::upsert_subscription_item(
                    tx,
                    &SubscriptionItemRecord {
                        id: Uuid::now_v7().hyphenated().to_string(),
                        subscription_id: sub.id.clone(),
                        external_key: ext_key,
                        content_hash: entry.content_hash.clone(),
                        item_id: Some(shared_item_id),
                        ownership: SubscriptionItemOwnership::LinkedExisting,
                        published_at: entry.published_at,
                        first_seen_at: seen_now,
                        last_seen_at: seen_now,
                        status: SubscriptionItemStatus::Ingested,
                    },
                )?;
                continue;
            }

            let created_item_id = ingest_new_entry_in_tx(
                tx,
                chunker,
                generation,
                sub,
                entry,
                seen_now,
                &mut enqueued_jobs,
            )?;
            if let Some(ref url) = entry.canonical_url {
                batch_url_items.insert(url.clone(), created_item_id);
            }
            ingested_count = ingested_count.saturating_add(1);
            sub_store::upsert_subscription_item(
                tx,
                &SubscriptionItemRecord {
                    id: Uuid::now_v7().hyphenated().to_string(),
                    subscription_id: sub.id.clone(),
                    external_key: ext_key,
                    content_hash: entry.content_hash.clone(),
                    item_id: Some(created_item_id),
                    ownership: SubscriptionItemOwnership::Created,
                    published_at: entry.published_at,
                    first_seen_at: seen_now,
                    last_seen_at: seen_now,
                    status: SubscriptionItemStatus::Ingested,
                },
            )?;
        }

        let finished_at = Utc::now();
        let duration_ms = elapsed_ms(mono_start);
        // Critical backlog-drain guarantee: ONLY advance conditional HTTP cursors
        // (ETag / Last-Modified) once the entire pending backlog is drained (`!has_more`).
        let next_cursor_json = if partition.has_more {
            sub.cursor_json.clone()
        } else {
            candidate_cursor.to_json_string()
        };
        let next_sync_at = if partition.has_more {
            Some(finished_at + ChronoDuration::seconds(PARTIAL_FOLLOWUP_SEC))
        } else {
            Some(finished_at + ChronoDuration::seconds(i64::from(sub.poll_interval_sec)))
        };
        let run_status = if partition.has_more {
            SubscriptionRunStatus::Partial
        } else {
            SubscriptionRunStatus::Succeeded
        };

        let patch = SubscriptionSyncStatePatch {
            id: sub.id.clone(),
            status: SubscriptionStatus::Active,
            config_json: updated_config_json.clone(),
            cursor_json: next_cursor_json,
            last_synced_at: Some(finished_at),
            next_sync_at,
            consecutive_failures: 0,
            backoff_until: None,
            last_error_code: None,
            last_error_message: None,
            updated_at: finished_at,
        };
        let finish = FinishSubscriptionRun {
            id: run_id.to_owned(),
            status: run_status,
            fetched_count,
            ingested_count,
            deduped_count,
            filtered_count,
            error_code: None,
            error_message: None,
            finished_at,
            duration_ms,
        };

        sub_store::update_subscription_sync_state(tx, &patch)?;
        sub_store::finish_subscription_run(tx, &finish)?;
        sub_store::prune_subscription_runs(tx, &sub.id, limits::MAX_SUBSCRIPTION_RUN_HISTORY)?;

        let updated_sub = sub_store::get_subscription(tx, &sub.id)?
            .ok_or_else(|| IwError::subscription_not_found(&sub.id))?;
        let updated_run = sub_store::get_subscription_run(tx, run_id)?
            .ok_or_else(|| IwError::internal("finished subscription run missing"))?;

        Ok(SyncExecutionResult {
            subscription: updated_sub,
            run: updated_run,
            enqueued_jobs,
        })
    })?;

    Ok(result)
}

fn ingest_new_entry_in_tx(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    chunker: &TextChunker,
    generation: i64,
    sub: &SubscriptionRecord,
    entry: &FetchedEntry,
    now: DateTime<Utc>,
    enqueued_jobs: &mut u32,
) -> Result<ItemId> {
    let item_id = ItemId::new_v7();
    let title = normalize_title(&entry.title).unwrap_or_else(|_| {
        entry
            .canonical_url
            .clone()
            .unwrap_or_else(|| "Untitled subscription item".to_owned())
    });

    let primary_type = if entry.canonical_url.is_some() {
        ItemType::Webpage
    } else {
        ItemType::Note
    };
    let (source_kind, source_uri) = match entry.canonical_url.as_deref() {
        Some(url) => (SourceKind::Url, url.to_owned()),
        None => (
            SourceKind::Text,
            format!("subscription:{}:{item_id}", sub.id),
        ),
    };

    let classification = classify_item(
        Some(&title),
        primary_type,
        "text/markdown",
        None,
        Some(&entry.body_markdown),
        Some(source_kind),
    );

    let category = normalize_category(sub.default_category.as_deref())
        .ok()
        .flatten()
        .or_else(|| Some(classification.category.to_owned()));

    let tags = merge_tags(&sub.default_tags, &entry.metadata, &classification.tags);

    let item = Item::from_parts(
        item_id,
        &title,
        primary_type,
        sub.security_level,
        sub.cloud_policy,
        1,
        now,
        now,
        entry.summary.as_deref(),
        None,
        category.as_deref(),
        &tags,
        Some(ItemFormat::Markdown.as_str()),
    )?;

    let mut source_meta = entry.metadata.clone();
    source_meta.insert("subscriptionId".to_owned(), Value::String(sub.id.clone()));
    source_meta.insert(
        "subscriptionName".to_owned(),
        Value::String(sub.name.clone()),
    );

    let source = Source::from_parts(
        SourceId::new_v7(),
        item_id,
        source_kind,
        &source_uri,
        now,
        Some(SUBSCRIPTION_FEED_SOURCE_APP),
        source_meta,
    )?;

    let doc_text = entry.body_markdown.clone();
    let doc_hash = sha256_hex(doc_text.as_bytes());
    let document = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        1,
        &doc_text,
        SUBSCRIPTION_FEED_PARSER_ID,
        SUBSCRIPTION_FEED_PARSER_VERSION,
        &doc_hash,
        now,
        entry.canonical_url.as_deref(),
    )?;

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("subscription_ingest".to_owned()),
    );
    patch.insert("subscription_id".to_owned(), Value::String(sub.id.clone()));
    let revision = Revision::from_parts(
        RevisionId::new_v7(),
        item_id,
        1,
        patch,
        ActorKind::System,
        now,
    )?;

    repositories::insert_item(tx, &item)?;
    repositories::add_source(tx, &source)?;
    repositories::add_document(tx, &document, item.title())?;
    index::index_document_in_transaction(tx, chunker, &document, generation)?;
    repositories::add_revision(tx, &revision)?;

    enqueue_entry_jobs_in_tx(tx, item_id, 1, sub, entry, now, enqueued_jobs)?;

    Ok(item_id)
}

#[allow(clippy::too_many_arguments)]
fn update_existing_entry_in_tx(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    chunker: &TextChunker,
    generation: i64,
    sub: &SubscriptionRecord,
    prev: &SubscriptionItemRecord,
    item_id: ItemId,
    entry: &FetchedEntry,
    now: DateTime<Utc>,
    enqueued_jobs: &mut u32,
) -> Result<bool> {
    let Some(stored_item) = repositories::get_item(tx, item_id, false)? else {
        // Respect user soft-delete: never resurrect a deleted item on upstream updates.
        let mut deleted_ledger = prev.clone();
        deleted_ledger.status = SubscriptionItemStatus::DeletedByUser;
        deleted_ledger.last_seen_at = now;
        sub_store::upsert_subscription_item(tx, &deleted_ledger)?;
        return Ok(false);
    };

    let next_revision = stored_item.current_revision().saturating_add(1);
    let next_title =
        normalize_title(&entry.title).unwrap_or_else(|_| stored_item.title().to_owned());
    let next_summary = entry
        .summary
        .as_deref()
        .or_else(|| stored_item.summary())
        .map(str::to_owned);
    let classification = classify_item(
        Some(&next_title),
        stored_item.primary_type(),
        "text/markdown",
        None,
        Some(&entry.body_markdown),
        None,
    );
    let next_category = stored_item
        .category()
        .map(str::to_owned)
        .or_else(|| {
            normalize_category(sub.default_category.as_deref())
                .ok()
                .flatten()
        })
        .or_else(|| Some(classification.category.to_owned()));
    let next_tags = merge_tags(stored_item.tags(), &entry.metadata, &sub.default_tags);

    let updated_item = Item::from_parts(
        stored_item.id(),
        &next_title,
        stored_item.primary_type(),
        stored_item.security_level(),
        stored_item.cloud_policy(),
        next_revision,
        stored_item.created_at(),
        now,
        next_summary.as_deref(),
        stored_item.deleted_at(),
        next_category.as_deref(),
        &next_tags,
        Some(ItemFormat::Markdown.as_str()),
    )?;

    let doc_text = entry.body_markdown.clone();
    let doc_hash = sha256_hex(doc_text.as_bytes());
    let document = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        next_revision,
        &doc_text,
        SUBSCRIPTION_FEED_PARSER_ID,
        SUBSCRIPTION_FEED_PARSER_VERSION,
        &doc_hash,
        now,
        entry.canonical_url.as_deref(),
    )?;

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("subscription_update".to_owned()),
    );
    patch.insert("subscription_id".to_owned(), Value::String(sub.id.clone()));
    patch.insert(
        "content_hash".to_owned(),
        Value::String(entry.content_hash.clone()),
    );
    let revision = Revision::from_parts(
        RevisionId::new_v7(),
        item_id,
        next_revision,
        patch,
        ActorKind::System,
        now,
    )?;

    repositories::update_item(tx, &updated_item)?;
    repositories::add_document(tx, &document, updated_item.title())?;
    index::index_document_in_transaction(tx, chunker, &document, generation)?;
    repositories::add_revision(tx, &revision)?;
    enqueue_entry_jobs_in_tx(tx, item_id, next_revision, sub, entry, now, enqueued_jobs)?;

    sub_store::upsert_subscription_item(
        tx,
        &SubscriptionItemRecord {
            id: prev.id.clone(),
            subscription_id: prev.subscription_id.clone(),
            external_key: prev.external_key.clone(),
            content_hash: entry.content_hash.clone(),
            item_id: Some(item_id),
            ownership: prev.ownership,
            published_at: entry.published_at,
            first_seen_at: prev.first_seen_at,
            last_seen_at: now,
            status: SubscriptionItemStatus::Ingested,
        },
    )?;

    Ok(true)
}

fn enqueue_entry_jobs_in_tx(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    item_id: ItemId,
    revision: u32,
    sub: &SubscriptionRecord,
    entry: &FetchedEntry,
    now: DateTime<Utc>,
    enqueued_jobs: &mut u32,
) -> Result<()> {
    if entry.needs_full_fetch && entry.canonical_url.is_some() {
        let key = subscription_full_fetch_key(item_id, revision, sub.auto_pipeline_mode);
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::FetchWebpage,
            0,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&key),
            now,
        )?;
        *enqueued_jobs = enqueued_jobs.saturating_add(1);
    } else {
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::EmbedDocument,
            limits::DERIVED_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        *enqueued_jobs = enqueued_jobs.saturating_add(1);
        if sub.auto_pipeline_mode != SubscriptionAutoPipelineMode::LocalOnly {
            JobQueue::enqueue_in(
                tx,
                item_id,
                JobType::ProcessPipeline,
                limits::PIPELINE_JOB_PRIORITY,
                limits::DEFAULT_MAX_ATTEMPTS,
                None,
                now,
            )?;
            *enqueued_jobs = enqueued_jobs.saturating_add(1);
        }
    }
    Ok(())
}

fn merge_tags(
    default_tags: &[String],
    entry_meta: &JsonMap,
    classified_tags: &[String],
) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    let push_if_valid = |out: &mut Vec<String>, candidate: &str| {
        let trimmed = candidate.trim();
        if trimmed.is_empty() || trimmed.chars().count() > limits::MAX_TAG_LENGTH {
            return;
        }
        if out.len() >= limits::MAX_TAGS {
            return;
        }
        if !out
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(trimmed))
        {
            out.push(trimmed.to_owned());
        }
    };

    for t in default_tags {
        push_if_valid(&mut merged, t);
    }
    if let Some(arr) = entry_meta.get("tags").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str() {
                push_if_valid(&mut merged, s);
            }
        }
    }
    for t in classified_tags {
        push_if_valid(&mut merged, t);
    }
    merged
}

fn rebuild_config_with_redirect(config_val: &Value, new_url: &str) -> Option<String> {
    let old_url = config_val.get("url").and_then(Value::as_str)?;
    let old_origin = url_origin_key(old_url)?;
    let new_origin = url_origin_key(new_url)?;
    if old_origin != new_origin {
        return None;
    }
    let mut map = config_val.as_object()?.clone();
    map.insert("url".to_owned(), Value::String(new_url.to_owned()));
    serde_json::to_string(&Value::Object(map)).ok()
}

#[allow(clippy::too_many_arguments)]
fn finish_terminal_failure(
    db: &Db,
    sub: &SubscriptionRecord,
    run_id: &str,
    mono_start: Instant,
    next_status: SubscriptionStatus,
    err_code: &str,
    err_msg: &str,
    next_sync_at: Option<DateTime<Utc>>,
) -> Result<SyncExecutionResult> {
    let finished_at = Utc::now();
    let duration_ms = elapsed_ms(mono_start);
    let patch = SubscriptionSyncStatePatch {
        id: sub.id.clone(),
        status: next_status,
        config_json: None,
        cursor_json: sub.cursor_json.clone(),
        last_synced_at: sub.last_synced_at,
        next_sync_at,
        consecutive_failures: sub.consecutive_failures.saturating_add(1),
        backoff_until: None,
        last_error_code: Some(err_code.to_owned()),
        last_error_message: Some(err_msg.to_owned()),
        updated_at: finished_at,
    };
    let finish = FinishSubscriptionRun {
        id: run_id.to_owned(),
        status: SubscriptionRunStatus::Failed,
        fetched_count: 0,
        ingested_count: 0,
        deduped_count: 0,
        filtered_count: 0,
        error_code: Some(err_code.to_owned()),
        error_message: Some(err_msg.to_owned()),
        finished_at,
        duration_ms,
    };
    let (updated_sub, updated_run) = commit_sync_outcome(db, &patch, &finish)?;
    Ok(SyncExecutionResult {
        subscription: updated_sub,
        run: updated_run,
        enqueued_jobs: 0,
    })
}

#[allow(clippy::too_many_arguments)]
fn finish_retryable_failure(
    db: &Db,
    sub: &SubscriptionRecord,
    run_id: &str,
    mono_start: Instant,
    err_code: &str,
    err_msg: &str,
    explicit_wait_sec: Option<u64>,
) -> Result<SyncExecutionResult> {
    let finished_at = Utc::now();
    let duration_ms = elapsed_ms(mono_start);
    let next_failures = sub.consecutive_failures.saturating_add(1);
    let idx = usize::try_from(next_failures.saturating_sub(1))
        .unwrap_or(BACKOFF_SCHEDULE_SEC.len() - 1)
        .min(BACKOFF_SCHEDULE_SEC.len() - 1);
    let wait_sec = explicit_wait_sec
        .unwrap_or(BACKOFF_SCHEDULE_SEC[idx])
        .max(60);
    let backoff_until =
        finished_at + ChronoDuration::seconds(i64::try_from(wait_sec).unwrap_or(300));
    let next_status = if next_failures >= CONSECUTIVE_FAILURES_ERROR_THRESHOLD {
        SubscriptionStatus::Error
    } else {
        SubscriptionStatus::Active
    };

    let patch = SubscriptionSyncStatePatch {
        id: sub.id.clone(),
        status: next_status,
        config_json: None,
        cursor_json: sub.cursor_json.clone(),
        last_synced_at: sub.last_synced_at,
        next_sync_at: Some(backoff_until),
        consecutive_failures: next_failures,
        backoff_until: Some(backoff_until),
        last_error_code: Some(err_code.to_owned()),
        last_error_message: Some(err_msg.to_owned()),
        updated_at: finished_at,
    };
    let finish = FinishSubscriptionRun {
        id: run_id.to_owned(),
        status: SubscriptionRunStatus::Failed,
        fetched_count: 0,
        ingested_count: 0,
        deduped_count: 0,
        filtered_count: 0,
        error_code: Some(err_code.to_owned()),
        error_message: Some(err_msg.to_owned()),
        finished_at,
        duration_ms,
    };
    let (updated_sub, updated_run) = commit_sync_outcome(db, &patch, &finish)?;
    Ok(SyncExecutionResult {
        subscription: updated_sub,
        run: updated_run,
        enqueued_jobs: 0,
    })
}

fn commit_sync_outcome(
    db: &Db,
    patch: &SubscriptionSyncStatePatch,
    finish: &FinishSubscriptionRun,
) -> Result<(SubscriptionRecord, SubscriptionRunRecord)> {
    db.write(|tx| {
        sub_store::update_subscription_sync_state(tx, patch)?;
        sub_store::finish_subscription_run(tx, finish)?;
        sub_store::prune_subscription_runs(tx, &patch.id, limits::MAX_SUBSCRIPTION_RUN_HISTORY)?;
        let updated_sub = sub_store::get_subscription(tx, &patch.id)?
            .ok_or_else(|| IwError::subscription_not_found(&patch.id))?;
        let updated_run = sub_store::get_subscription_run(tx, &finish.id)?
            .ok_or_else(|| IwError::internal("finished subscription run missing"))?;
        Ok((updated_sub, updated_run))
    })
}

fn elapsed_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

fn redact_error_message(raw: &str) -> String {
    raw.chars().take(500).collect()
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in &digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
