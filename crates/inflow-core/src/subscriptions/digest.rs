//! Atomic AI/extractive periodic subscription digest execution, strict
//! privacy & cloud-policy gating, and provenance persistence.

use std::collections::HashSet;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemFormat, ItemType, JobType, SecurityLevel, SourceKind,
    SubscriptionDigestGenerationMode, SubscriptionDigestRunStatus, SubscriptionDigestScopeKind,
    SubscriptionRunTrigger,
};
use inflow_domain::ids::{DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Document, Item, JsonMap, Revision, Source};
use inflow_domain::validate::{normalize_category, normalize_title};
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::locks::{LockToken, ProcessLock};
use inflow_jobs::queue::JobQueue;
use inflow_parsing::classification::CATEGORY_NOTE;
use inflow_parsing::TextChunker;
use inflow_rag::ChatProvider;
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::repositories;
use inflow_storage::secrets::SecretFile;
use inflow_storage::subscriptions::{
    self as sub_store, DigestCandidateItemRow, FinishSubscriptionDigestRun,
    SubscriptionDigestRecord, SubscriptionDigestRunRecord, SubscriptionDigestStatePatch,
};
use inflow_subscriptions::{
    build_digest_messages, build_local_extractive_digest, compute_digest_window,
    compute_next_digest_run_at, content_hash_sha256, finalize_digest_markdown,
    format_digest_item_title, DigestSourceCandidate,
};
use serde_json::Value;
use uuid::Uuid;

use crate::core::ensure_private_stays_local;
use crate::dto::{SubscriptionDigestCitationDto, SubscriptionDigestMetaDto};

use super::ingest::{elapsed_ms, redact_error_message};

pub const SUBSCRIPTION_DIGEST_PARSER_ID: &str = "builtin.subscription_digest";
pub const SUBSCRIPTION_DIGEST_PARSER_VERSION: &str = "1";
pub const SUBSCRIPTION_DIGEST_SOURCE_APP: &str = "subscription_digest";
pub const SUBSCRIPTION_DIGEST_URI_PREFIX: &str = "subscription-digest:";

const DIGEST_LOCK_LEASE_SEC: u32 = 180;
const DIGEST_LOCK_RENEW_INTERVAL: Duration = Duration::from_secs(45);
const MANUAL_DIGEST_LOCK_WAIT_MAX: Duration = Duration::from_secs(30);
const MANUAL_DIGEST_LOCK_POLL_MS: u64 = 50;

#[derive(Debug, Clone, Copy)]
pub(crate) struct DigestLockTiming {
    pub lease_sec: u32,
    pub renew_interval: Duration,
}

impl DigestLockTiming {
    pub const DEFAULT: Self = Self {
        lease_sec: DIGEST_LOCK_LEASE_SEC,
        renew_interval: DIGEST_LOCK_RENEW_INTERVAL,
    };
}

/// Test override hook for injecting a mock LLM provider `(provider, is_remote, model_id)`.
pub(crate) type DigestChatOverrideSlot = Arc<Mutex<Option<(Arc<dyn ChatProvider>, bool, String)>>>;

/// Outcome returned by [`run_subscription_digest_once`].
#[derive(Debug, Clone)]
pub struct DigestExecutionResult {
    pub digest: SubscriptionDigestRecord,
    pub run: SubscriptionDigestRunRecord,
    pub digest_item_id: Option<ItemId>,
    pub enqueued_jobs: u32,
}

/// Progress snapshot recorded so failed runs still report accurate generation mode,
/// candidate counts, private exclusions, and model identifier.
struct DigestRunProgress {
    generation_mode: SubscriptionDigestGenerationMode,
    source_item_count: u32,
    excluded_private_count: u32,
    model_id: Option<String>,
}

impl Default for DigestRunProgress {
    fn default() -> Self {
        Self {
            generation_mode: SubscriptionDigestGenerationMode::LocalExtractive,
            source_item_count: 0,
            excluded_private_count: 0,
            model_id: None,
        }
    }
}

/// RAII digest lock lease paired with a periodic background renewal heartbeat.
///
/// The heartbeat stops and joins *before* `lock` is dropped so the process lock is
/// released cleanly and `token()` can verify ownership inside SQLite write transactions
/// without locking the renewal mutex.
struct DigestLockLease {
    token: LockToken,
    lock: Arc<Mutex<ProcessLock>>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<thread::JoinHandle<()>>,
}

impl DigestLockLease {
    fn start(lock: ProcessLock, timing: DigestLockTiming) -> Self {
        let token = lock.token();
        let lock = Arc::new(Mutex::new(lock));
        let lock_bg = Arc::clone(&lock);
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::Builder::new()
            .name("inflow-digest-lock-heartbeat".to_owned())
            .spawn(move || {
                let (stop_lock, stop_cvar) = &*stop_bg;
                let mut guard = stop_lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                while !*guard {
                    let (next_guard, _) = stop_cvar
                        .wait_timeout(guard, timing.renew_interval)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard = next_guard;
                    if *guard {
                        break;
                    }
                    drop(guard);

                    let renew_res = {
                        let mut lock_guard = lock_bg
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        lock_guard.renew(Utc::now(), timing.lease_sec)
                    };
                    match renew_res {
                        Ok(()) => {}
                        Err(err) if err.code() == ErrorCode::JobStateError => break,
                        Err(_) => {
                            // Transient DB busy/storage failure: retry on next tick.
                        }
                    }

                    guard = stop_lock
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
            })
            .ok();

        Self {
            token,
            lock,
            stop,
            handle,
        }
    }

    fn token(&self) -> &LockToken {
        &self.token
    }
}

impl Drop for DigestLockLease {
    fn drop(&mut self) {
        let (stop_lock, stop_cvar) = &*self.stop;
        {
            let mut guard = stop_lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *guard = true;
            stop_cvar.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        // Explicitly touch Arc<Mutex<ProcessLock>> lifetime note: dropped here after join.
        let _ = &self.lock;
    }
}

fn acquire_subscription_digest_lock(
    db: &Arc<Db>,
    digest_id: &str,
    trigger: SubscriptionRunTrigger,
    lease_sec: u32,
) -> Result<ProcessLock> {
    let lock_name = format!("subscription.digest.{digest_id}");
    let owner_id = Uuid::now_v7().hyphenated().to_string();
    let deadline = Instant::now() + MANUAL_DIGEST_LOCK_WAIT_MAX;
    loop {
        match ProcessLock::acquire(Arc::clone(db), &lock_name, &owner_id, Utc::now(), lease_sec) {
            Ok(guard) => return Ok(guard),
            Err(err)
                if err.code() == ErrorCode::JobStateError
                    && trigger == SubscriptionRunTrigger::Manual
                    && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(MANUAL_DIGEST_LOCK_POLL_MS));
            }
            Err(err) if err.code() == ErrorCode::JobStateError => {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "subscription digest run is already in progress",
                )
                .with_detail("reason", "digest_in_progress"));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Resolve subscription IDs covered by `digest`'s scope rule.
pub(crate) fn resolve_scope_subscription_ids(
    conn: &inflow_storage::db::Connection,
    digest: &SubscriptionDigestRecord,
) -> Result<Vec<String>> {
    let all_subs = sub_store::list_subscriptions(conn)?;
    match digest.scope_kind {
        SubscriptionDigestScopeKind::All => Ok(all_subs.into_iter().map(|s| s.id).collect()),
        SubscriptionDigestScopeKind::Subscriptions => {
            let existing: HashSet<String> = all_subs.into_iter().map(|s| s.id).collect();
            let mut ids = Vec::new();
            for sub_id in &digest.scope_subscription_ids {
                if existing.contains(sub_id) && !ids.contains(sub_id) {
                    ids.push(sub_id.clone());
                }
            }
            Ok(ids)
        }
        SubscriptionDigestScopeKind::Category => {
            let target = digest
                .scope_value
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_lowercase();
            if target.is_empty() {
                return Ok(Vec::new());
            }
            Ok(all_subs
                .into_iter()
                .filter(|s| {
                    s.default_category
                        .as_deref()
                        .map(|c| c.trim().to_lowercase() == target)
                        .unwrap_or(false)
                })
                .map(|s| s.id)
                .collect())
        }
        SubscriptionDigestScopeKind::Tag => {
            let target = digest
                .scope_value
                .as_deref()
                .map(str::trim)
                .unwrap_or_default()
                .to_lowercase();
            if target.is_empty() {
                return Ok(Vec::new());
            }
            Ok(all_subs
                .into_iter()
                .filter(|s| {
                    s.default_tags
                        .iter()
                        .any(|t| t.trim().to_lowercase() == target)
                })
                .map(|s| s.id)
                .collect())
        }
    }
}

/// Execute one complete AI or local extractive subscription digest cycle.
#[allow(clippy::too_many_arguments)]
pub fn run_subscription_digest_once(
    db: &Arc<Db>,
    chunker: &TextChunker,
    secrets: &SecretFile,
    runtime_locale: &AtomicU8,
    digest_chat_override: &DigestChatOverrideSlot,
    digest_id: &str,
    trigger: SubscriptionRunTrigger,
    lookback_hours_override: Option<u32>,
    started_at: DateTime<Utc>,
) -> Result<DigestExecutionResult> {
    run_subscription_digest_once_with_timing(
        db,
        chunker,
        secrets,
        runtime_locale,
        digest_chat_override,
        digest_id,
        trigger,
        lookback_hours_override,
        started_at,
        DigestLockTiming::DEFAULT,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_subscription_digest_once_with_timing(
    db: &Arc<Db>,
    chunker: &TextChunker,
    secrets: &SecretFile,
    runtime_locale: &AtomicU8,
    digest_chat_override: &DigestChatOverrideSlot,
    digest_id: &str,
    trigger: SubscriptionRunTrigger,
    lookback_hours_override: Option<u32>,
    started_at: DateTime<Utc>,
    timing: DigestLockTiming,
) -> Result<DigestExecutionResult> {
    let mono_start = Instant::now();
    let Some(initial_digest) =
        db.snapshot(|conn| sub_store::get_subscription_digest(conn, digest_id))?
    else {
        return Err(IwError::subscription_not_found(digest_id));
    };

    let raw_lock =
        acquire_subscription_digest_lock(db, &initial_digest.id, trigger, timing.lease_sec)?;
    let digest_lease = DigestLockLease::start(raw_lock, timing);

    let Some(digest) =
        db.snapshot(|conn| sub_store::get_subscription_digest(conn, &initial_digest.id))?
    else {
        return Err(IwError::subscription_not_found(&initial_digest.id));
    };

    let (window_start, window_end) = compute_digest_window(
        digest.cadence,
        digest.last_window_end_at,
        lookback_hours_override,
        started_at,
    );

    let run_id = Uuid::now_v7().hyphenated().to_string();
    let running_row = SubscriptionDigestRunRecord {
        id: run_id.clone(),
        digest_id: digest.id.clone(),
        trigger,
        status: SubscriptionDigestRunStatus::Running,
        generation_mode: SubscriptionDigestGenerationMode::LocalExtractive,
        window_start_at: window_start,
        window_end_at: window_end,
        source_item_count: 0,
        cited_item_count: 0,
        excluded_private_count: 0,
        digest_item_id: None,
        model_id: None,
        error_code: None,
        error_message: None,
        started_at,
        finished_at: None,
        duration_ms: None,
    };
    db.write(|tx| sub_store::insert_subscription_digest_run(tx, &running_row))?;

    let mut progress = DigestRunProgress::default();
    let exec_result = execute_locked_digest_body(
        db,
        chunker,
        secrets,
        runtime_locale,
        digest_chat_override,
        digest_lease.token(),
        &digest,
        trigger,
        &run_id,
        window_start,
        window_end,
        mono_start,
        &mut progress,
    );

    if let Err(ref err) = exec_result {
        let msg = redact_error_message(err.message());
        let code = err.code().as_str().to_owned();
        let finished_at = Utc::now();
        let duration_ms = elapsed_ms(mono_start);
        let next_run = next_run_after_attempt(&digest, trigger, finished_at);
        let lock_token = digest_lease.token();
        let _ = db.write(|tx| {
            if matches!(
                sub_store::get_subscription_digest_run(tx, &run_id)?,
                Some(ref existing) if existing.status == SubscriptionDigestRunStatus::Running
            ) {
                let still_owns_lock = lock_token.verify_in_tx(tx, finished_at)?;
                sub_store::finish_subscription_digest_run(
                    tx,
                    &FinishSubscriptionDigestRun {
                        id: run_id.clone(),
                        status: SubscriptionDigestRunStatus::Failed,
                        generation_mode: progress.generation_mode,
                        source_item_count: progress.source_item_count,
                        cited_item_count: 0,
                        excluded_private_count: progress.excluded_private_count,
                        digest_item_id: None,
                        model_id: progress.model_id.clone(),
                        error_code: Some(code.clone()),
                        error_message: Some(msg.clone()),
                        finished_at,
                        duration_ms,
                    },
                )?;
                if still_owns_lock {
                    sub_store::update_subscription_digest_state(
                        tx,
                        &SubscriptionDigestStatePatch {
                            id: digest.id.clone(),
                            last_run_at: Some(finished_at),
                            last_window_end_at: digest.last_window_end_at,
                            next_run_at: next_run,
                            last_digest_item_id: digest.last_digest_item_id,
                            last_error_code: Some(code.clone()),
                            last_error_message: Some(msg.clone()),
                            updated_at: finished_at,
                        },
                    )?;
                    sub_store::prune_subscription_digest_runs(
                        tx,
                        &digest.id,
                        limits::MAX_DIGEST_RUNS_PER_DIGEST as usize,
                    )?;
                }
            }
            Ok(())
        });
    }

    exec_result
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
fn execute_locked_digest_body(
    db: &Db,
    chunker: &TextChunker,
    secrets: &SecretFile,
    runtime_locale: &AtomicU8,
    digest_chat_override: &DigestChatOverrideSlot,
    lock_token: &LockToken,
    digest: &SubscriptionDigestRecord,
    trigger: SubscriptionRunTrigger,
    run_id: &str,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    mono_start: Instant,
    progress: &mut DigestRunProgress,
) -> Result<DigestExecutionResult> {
    let candidates_all = db.snapshot(|conn| {
        let sub_ids = resolve_scope_subscription_ids(conn, digest)?;
        sub_store::list_digest_candidate_items(
            conn,
            &sub_ids,
            window_start,
            window_end,
            digest.max_source_items,
        )
    })?;

    if candidates_all.is_empty() && digest.skip_when_empty {
        let finished_at = Utc::now();
        let duration_ms = elapsed_ms(mono_start);
        let next_run = next_run_after_attempt(digest, trigger, finished_at);
        let patch = SubscriptionDigestStatePatch {
            id: digest.id.clone(),
            last_run_at: Some(finished_at),
            last_window_end_at: digest.last_window_end_at,
            next_run_at: next_run,
            last_digest_item_id: digest.last_digest_item_id,
            last_error_code: None,
            last_error_message: None,
            updated_at: finished_at,
        };
        let finish = FinishSubscriptionDigestRun {
            id: run_id.to_owned(),
            status: SubscriptionDigestRunStatus::SkippedEmpty,
            generation_mode: SubscriptionDigestGenerationMode::LocalExtractive,
            source_item_count: 0,
            cited_item_count: 0,
            excluded_private_count: 0,
            digest_item_id: None,
            model_id: None,
            error_code: None,
            error_message: None,
            finished_at,
            duration_ms,
        };
        let (updated_digest, updated_run) = commit_digest_outcome(db, lock_token, &patch, &finish)?;
        return Ok(DigestExecutionResult {
            digest: updated_digest,
            run: updated_run,
            digest_item_id: None,
            enqueued_jobs: 0,
        });
    }

    let ai_output_language = crate::locale::load_ai_output_language(db)?;
    let ui_locale = Locale::from_u8(runtime_locale.load(Ordering::Relaxed));

    let (provider_opt, is_remote, resolved_model_id) = if candidates_all.is_empty() {
        (None, false, None)
    } else {
        resolve_digest_chat_provider(db, secrets, digest_chat_override)?
    };

    struct DigestProviderSelection {
        mode: SubscriptionDigestGenerationMode,
        provider: Option<Arc<dyn ChatProvider>>,
        model_id: Option<String>,
        rows: Vec<DigestCandidateItemRow>,
        excluded_private_count: u32,
    }

    // Privacy & cloud gating matrix:
    // - No provider OR empty candidates -> local extractive.
    // - Remote provider + digest policy != CloudAllowed (or Private) -> local extractive (never leaves machine).
    // - Remote provider + digest policy == CloudAllowed -> filter out local_only/private items; if none remain, local extractive.
    // - Local provider (Ollama / local override) -> may inspect all candidate items locally.
    let DigestProviderSelection {
        mode: generation_mode,
        provider: active_provider,
        model_id,
        rows: included_rows,
        excluded_private_count,
    } = match provider_opt {
        None => DigestProviderSelection {
            mode: SubscriptionDigestGenerationMode::LocalExtractive,
            provider: None,
            model_id: None,
            rows: candidates_all,
            excluded_private_count: 0,
        },
        Some(_provider) if is_remote && digest.cloud_policy != CloudPolicy::CloudAllowed => {
            DigestProviderSelection {
                mode: SubscriptionDigestGenerationMode::LocalExtractive,
                provider: None,
                model_id: None,
                rows: candidates_all,
                excluded_private_count: 0,
            }
        }
        Some(provider) if is_remote => {
            let cloud_eligible: Vec<DigestCandidateItemRow> = candidates_all
                .iter()
                .filter(|row| {
                    row.cloud_policy == CloudPolicy::CloudAllowed
                        && row.security_level != SecurityLevel::Private
                })
                .cloned()
                .collect();
            let excluded = u32::try_from(candidates_all.len().saturating_sub(cloud_eligible.len()))
                .unwrap_or(u32::MAX);
            if cloud_eligible.is_empty() {
                DigestProviderSelection {
                    mode: SubscriptionDigestGenerationMode::LocalExtractive,
                    provider: None,
                    model_id: None,
                    rows: candidates_all,
                    excluded_private_count: 0,
                }
            } else {
                DigestProviderSelection {
                    mode: SubscriptionDigestGenerationMode::Llm,
                    provider: Some(provider),
                    model_id: resolved_model_id,
                    rows: cloud_eligible,
                    excluded_private_count: excluded,
                }
            }
        }
        Some(provider) => DigestProviderSelection {
            mode: SubscriptionDigestGenerationMode::Llm,
            provider: Some(provider),
            model_id: resolved_model_id,
            rows: candidates_all,
            excluded_private_count: 0,
        },
    };

    progress.generation_mode = generation_mode;
    progress.source_item_count = u32::try_from(included_rows.len()).unwrap_or(u32::MAX);
    progress.excluded_private_count = excluded_private_count;
    progress.model_id = model_id.clone();

    // Inherit strictest security_level / cloud_policy across digest config and actually included items.
    let mut item_security = digest.security_level;
    let mut item_cloud = digest.cloud_policy;
    for row in &included_rows {
        if row.security_level == SecurityLevel::Private {
            item_security = SecurityLevel::Private;
            item_cloud = CloudPolicy::LocalOnly;
        } else if row.cloud_policy == CloudPolicy::LocalOnly {
            item_cloud = CloudPolicy::LocalOnly;
        }
    }
    ensure_private_stays_local(item_security, item_cloud)?;

    let source_candidates: Vec<DigestSourceCandidate> = included_rows
        .iter()
        .enumerate()
        .map(|(idx, row)| DigestSourceCandidate {
            index: u32::try_from(idx + 1).unwrap_or(u32::MAX),
            item_id: row.item_id.to_string(),
            title: row.title.clone(),
            subscription_id: row.subscription_id.clone(),
            subscription_name: row.subscription_name.clone(),
            subscription_kind: row.subscription_kind,
            author: row.author.clone(),
            source_url: row.source_url.clone(),
            published_at: row.published_at,
            summary: row.summary.clone(),
            excerpt: row.canonical_text.clone(),
        })
        .collect();

    let (generation_mode, model_id, finalized) = match active_provider {
        Some(provider) => {
            let messages = build_digest_messages(
                &digest.name,
                digest.cadence,
                window_start,
                window_end,
                digest.custom_prompt.as_deref(),
                &source_candidates,
                ai_output_language,
                ui_locale,
            );
            let reply = provider.chat(&messages, None)?;
            let raw_text = reply.text.as_deref().unwrap_or_default().trim();
            if raw_text.is_empty() {
                progress.generation_mode = SubscriptionDigestGenerationMode::LocalExtractive;
                progress.model_id = None;
                (
                    SubscriptionDigestGenerationMode::LocalExtractive,
                    None,
                    build_local_extractive_digest(
                        &digest.name,
                        digest.cadence,
                        window_start,
                        window_end,
                        digest.tz_offset_minutes,
                        digest.custom_prompt.as_deref(),
                        &source_candidates,
                        ai_output_language,
                        ui_locale,
                    ),
                )
            } else {
                (
                    generation_mode,
                    model_id,
                    finalize_digest_markdown(
                        raw_text,
                        &source_candidates,
                        ai_output_language,
                        ui_locale,
                    ),
                )
            }
        }
        None => (
            generation_mode,
            model_id,
            build_local_extractive_digest(
                &digest.name,
                digest.cadence,
                window_start,
                window_end,
                digest.tz_offset_minutes,
                digest.custom_prompt.as_deref(),
                &source_candidates,
                ai_output_language,
                ui_locale,
            ),
        ),
    };

    let source_item_count = u32::try_from(source_candidates.len()).unwrap_or(u32::MAX);
    let cited_item_count = finalized.cited_count;

    let raw_title = format_digest_item_title(
        &digest.name,
        digest.cadence,
        window_start,
        window_end,
        digest.tz_offset_minutes,
        ai_output_language,
        ui_locale,
    );
    let item_title = normalize_title(&raw_title).unwrap_or_else(|_| digest.name.clone());

    let category = normalize_category(digest.output_category.as_deref())
        .ok()
        .flatten()
        .or_else(|| Some(CATEGORY_NOTE.to_owned()));

    let digest_meta_dto = SubscriptionDigestMetaDto {
        digest_id: digest.id.clone(),
        digest_name: digest.name.clone(),
        run_id: run_id.to_owned(),
        cadence: digest.cadence,
        generation_mode,
        window_start_at: window_start.to_rfc3339(),
        window_end_at: window_end.to_rfc3339(),
        source_item_count,
        cited_item_count,
        excluded_private_count,
        model_id: model_id.clone(),
        citations: finalized
            .citations
            .into_iter()
            .map(SubscriptionDigestCitationDto::from)
            .collect(),
    };

    let finished_at = Utc::now();
    let duration_ms = elapsed_ms(mono_start);
    let next_run = next_run_after_attempt(digest, trigger, finished_at);

    let item_id = ItemId::new_v7();
    let doc_text = finalized.markdown;
    let doc_hash = content_hash_sha256(&doc_text);
    let summary_opt = finalized.summary;

    let (updated_digest, updated_run, enqueued_jobs) = db.write(|tx| {
        if !lock_token.verify_in_tx(tx, finished_at)? {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "subscription digest lock ownership lost before commit",
            )
            .with_detail("reason", "digest_lock_lost"));
        }
        let generation = index::active_generation(tx)?;
        if generation < 1 {
            return Err(IwError::internal(
                "no ready index generation is available for digest creation",
            ));
        }

        let item = Item::from_parts(
            item_id,
            &item_title,
            ItemType::Note,
            item_security,
            item_cloud,
            1,
            finished_at,
            finished_at,
            summary_opt.as_deref(),
            None,
            category.as_deref(),
            &digest.output_tags,
            Some(ItemFormat::Markdown.as_str()),
        )?;

        let mut source_meta = JsonMap::new();
        source_meta.insert(
            "subscriptionName".to_owned(),
            Value::String(digest.name.clone()),
        );
        source_meta.insert(
            "digest".to_owned(),
            serde_json::to_value(&digest_meta_dto).map_err(|e| {
                IwError::internal(format!("failed to encode digest source metadata: {e}"))
            })?,
        );

        let source_uri = format!("{SUBSCRIPTION_DIGEST_URI_PREFIX}{}/{run_id}", digest.id);
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Text,
            &source_uri,
            finished_at,
            Some(SUBSCRIPTION_DIGEST_SOURCE_APP),
            source_meta,
        )?;

        let document = Document::from_parts(
            DocumentId::new_v7(),
            item_id,
            1,
            &doc_text,
            SUBSCRIPTION_DIGEST_PARSER_ID,
            SUBSCRIPTION_DIGEST_PARSER_VERSION,
            &doc_hash,
            finished_at,
            None,
        )?;

        let mut rev_patch = JsonMap::new();
        rev_patch.insert(
            "operation".to_owned(),
            Value::String("subscription_digest_generate".to_owned()),
        );
        rev_patch.insert("digest_id".to_owned(), Value::String(digest.id.clone()));
        rev_patch.insert("run_id".to_owned(), Value::String(run_id.to_owned()));
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            1,
            rev_patch,
            ActorKind::System,
            finished_at,
        )?;

        repositories::insert_item(tx, &item)?;
        repositories::add_source(tx, &source)?;
        repositories::add_document(tx, &document, item.title())?;
        index::index_document_in_transaction(tx, chunker, &document, generation)?;
        repositories::add_revision(tx, &revision)?;

        // Enqueue embedding only — deliberately skip ProcessPipeline to avoid recursive AI summarization.
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::EmbedDocument,
            limits::DERIVED_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            finished_at,
        )?;

        let patch = SubscriptionDigestStatePatch {
            id: digest.id.clone(),
            last_run_at: Some(finished_at),
            last_window_end_at: Some(window_end),
            next_run_at: next_run,
            last_digest_item_id: Some(item_id),
            last_error_code: None,
            last_error_message: None,
            updated_at: finished_at,
        };
        let finish = FinishSubscriptionDigestRun {
            id: run_id.to_owned(),
            status: SubscriptionDigestRunStatus::Succeeded,
            generation_mode,
            source_item_count,
            cited_item_count,
            excluded_private_count,
            digest_item_id: Some(item_id),
            model_id: model_id.clone(),
            error_code: None,
            error_message: None,
            finished_at,
            duration_ms,
        };

        sub_store::update_subscription_digest_state(tx, &patch)?;
        sub_store::finish_subscription_digest_run(tx, &finish)?;
        sub_store::prune_subscription_digest_runs(
            tx,
            &digest.id,
            limits::MAX_DIGEST_RUNS_PER_DIGEST as usize,
        )?;

        let updated_digest = sub_store::get_subscription_digest(tx, &digest.id)?
            .ok_or_else(|| IwError::subscription_not_found(&digest.id))?;
        let updated_run = sub_store::get_subscription_digest_run(tx, run_id)?
            .ok_or_else(|| IwError::internal("finished subscription digest run missing"))?;
        Ok((updated_digest, updated_run, 1u32))
    })?;

    Ok(DigestExecutionResult {
        digest: updated_digest,
        run: updated_run,
        digest_item_id: Some(item_id),
        enqueued_jobs,
    })
}

fn next_run_after_attempt(
    digest: &SubscriptionDigestRecord,
    trigger: SubscriptionRunTrigger,
    finished_at: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !digest.enabled {
        return None;
    }
    let keep_existing = trigger == SubscriptionRunTrigger::Manual
        && digest.next_run_at.is_some_and(|next| next > finished_at);
    if keep_existing {
        return digest.next_run_at;
    }
    Some(compute_next_digest_run_at(
        digest.cadence,
        digest.schedule_hour,
        digest.schedule_minute,
        digest.schedule_weekday,
        digest.tz_offset_minutes,
        finished_at,
    ))
}

fn resolve_digest_chat_provider(
    db: &Db,
    secrets: &SecretFile,
    digest_chat_override: &DigestChatOverrideSlot,
) -> Result<crate::rag::ResolvedChatProvider> {
    if let Some((provider, is_remote, model_id)) = digest_chat_override
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_ref()
    {
        return Ok((
            Some(Arc::clone(provider)),
            *is_remote,
            Some(model_id.clone()),
        ));
    }

    let settings = crate::rag::load_rag_state(db)?;
    let choice = crate::pipeline_model::load_pipeline_model_choice(db)?;
    let choice_ref = choice.as_ref().map(|(p, m)| (p.as_str(), m.as_str()));
    crate::rag::pipeline_chat_provider_with_model(secrets, &settings, choice_ref)
}

fn commit_digest_outcome(
    db: &Db,
    lock_token: &LockToken,
    patch: &SubscriptionDigestStatePatch,
    finish: &FinishSubscriptionDigestRun,
) -> Result<(SubscriptionDigestRecord, SubscriptionDigestRunRecord)> {
    db.write(|tx| {
        if !lock_token.verify_in_tx(tx, finish.finished_at)? {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "subscription digest lock ownership lost before commit",
            )
            .with_detail("reason", "digest_lock_lost"));
        }
        sub_store::update_subscription_digest_state(tx, patch)?;
        sub_store::finish_subscription_digest_run(tx, finish)?;
        sub_store::prune_subscription_digest_runs(
            tx,
            &patch.id,
            limits::MAX_DIGEST_RUNS_PER_DIGEST as usize,
        )?;
        let updated_digest = sub_store::get_subscription_digest(tx, &patch.id)?
            .ok_or_else(|| IwError::subscription_not_found(&patch.id))?;
        let updated_run = sub_store::get_subscription_digest_run(tx, &finish.id)?
            .ok_or_else(|| IwError::internal("finished subscription digest run missing"))?;
        Ok((updated_digest, updated_run))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dto::{
        CaptureTextInput, CreateSubscriptionDigestInput, SubscriptionAutoPipelineMode,
    };
    use crate::IwCore;
    use inflow_domain::enums::{SubscriptionDigestCadence, SubscriptionKind, SubscriptionStatus};
    use inflow_domain::ids::ItemId;
    use inflow_rag::ChatReply;
    use inflow_storage::subscriptions::{
        SubscriptionItemOwnership, SubscriptionItemRecord, SubscriptionItemStatus,
        SubscriptionRecord,
    };
    use inflow_testkit::TempDataDir;

    struct BarrierSlowChatProvider {
        entered: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    impl ChatProvider for BarrierSlowChatProvider {
        fn provider_id(&self) -> &str {
            "mock_remote"
        }

        fn model(&self) -> &str {
            "slow-digest-model"
        }

        fn supports_tools(&self) -> bool {
            false
        }

        fn is_remote(&self) -> bool {
            true
        }

        fn available(&self) -> bool {
            true
        }

        fn chat(&self, _messages: &[JsonMap], _tools: Option<&[JsonMap]>) -> Result<ChatReply> {
            {
                let (lock, cvar) = &*self.entered;
                let mut guard = lock.lock().unwrap();
                *guard = true;
                cvar.notify_all();
            }
            {
                let (lock, cvar) = &*self.release;
                let mut guard = lock.lock().unwrap();
                let timeout = Duration::from_secs(10);
                let deadline = Instant::now() + timeout;
                while !*guard {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    let (next, _) = cvar.wait_timeout(guard, rem).unwrap();
                    guard = next;
                }
            }
            Ok(ChatReply {
                text: Some("## Overview\n\nSlow heartbeat digest highlight [1].".to_owned()),
                tool_calls: Vec::new(),
            })
        }
    }

    #[test]
    fn digest_lock_heartbeat_keeps_lease_alive_past_initial_expiry() {
        let dir = TempDataDir::new();
        let core = IwCore::open(Some(dir.path())).expect("open core");

        let captured = core
            .capture_text(CaptureTextInput {
                text: "Heartbeat verification body for digest source item.".to_owned(),
                title: Some("Slow Source Item".to_owned()),
                item_type: None,
                security_level: Some(SecurityLevel::Normal),
                cloud_policy: Some(CloudPolicy::CloudAllowed),
                source_app: None,
                metadata: None,
            })
            .expect("capture source item");
        let captured_item_id = ItemId::parse(&captured.item.id, "item_id").expect("parse item_id");

        let now = Utc::now();
        let sub_id = Uuid::now_v7().hyphenated().to_string();
        core.db_handle()
            .write(|tx| {
                sub_store::insert_subscription(
                    tx,
                    &SubscriptionRecord {
                        id: sub_id.clone(),
                        kind: SubscriptionKind::RssAtom,
                        name: "Heartbeat Feed".to_owned(),
                        enabled: true,
                        status: SubscriptionStatus::Active,
                        config_json: r#"{"url":"https://example.org/feed.xml"}"#.to_owned(),
                        cursor_json: "{}".to_owned(),
                        poll_interval_sec: 1800,
                        security_level: SecurityLevel::Normal,
                        cloud_policy: CloudPolicy::CloudAllowed,
                        default_category: None,
                        default_tags: Vec::new(),
                        auto_pipeline_mode: SubscriptionAutoPipelineMode::FollowGlobal,
                        max_items_per_sync: 20,
                        last_synced_at: Some(now),
                        next_sync_at: None,
                        consecutive_failures: 0,
                        backoff_until: None,
                        last_error_code: None,
                        last_error_message: None,
                        created_at: now,
                        updated_at: now,
                    },
                )?;
                sub_store::upsert_subscription_item(
                    tx,
                    &SubscriptionItemRecord {
                        id: Uuid::now_v7().hyphenated().to_string(),
                        subscription_id: sub_id.clone(),
                        external_key: "hb-1".to_owned(),
                        content_hash: content_hash_sha256("hb-1"),
                        item_id: Some(captured_item_id),
                        ownership: SubscriptionItemOwnership::Created,
                        published_at: Some(now - chrono::Duration::minutes(5)),
                        first_seen_at: now - chrono::Duration::minutes(5),
                        last_seen_at: now,
                        status: SubscriptionItemStatus::Ingested,
                    },
                )?;
                Ok(())
            })
            .expect("seed subscription and ingested item");

        let digest = core
            .create_subscription_digest(CreateSubscriptionDigestInput {
                name: "Heartbeat Test Digest".to_owned(),
                scope_kind: SubscriptionDigestScopeKind::All,
                scope_subscription_ids: Vec::new(),
                scope_value: None,
                cadence: SubscriptionDigestCadence::Daily,
                schedule_hour: Some(9),
                schedule_minute: Some(0),
                schedule_weekday: None,
                tz_offset_minutes: Some(480),
                max_source_items: None,
                skip_when_empty: Some(true),
                custom_prompt: None,
                security_level: Some(SecurityLevel::Normal),
                cloud_policy: Some(CloudPolicy::CloudAllowed),
                output_category: None,
                output_tags: Vec::new(),
                enabled: Some(true),
                run_immediately: Some(false),
            })
            .expect("create digest");

        let entered = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let provider: Arc<dyn ChatProvider> = Arc::new(BarrierSlowChatProvider {
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
        });
        let core = core.with_digest_chat_provider(provider, false);

        let db = core.db_handle();
        let chunker = *core.chunker();
        let secrets = core.secrets_handle();
        let locale = core.runtime_locale_atomic();
        let chat_override = Arc::clone(core.digest_chat_override());
        let digest_id = digest.id.clone();

        let worker = thread::spawn(move || {
            run_subscription_digest_once_with_timing(
                &db,
                &chunker,
                &secrets,
                &locale,
                &chat_override,
                &digest_id,
                SubscriptionRunTrigger::Schedule,
                None,
                Utc::now(),
                DigestLockTiming {
                    lease_sec: 2,
                    renew_interval: Duration::from_millis(150),
                },
            )
        });

        {
            let (lock, cvar) = &*entered;
            let mut guard = lock.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !*guard {
                let rem = deadline.saturating_duration_since(Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for slow chat entry");
                let (next, _) = cvar.wait_timeout(guard, rem).unwrap();
                guard = next;
            }
        }

        // Wait longer than the initial 2s lease so only an active heartbeat preserves the lock.
        thread::sleep(Duration::from_millis(2_300));
        let lock_name = format!("subscription.digest.{}", digest.id);
        let competitor = Uuid::now_v7().hyphenated().to_string();
        let err = ProcessLock::acquire(core.db_handle(), &lock_name, &competitor, Utc::now(), 10)
            .expect_err("competitor must NOT steal lock while heartbeat renews lease");
        assert_eq!(err.code(), ErrorCode::JobStateError);

        {
            let (lock, cvar) = &*release;
            let mut guard = lock.lock().unwrap();
            *guard = true;
            cvar.notify_all();
        }

        let exec = worker
            .join()
            .expect("worker thread")
            .expect("digest execution must succeed");
        assert_eq!(exec.run.status, SubscriptionDigestRunStatus::Succeeded);
        assert_eq!(
            exec.run.generation_mode,
            SubscriptionDigestGenerationMode::Llm
        );
        assert!(exec.digest_item_id.is_some());
    }
}
