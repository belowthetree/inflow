//! Atomic incremental synchronization, L1/L2 deduplication, backlog-safe
//! cursor commits, HTTP/IMAP failure/backoff state transitions, managed attachment
//! capture, and job outbox queuing.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use inflow_domain::enums::{
    ActorKind, ItemFormat, ItemType, JobType, SourceKind, StorageMode,
    SubscriptionAutoPipelineMode, SubscriptionKind, SubscriptionRunStatus, SubscriptionRunTrigger,
    SubscriptionStatus,
};
use inflow_domain::ids::{AssetId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Document, Item, JsonMap, Revision, Source};
use inflow_domain::validate::{normalize_category, normalize_mime_type, normalize_title};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_jobs::locks::ProcessLock;
use inflow_jobs::queue::JobQueue;
use inflow_parsing::classification::classify_item;
use inflow_parsing::TextChunker;
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_storage::secrets::SecretFile;
use inflow_storage::subscriptions::{
    self as sub_store, FinishSubscriptionRun, SubscriptionItemOwnership, SubscriptionItemRecord,
    SubscriptionItemStatus, SubscriptionRecord, SubscriptionRunRecord, SubscriptionSyncStatePatch,
};
use inflow_subscriptions::{
    normalize_external_key, partition_pending_entries_with_updates, url_origin_key,
    EmailImapConfig, EmailImapConnector, FeedConnector, FeedSubscriptionConfig, FetchBatchOutcome,
    FetchedEntry, ImapTransport, LocalMaildirConfig, LocalMaildirConnector, SeenEntryState,
    SubscriptionConnector, SubscriptionCredential, SubscriptionFilterRules,
    SubscriptionHttpTransport, SyncCursor, SyncFetchOptions, WebPageChangeMode, WebPageConnector,
    WebPageSubscriptionConfig,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::core::{capture_file_patch, infer_item_type};
use crate::webpage::subscription_full_fetch_key;

pub const SUBSCRIPTION_FEED_PARSER_ID: &str = "builtin.subscription_feed";
pub const SUBSCRIPTION_FEED_PARSER_VERSION: &str = "1";
pub const SUBSCRIPTION_FEED_SOURCE_APP: &str = "subscription_feed";

pub const SUBSCRIPTION_EMAIL_PARSER_ID: &str = "builtin.subscription_email";
pub const SUBSCRIPTION_EMAIL_PARSER_VERSION: &str = "1";
pub const SUBSCRIPTION_EMAIL_SOURCE_APP: &str = "subscription_email";

pub const SUBSCRIPTION_WEBPAGE_PARSER_ID: &str = "builtin.subscription_webpage";
pub const SUBSCRIPTION_WEBPAGE_PARSER_VERSION: &str = "1";
pub const SUBSCRIPTION_WEBPAGE_SOURCE_APP: &str = "subscription_webpage";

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

enum ParsedSyncConfig {
    Feed(FeedSubscriptionConfig),
    Email(EmailImapConfig),
    WebPage(WebPageSubscriptionConfig),
    LocalMaildir(LocalMaildirConfig),
}

struct PreparedAttachment {
    filename: String,
    mime_type: String,
    size_bytes: u64,
    object_key: String,
    sha256: String,
    item_type: ItemType,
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
#[allow(clippy::too_many_arguments)]
pub fn sync_subscription_once(
    db: &Arc<Db>,
    objects: &ObjectStore,
    chunker: &TextChunker,
    secrets: &SecretFile,
    transport: &Arc<dyn SubscriptionHttpTransport>,
    imap_transport: &Arc<dyn ImapTransport>,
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

    let parsed_cfg = match sub.kind {
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
            ParsedSyncConfig::Feed(FeedSubscriptionConfig::from_value(&config_val)?)
        }
        SubscriptionKind::EmailImap => {
            ParsedSyncConfig::Email(EmailImapConfig::from_value(&config_val)?)
        }
        SubscriptionKind::WebPage => {
            ParsedSyncConfig::WebPage(WebPageSubscriptionConfig::from_value(&config_val)?)
        }
        SubscriptionKind::LocalMaildir => {
            ParsedSyncConfig::LocalMaildir(LocalMaildirConfig::from_value(&config_val)?)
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
        objects,
        chunker,
        transport,
        imap_transport,
        &sub,
        &parsed_cfg,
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
    objects: &ObjectStore,
    chunker: &TextChunker,
    transport: &Arc<dyn SubscriptionHttpTransport>,
    imap_transport: &Arc<dyn ImapTransport>,
    sub: &SubscriptionRecord,
    parsed_cfg: &ParsedSyncConfig,
    config_val: &Value,
    credential: Option<&SubscriptionCredential>,
    run_id: &str,
    mono_start: Instant,
) -> Result<SyncExecutionResult> {
    let cursor = SyncCursor::from_raw_json(&sub.cursor_json);
    let is_initial = sub.last_synced_at.is_none();

    let outcome = match parsed_cfg {
        ParsedSyncConfig::Feed(_) => {
            let connector = FeedConnector::with_kind(Arc::clone(transport), sub.kind);
            connector.fetch_incremental(
                config_val,
                &cursor,
                credential,
                &SyncFetchOptions {
                    is_initial_sync: is_initial,
                    batch_limit: sub.max_items_per_sync,
                    max_batch_bytes: None,
                },
            )
        }
        ParsedSyncConfig::Email(email_cfg) => {
            let connector = EmailImapConnector::new(Arc::clone(imap_transport));
            let batch_limit = if is_initial {
                email_cfg.initial_max_items
            } else {
                sub.max_items_per_sync
            };
            connector.fetch_incremental(
                config_val,
                &cursor,
                credential,
                &SyncFetchOptions {
                    is_initial_sync: is_initial,
                    batch_limit,
                    max_batch_bytes: None,
                },
            )
        }
        ParsedSyncConfig::WebPage(_) => {
            let connector = WebPageConnector::new(Arc::clone(transport));
            connector.fetch_incremental(
                config_val,
                &cursor,
                credential,
                &SyncFetchOptions {
                    is_initial_sync: is_initial,
                    batch_limit: 1,
                    max_batch_bytes: None,
                },
            )
        }
        ParsedSyncConfig::LocalMaildir(maildir_cfg) => {
            let connector = LocalMaildirConnector::new();
            let batch_limit = if is_initial {
                maildir_cfg.initial_max_items
            } else {
                sub.max_items_per_sync
            };
            connector.fetch_incremental(
                config_val,
                &cursor,
                credential,
                &SyncFetchOptions {
                    is_initial_sync: is_initial,
                    batch_limit,
                    max_batch_bytes: None,
                },
            )
        }
    };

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
        Ok(FetchBatchOutcome::Gone) => {
            let gone_msg = if sub.kind == SubscriptionKind::WebPage {
                "monitored webpage returned HTTP 410 Gone"
            } else {
                "remote feed returned HTTP 410 Gone"
            };
            finish_terminal_failure(
                db,
                sub,
                run_id,
                mono_start,
                SubscriptionStatus::Gone,
                ErrorCode::SubscriptionSyncError.as_str(),
                gone_msg,
                None,
            )
        }
        Ok(FetchBatchOutcome::AuthFailed { status }) => {
            let msg = match sub.kind {
                SubscriptionKind::EmailImap | SubscriptionKind::LocalMaildir => {
                    "IMAP authentication rejected by mail server".to_owned()
                }
                SubscriptionKind::WebPage => {
                    format!("webpage authentication failed with HTTP {status}")
                }
                SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
                    format!("feed authentication failed with HTTP {status}")
                }
            };
            finish_terminal_failure(
                db,
                sub,
                run_id,
                mono_start,
                SubscriptionStatus::AuthRequired,
                ErrorCode::SubscriptionAuthError.as_str(),
                &msg,
                None,
            )
        }
        Ok(FetchBatchOutcome::RateLimited { retry_after_sec }) => {
            let wait_sec = retry_after_sec.unwrap_or(600).clamp(60, 86_400);
            let label = if sub.kind == SubscriptionKind::WebPage {
                "webpage"
            } else {
                "feed"
            };
            finish_retryable_failure(
                db,
                sub,
                run_id,
                mono_start,
                ErrorCode::SubscriptionSyncError.as_str(),
                &format!("{label} rate-limited sync (retry after {wait_sec}s)"),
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
            has_more,
        }) => match parsed_cfg {
            ParsedSyncConfig::Feed(feed_cfg) => process_feed_entries_batch(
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
            ParsedSyncConfig::Email(email_cfg) => process_email_entries_batch(
                db,
                objects,
                chunker,
                sub,
                email_cfg.skip_auto_submitted,
                &email_cfg.filters,
                run_id,
                mono_start,
                entries,
                &candidate_cursor,
                has_more,
            ),
            ParsedSyncConfig::WebPage(web_cfg) => process_webpage_entries_batch(
                db,
                chunker,
                sub,
                web_cfg,
                config_val,
                run_id,
                mono_start,
                entries,
                &candidate_cursor,
                permanent_redirect_url.as_deref(),
            ),
            ParsedSyncConfig::LocalMaildir(maildir_cfg) => process_email_entries_batch(
                db,
                objects,
                chunker,
                sub,
                maildir_cfg.skip_auto_submitted,
                &maildir_cfg.filters,
                run_id,
                mono_start,
                entries,
                &candidate_cursor,
                has_more,
            ),
        },
    }
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn process_feed_entries_batch(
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

    // Preload seen ledger rows before entering the atomic write transaction.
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

    db.write(|tx| {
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
        let mut batch_url_items: HashMap<String, ItemId> = HashMap::new();

        for entry in &partition.to_process {
            let ext_key = normalize_external_key(&entry.external_id);
            let passes_filters = feed_cfg.filters.matches_entry(
                &entry.title,
                &entry.body_markdown,
                entry.author.as_deref(),
            );
            if let Some(prev) = existing_ledger.get(&ext_key) {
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
                &[],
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
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn process_webpage_entries_batch(
    db: &Db,
    chunker: &TextChunker,
    sub: &SubscriptionRecord,
    web_cfg: &WebPageSubscriptionConfig,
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
    let existing_ledger = if keys.is_empty() {
        HashMap::new()
    } else {
        db.snapshot(|conn| sub_store::subscription_items_by_keys(conn, &sub.id, &keys))?
    };

    let updated_config_json = permanent_redirect_url
        .and_then(|new_url| rebuild_config_with_redirect(config_val, new_url));
    let seen_now = Utc::now();

    db.write(|tx| {
        let generation = index::active_generation(tx)?;
        if generation < 1 {
            return Err(IwError::internal(
                "no ready index generation is available for subscription ingestion",
            ));
        }

        let mut ingested_count: u32 = 0;
        let mut filtered_count: u32 = 0;
        let mut enqueued_jobs: u32 = 0;

        for entry in &entries {
            let ext_key = normalize_external_key(&entry.external_id);
            let passes_filters =
                web_cfg
                    .filters
                    .matches_entry(&entry.title, &entry.body_markdown, None);

            if !passes_filters {
                filtered_count = filtered_count.saturating_add(1);
                if let Some(prev) = existing_ledger.get(&ext_key) {
                    let mut touched = prev.clone();
                    touched.last_seen_at = seen_now;
                    sub_store::upsert_subscription_item(tx, &touched)?;
                } else {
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
                }
                continue;
            }

            if web_cfg.change_mode == WebPageChangeMode::UpdateInPlace {
                if let Some(prev) = existing_ledger.get(&ext_key) {
                    if prev.status == SubscriptionItemStatus::DeletedByUser {
                        let mut touched = prev.clone();
                        touched.last_seen_at = seen_now;
                        sub_store::upsert_subscription_item(tx, &touched)?;
                        continue;
                    }
                    if prev.ownership == SubscriptionItemOwnership::Created {
                        if let Some(owned_item_id) = prev.item_id {
                            if update_existing_entry_in_tx(
                                tx,
                                chunker,
                                generation,
                                sub,
                                prev,
                                owned_item_id,
                                entry,
                                seen_now,
                                &mut enqueued_jobs,
                            )? {
                                ingested_count = ingested_count.saturating_add(1);
                            }
                            continue;
                        }
                    }
                }
            }

            // Monitored webpages & `snapshot_per_change` items must remain independent of
            // unrelated manual captures on the same URL, so create a distinct Item here.
            let created_item_id = ingest_new_entry_in_tx(
                tx,
                chunker,
                generation,
                sub,
                entry,
                &[],
                seen_now,
                &mut enqueued_jobs,
            )?;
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
        let next_sync_at =
            Some(finished_at + ChronoDuration::seconds(i64::from(sub.poll_interval_sec)));
        let patch = SubscriptionSyncStatePatch {
            id: sub.id.clone(),
            status: SubscriptionStatus::Active,
            config_json: updated_config_json.clone(),
            cursor_json: candidate_cursor.to_json_string(),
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
            status: SubscriptionRunStatus::Succeeded,
            fetched_count,
            ingested_count,
            deduped_count: 0,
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
    })
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn process_email_entries_batch(
    db: &Db,
    objects: &ObjectStore,
    chunker: &TextChunker,
    sub: &SubscriptionRecord,
    skip_auto_submitted: bool,
    filters: &SubscriptionFilterRules,
    run_id: &str,
    mono_start: Instant,
    entries: Vec<FetchedEntry>,
    candidate_cursor: &SyncCursor,
    has_more: bool,
) -> Result<SyncExecutionResult> {
    let fetched_count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
    let keys: Vec<String> = entries
        .iter()
        .map(|entry| normalize_external_key(&entry.external_id))
        .collect();

    let existing_ledger =
        db.snapshot(|conn| sub_store::subscription_items_by_keys(conn, &sub.id, &keys))?;

    // Crash-safety invariant (object store before DB): persist any eligible attachments
    // into ObjectStore before opening the atomic write transaction.
    let mut prepared_by_key: HashMap<String, Vec<PreparedAttachment>> = HashMap::new();
    let mut seen_in_batch = HashSet::new();
    for entry in &entries {
        let ext_key = normalize_external_key(&entry.external_id);
        if existing_ledger.contains_key(&ext_key) || !seen_in_batch.insert(ext_key.clone()) {
            continue;
        }
        if !email_entry_passes_filters(skip_auto_submitted, filters, entry)
            || entry.attachments.is_empty()
        {
            continue;
        }
        let email_uri = format!("email:{ext_key}");
        let already_active = db
            .snapshot(|conn| {
                sub_store::find_active_item_by_source_uri(conn, SourceKind::Text, &email_uri)
            })?
            .is_some();
        if already_active {
            continue;
        }
        let mut prepared = Vec::with_capacity(entry.attachments.len());
        for att in &entry.attachments {
            let stored = objects.put_bytes(&att.bytes)?;
            let mime = normalize_mime_type(Some(&att.mime_type), "application/octet-stream")
                .unwrap_or_else(|_| "application/octet-stream".to_owned());
            let item_type = infer_item_type(&mime);
            prepared.push(PreparedAttachment {
                filename: att.filename.clone(),
                mime_type: mime,
                size_bytes: stored.size_bytes(),
                object_key: stored.key().to_owned(),
                sha256: stored.sha256().to_owned(),
                item_type,
            });
        }
        if !prepared.is_empty() {
            prepared_by_key.insert(ext_key, prepared);
        }
    }

    let seen_now = Utc::now();
    db.write(|tx| {
        let generation = index::active_generation(tx)?;
        if generation < 1 {
            return Err(IwError::internal(
                "no ready index generation is available for email ingestion",
            ));
        }

        let mut ingested_count: u32 = 0;
        let mut deduped_count: u32 = 0;
        let mut filtered_count: u32 = 0;
        let mut enqueued_jobs: u32 = 0;
        let mut batch_seen_keys: HashSet<String> = HashSet::new();
        let mut batch_email_items: HashMap<String, ItemId> = HashMap::new();

        for entry in &entries {
            let ext_key = normalize_external_key(&entry.external_id);
            if !batch_seen_keys.insert(ext_key.clone()) {
                deduped_count = deduped_count.saturating_add(1);
                continue;
            }
            if let Some(prev) = existing_ledger.get(&ext_key) {
                deduped_count = deduped_count.saturating_add(1);
                let mut touched = prev.clone();
                touched.last_seen_at = seen_now;
                sub_store::upsert_subscription_item(tx, &touched)?;
                continue;
            }
            if !email_entry_passes_filters(skip_auto_submitted, filters, entry) {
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

            let email_uri = format!("email:{ext_key}");
            let existing_item_id = if let Some(id) = batch_email_items.get(&email_uri) {
                Some(*id)
            } else {
                sub_store::find_active_item_by_source_uri(tx, SourceKind::Text, &email_uri)?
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

            let prepared = prepared_by_key
                .get(&ext_key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let created_item_id = ingest_new_entry_in_tx(
                tx,
                chunker,
                generation,
                sub,
                entry,
                prepared,
                seen_now,
                &mut enqueued_jobs,
            )?;
            batch_email_items.insert(email_uri, created_item_id);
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
        // `EmailImapConnector` only advances per-mailbox `lastUid` to UIDs actually included in
        // `entries`, so committing `candidate_cursor` atomically preserves forward progress cleanly.
        let next_cursor_json = candidate_cursor.to_json_string();
        let next_sync_at = if has_more {
            Some(finished_at + ChronoDuration::seconds(PARTIAL_FOLLOWUP_SEC))
        } else {
            Some(finished_at + ChronoDuration::seconds(i64::from(sub.poll_interval_sec)))
        };
        let run_status = if has_more {
            SubscriptionRunStatus::Partial
        } else {
            SubscriptionRunStatus::Succeeded
        };

        let patch = SubscriptionSyncStatePatch {
            id: sub.id.clone(),
            status: SubscriptionStatus::Active,
            config_json: None,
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
    })
}

fn email_entry_passes_filters(
    skip_auto_submitted: bool,
    filters: &SubscriptionFilterRules,
    entry: &FetchedEntry,
) -> bool {
    let email_meta = entry.metadata.get("email");
    let is_auto_submitted = email_meta
        .and_then(|v| v.get("isAutoSubmitted"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if skip_auto_submitted && is_auto_submitted {
        return false;
    }
    let has_list_unsubscribe = email_meta
        .and_then(|v| v.get("hasListUnsubscribe"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    filters.matches_entry_with_meta(
        &entry.title,
        &entry.body_markdown,
        entry.author.as_deref(),
        has_list_unsubscribe,
    )
}

#[allow(clippy::too_many_arguments)]
fn ingest_new_entry_in_tx(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    chunker: &TextChunker,
    generation: i64,
    sub: &SubscriptionRecord,
    entry: &FetchedEntry,
    prepared_attachments: &[PreparedAttachment],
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

    let is_email = matches!(
        sub.kind,
        SubscriptionKind::EmailImap | SubscriptionKind::LocalMaildir
    ) || entry.item_type == ItemType::Email;
    let primary_type = if is_email {
        ItemType::Email
    } else if entry.canonical_url.is_some() {
        ItemType::Webpage
    } else {
        ItemType::Note
    };
    let (source_kind, source_uri, source_app, parser_id, parser_version) = if is_email {
        let ext_key = normalize_external_key(&entry.external_id);
        (
            SourceKind::Text,
            format!("email:{ext_key}"),
            SUBSCRIPTION_EMAIL_SOURCE_APP,
            SUBSCRIPTION_EMAIL_PARSER_ID,
            SUBSCRIPTION_EMAIL_PARSER_VERSION,
        )
    } else if sub.kind == SubscriptionKind::WebPage {
        let uri = entry
            .canonical_url
            .clone()
            .unwrap_or_else(|| format!("subscription:{}:{item_id}", sub.id));
        let kind = if entry.canonical_url.is_some() {
            SourceKind::Url
        } else {
            SourceKind::Text
        };
        (
            kind,
            uri,
            SUBSCRIPTION_WEBPAGE_SOURCE_APP,
            SUBSCRIPTION_WEBPAGE_PARSER_ID,
            SUBSCRIPTION_WEBPAGE_PARSER_VERSION,
        )
    } else {
        let uri = entry
            .canonical_url
            .clone()
            .unwrap_or_else(|| format!("subscription:{}:{item_id}", sub.id));
        let kind = if entry.canonical_url.is_some() {
            SourceKind::Url
        } else {
            SourceKind::Text
        };
        (
            kind,
            uri,
            SUBSCRIPTION_FEED_SOURCE_APP,
            SUBSCRIPTION_FEED_PARSER_ID,
            SUBSCRIPTION_FEED_PARSER_VERSION,
        )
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

    repositories::insert_item(tx, &item)?;

    if !prepared_attachments.is_empty() {
        let saved_ids = ingest_email_child_attachments(
            tx,
            sub,
            item_id,
            prepared_attachments,
            now,
            enqueued_jobs,
        )?;
        stamp_saved_attachment_ids(&mut source_meta, &saved_ids);
    }

    let source = Source::from_parts(
        SourceId::new_v7(),
        item_id,
        source_kind,
        &source_uri,
        now,
        Some(source_app),
        source_meta,
    )?;

    let doc_text = entry.body_markdown.clone();
    let doc_hash = sha256_hex(doc_text.as_bytes());
    let document = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        1,
        &doc_text,
        parser_id,
        parser_version,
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

    repositories::add_source(tx, &source)?;
    repositories::add_document(tx, &document, item.title())?;
    index::index_document_in_transaction(tx, chunker, &document, generation)?;
    repositories::add_revision(tx, &revision)?;

    enqueue_entry_jobs_in_tx(tx, item_id, 1, sub, entry, now, enqueued_jobs)?;

    Ok(item_id)
}

fn ingest_email_child_attachments(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    sub: &SubscriptionRecord,
    parent_email_id: ItemId,
    prepared: &[PreparedAttachment],
    now: DateTime<Utc>,
    enqueued_jobs: &mut u32,
) -> Result<Vec<ItemId>> {
    let mut saved_ids = Vec::with_capacity(prepared.len());
    for att in prepared {
        let child_id = ItemId::new_v7();
        let child_title =
            normalize_title(&att.filename).unwrap_or_else(|_| "Email attachment".to_owned());
        let classification = classify_item(
            Some(&child_title),
            att.item_type,
            &att.mime_type,
            Some(&att.filename),
            None,
            Some(SourceKind::File),
        );
        let category = normalize_category(sub.default_category.as_deref())
            .ok()
            .flatten()
            .or_else(|| Some(classification.category.to_owned()));
        let tags = merge_tags(&sub.default_tags, &JsonMap::new(), &classification.tags);

        let child_item = Item::from_parts(
            child_id,
            &child_title,
            att.item_type,
            sub.security_level,
            sub.cloud_policy,
            1,
            now,
            now,
            None,
            None,
            category.as_deref(),
            &tags,
            classification.format.map(|f| f.as_str()),
        )?;

        let mut child_meta = JsonMap::new();
        child_meta.insert(
            "parentEmailItemId".to_owned(),
            Value::String(parent_email_id.to_string()),
        );
        child_meta.insert("subscriptionId".to_owned(), Value::String(sub.id.clone()));
        child_meta.insert(
            "subscriptionName".to_owned(),
            Value::String(sub.name.clone()),
        );

        let child_source = Source::from_parts(
            SourceId::new_v7(),
            child_id,
            SourceKind::File,
            &format!("email:attachment:{parent_email_id}:{}", att.filename),
            now,
            Some(SUBSCRIPTION_EMAIL_SOURCE_APP),
            child_meta,
        )?;
        let asset = Asset::from_parts(
            AssetId::new_v7(),
            child_id,
            StorageMode::Managed,
            &att.filename,
            &att.mime_type,
            att.size_bytes,
            &att.sha256,
            now,
            Some(&att.object_key),
        )?;
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            child_id,
            1,
            capture_file_patch(
                StorageMode::Managed,
                &att.sha256,
                Some(&att.object_key),
                &att.filename,
            ),
            ActorKind::System,
            now,
        )?;

        repositories::insert_item(tx, &child_item)?;
        repositories::add_source(tx, &child_source)?;
        repositories::add_asset(tx, &asset)?;
        repositories::add_revision(tx, &revision)?;
        JobQueue::enqueue_in(
            tx,
            child_id,
            JobType::ParseDocument,
            0,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        *enqueued_jobs = enqueued_jobs.saturating_add(1);
        saved_ids.push(child_id);
    }
    Ok(saved_ids)
}

fn stamp_saved_attachment_ids(source_meta: &mut JsonMap, saved_ids: &[ItemId]) {
    let Some(Value::Object(email_obj)) = source_meta.get_mut("email") else {
        return;
    };
    let Some(Value::Array(records)) = email_obj.get_mut("attachments") else {
        return;
    };
    let mut id_iter = saved_ids.iter();
    for rec in records.iter_mut() {
        let Some(obj) = rec.as_object_mut() else {
            continue;
        };
        let skipped = obj.get("skippedReason").is_some_and(|v| !v.is_null());
        if !skipped {
            if let Some(child_id) = id_iter.next() {
                obj.insert(
                    "savedItemId".to_owned(),
                    Value::String(child_id.to_string()),
                );
            }
        }
    }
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
    let (parser_id, parser_version) = if sub.kind == SubscriptionKind::WebPage {
        (
            SUBSCRIPTION_WEBPAGE_PARSER_ID,
            SUBSCRIPTION_WEBPAGE_PARSER_VERSION,
        )
    } else {
        (
            SUBSCRIPTION_FEED_PARSER_ID,
            SUBSCRIPTION_FEED_PARSER_VERSION,
        )
    };
    let document = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        next_revision,
        &doc_text,
        parser_id,
        parser_version,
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

pub(super) fn elapsed_ms(started: Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

pub(super) fn redact_error_message(raw: &str) -> String {
    inflow_domain::redact_sensitive(raw, 500)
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
