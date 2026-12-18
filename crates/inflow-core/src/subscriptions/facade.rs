//! `IwCore` public facade methods for external subscriptions, feed discovery,
//! connection probing, OPML import/export, manual sync, and runtime status.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use chrono::Utc;
use inflow_domain::enums::{
    CloudPolicy, SecurityLevel, SubscriptionDigestScopeKind, SubscriptionKind,
    SubscriptionRunTrigger, SubscriptionStatus,
};
use inflow_domain::limits;
use inflow_domain::validate::{normalize_category, utc_now};
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_storage::subscriptions as sub_store;
use inflow_subscriptions::{
    compute_next_digest_run_at, discover_feeds as discover_feeds_with, normalize_canonical_url,
    parse_opml, render_opml, EmailImapConfig, EmailImapConnector, FeedConnector, FeedContentMode,
    FeedSubscriptionConfig, FetchNetworkPolicy, LocalMaildirConfig, LocalMaildirConnector,
    OpmlExportEntry, SubscriptionConnector, SubscriptionCredential, WebPageConnector,
    WebPageSubscriptionConfig,
};
use serde_json::Value;
use uuid::Uuid;

use crate::core::{default_cloud_policy, ensure_private_stays_local, IwCore};
use crate::dto::{
    CreateSubscriptionDigestInput, CreateSubscriptionInput, DeleteSubscriptionDigestInput,
    DeleteSubscriptionDigestResult, DeleteSubscriptionInput, DeleteSubscriptionResult,
    DiscoverFeedsInput, DiscoveredEntryPreviewDto, DiscoveredFeedDto, ExportOpmlResult,
    ImportOpmlInput, ImportOpmlResult, ListSubscriptionDigestRunsInput, ListSubscriptionRunsInput,
    RunSubscriptionDigestInput, SubscriptionCredentialInput, SubscriptionDigestDto,
    SubscriptionDigestRunDto, SubscriptionDigestRunResult, SubscriptionDto,
    SubscriptionEmailConfigDto, SubscriptionFeedConfigDto, SubscriptionLocalMaildirConfigDto,
    SubscriptionRunDto, SubscriptionRuntimeStatus, SubscriptionSettings, SubscriptionSyncResult,
    SubscriptionWebPageConfigDto, SyncAllSubscriptionsResult, TestSubscriptionInput,
    TestSubscriptionResult, UpdateSubscriptionDigestInput, UpdateSubscriptionInput,
};

use super::digest::run_subscription_digest_once;
use super::ingest::sync_subscription_once;
use super::service::{
    is_schedulable_subscription, next_overall_due_at, SubscriptionRuntimeSnapshot,
    SubscriptionService,
};
use super::settings::{load_subscription_settings, save_subscription_settings};

const MAX_POLL_SEC: u32 = 86_400;

impl IwCore {
    /// Load persisted subscription scheduler/default settings.
    pub fn get_subscription_settings(&self) -> Result<SubscriptionSettings> {
        load_subscription_settings(self.db())
    }

    /// Validate, persist, and hot-reload subscription scheduler/default settings.
    pub fn update_subscription_settings(
        &self,
        input: SubscriptionSettings,
    ) -> Result<SubscriptionSettings> {
        let saved = save_subscription_settings(self.db(), &input)?;
        if let Some(svc) = self.lock_subscription_service().as_ref() {
            svc.apply_settings(saved.clone());
        }
        Ok(saved)
    }

    /// Read live scheduler status and power-gating telemetry.
    pub fn get_subscription_runtime_status(&self) -> Result<SubscriptionRuntimeStatus> {
        if let Some(svc) = self.lock_subscription_service().as_ref() {
            return Ok(snapshot_to_runtime_status(svc.runtime_status()));
        }
        let settings = load_subscription_settings(self.db())?;
        let (subs, digests) = self.db().snapshot(|conn| {
            Ok((
                sub_store::list_subscriptions(conn)?,
                sub_store::list_subscription_digests(conn)?,
            ))
        })?;
        let power = self.power_monitor().current_state();
        let pause_reason = if settings.pause_on_energy_saver && power.energy_saver {
            Some("energy_saver".to_owned())
        } else if settings.pause_on_battery && !power.on_ac {
            Some("on_battery".to_owned())
        } else {
            None
        };
        let enabled_subs: Vec<_> = subs
            .iter()
            .filter(|s| is_schedulable_subscription(s))
            .collect();
        let next_due_at = next_overall_due_at(&subs, &digests).map(|dt| dt.to_rfc3339());

        Ok(SubscriptionRuntimeStatus {
            running: false,
            enabled: settings.enabled,
            paused_by_power: pause_reason.is_some(),
            power_pause_reason: pause_reason,
            active_syncs: 0,
            total_subscriptions: u32::try_from(subs.len()).unwrap_or(u32::MAX),
            enabled_subscriptions: u32::try_from(enabled_subs.len()).unwrap_or(u32::MAX),
            next_due_at,
        })
    }

    /// List all subscriptions with ingested counts and latest run summaries (zero N+1).
    pub fn list_subscriptions(&self) -> Result<Vec<SubscriptionDto>> {
        let (records, counts, latest_runs) = self.db().snapshot(|conn| {
            Ok((
                sub_store::list_subscriptions(conn)?,
                sub_store::ingested_counts_by_subscription(conn)?,
                sub_store::latest_runs_by_subscription(conn)?,
            ))
        })?;

        let mut out = Vec::with_capacity(records.len());
        for rec in records {
            let count = counts.get(&rec.id).copied().unwrap_or(0);
            let latest = latest_runs.get(&rec.id);
            let cred_configured = self.secrets().subscription_secret_configured(&rec.id)?;
            out.push(record_to_dto(&rec, count, latest, cred_configured)?);
        }
        Ok(out)
    }

    /// Discover candidate feeds directly or from a website's `<link rel="alternate">` tags.
    pub fn discover_feeds(&self, input: DiscoverFeedsInput) -> Result<Vec<DiscoveredFeedDto>> {
        let policy = if input.allow_private_network {
            FetchNetworkPolicy::AllowPrivateNoMetadata
        } else {
            FetchNetworkPolicy::PublicOnly
        };
        let cred = convert_credential(SubscriptionKind::RssAtom, input.credential)?;
        let discovered = discover_feeds_with(
            self.subscription_transport().as_ref(),
            &input.url,
            policy,
            cred.as_ref(),
        )?;
        Ok(discovered
            .into_iter()
            .map(|feed| DiscoveredFeedDto {
                feed_url: feed.feed_url,
                kind: feed.kind,
                title: feed.title,
                site_url: feed.site_url,
                sample_entries: feed
                    .sample_entries
                    .into_iter()
                    .map(|sample| DiscoveredEntryPreviewDto {
                        title: sample.title,
                        url: sample.url,
                        published_at: sample.published_at.map(|dt| dt.to_rfc3339()),
                    })
                    .collect(),
            })
            .collect())
    }

    /// Probe connectivity, feed/mailbox validity, and authentication credentials without persisting.
    pub fn test_subscription_connection(
        &self,
        input: TestSubscriptionInput,
    ) -> Result<TestSubscriptionResult> {
        ensure_supported_kind(input.kind)?;
        let (_, cfg_val) = validate_and_serialize_config(
            input.kind,
            input.config,
            input.email_config,
            input.web_page_config,
            input.local_maildir_config,
        )?;
        let cred = convert_credential(input.kind, input.credential)?;
        if input.kind == SubscriptionKind::EmailImap && cred.is_none() {
            return Err(IwError::validation(
                "credential",
                "IMAP username and app password are required to test email connection",
            ));
        }
        let started = Instant::now();
        let probe = match input.kind {
            SubscriptionKind::EmailImap => {
                let connector = EmailImapConnector::new(Arc::clone(self.imap_transport()));
                connector.test_connection(&cfg_val, cred.as_ref())?
            }
            SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
                let connector =
                    FeedConnector::with_kind(Arc::clone(self.subscription_transport()), input.kind);
                connector.test_connection(&cfg_val, cred.as_ref())?
            }
            SubscriptionKind::WebPage => {
                let connector = WebPageConnector::new(Arc::clone(self.subscription_transport()));
                connector.test_connection(&cfg_val, cred.as_ref())?
            }
            SubscriptionKind::LocalMaildir => {
                let connector = LocalMaildirConnector::new();
                connector.test_connection(&cfg_val, cred.as_ref())?
            }
        };
        let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
        Ok(TestSubscriptionResult {
            ok: probe.ok,
            resolved_title: probe.resolved_title,
            resolved_kind: probe.resolved_kind,
            sample_count: probe.sample_count,
            mailboxes: probe.mailboxes,
            latency_ms,
        })
    }

    /// Create and validate a new subscription (default `normal + cloud_allowed`,
    /// enforcing `private => local_only` and storing credentials only in `secrets.json`).
    pub fn create_subscription(&self, input: CreateSubscriptionInput) -> Result<SubscriptionDto> {
        ensure_supported_kind(input.kind)?;
        let name = normalize_subscription_name(&input.name)?;
        let (config_json, _) = validate_and_serialize_config(
            input.kind,
            input.config,
            input.email_config,
            input.web_page_config,
            input.local_maildir_config,
        )?;

        let cred = convert_credential(input.kind, input.credential)?;
        if input.kind == SubscriptionKind::EmailImap && cred.is_none() {
            return Err(IwError::validation(
                "credential",
                "IMAP username and app password are required for email subscriptions",
            ));
        }
        let settings = load_subscription_settings(self.db())?;
        let poll_interval_sec = validate_poll_interval(
            input
                .poll_interval_sec
                .unwrap_or_else(|| settings.default_poll_interval_for(input.kind)),
        )?;
        let max_items_per_sync = validate_max_items(
            input
                .max_items_per_sync
                .unwrap_or(settings.default_max_items_per_sync),
        )?;
        let (security_level, cloud_policy) =
            settings.resolve_item_policies(input.security_level, input.cloud_policy)?;
        let auto_pipeline_mode = input
            .auto_pipeline_mode
            .unwrap_or(settings.default_auto_pipeline_mode);
        let default_category = normalize_opt_category(input.default_category.as_deref())?;
        let default_tags = normalize_subscription_tags(&input.default_tags)?;
        let enabled = input.enabled.unwrap_or(true);
        let now = utc_now();
        let id = Uuid::now_v7().hyphenated().to_string();

        if let Some(ref c) = cred {
            let secret_json = c.to_secret_json()?;
            self.secrets()
                .write_subscription_secret(&id, &secret_json)?;
        }

        let record = sub_store::SubscriptionRecord {
            id: id.clone(),
            kind: input.kind,
            name,
            enabled,
            status: if enabled {
                SubscriptionStatus::Active
            } else {
                SubscriptionStatus::Paused
            },
            config_json,
            cursor_json: "{}".to_owned(),
            poll_interval_sec,
            security_level,
            cloud_policy,
            default_category,
            default_tags,
            auto_pipeline_mode,
            max_items_per_sync,
            last_synced_at: None,
            next_sync_at: enabled.then_some(now),
            consecutive_failures: 0,
            backoff_until: None,
            last_error_code: None,
            last_error_message: None,
            created_at: now,
            updated_at: now,
        };

        if let Err(err) = self
            .db()
            .write(|tx| sub_store::insert_subscription(tx, &record))
        {
            if cred.is_some() {
                let _ = self.secrets().clear_subscription_secret(&id);
            }
            return Err(err);
        }

        self.notify_subscriptions_mutated();
        if input.sync_immediately.unwrap_or(false) && enabled {
            return self.sync_subscription_now(&id).map(|res| res.subscription);
        }
        record_to_dto(&record, 0, None, cred.is_some())
    }

    /// Update configuration, schedule, policies, or credentials on one subscription.
    pub fn update_subscription(&self, input: UpdateSubscriptionInput) -> Result<SubscriptionDto> {
        let mut rec = self
            .db()
            .snapshot(|conn| sub_store::get_subscription(conn, &input.id))?
            .ok_or_else(|| IwError::subscription_not_found(&input.id))?;

        let old_email_cfg = if rec.kind == SubscriptionKind::EmailImap {
            serde_json::from_str::<Value>(&rec.config_json)
                .ok()
                .and_then(|val| EmailImapConfig::from_value(&val).ok())
        } else {
            None
        };
        let old_web_cfg = if rec.kind == SubscriptionKind::WebPage {
            serde_json::from_str::<Value>(&rec.config_json)
                .ok()
                .and_then(|val| WebPageSubscriptionConfig::from_value(&val).ok())
        } else {
            None
        };
        let old_maildir_cfg = if rec.kind == SubscriptionKind::LocalMaildir {
            serde_json::from_str::<Value>(&rec.config_json)
                .ok()
                .and_then(|val| LocalMaildirConfig::from_value(&val).ok())
        } else {
            None
        };
        let old_imap_username = if rec.kind == SubscriptionKind::EmailImap {
            self.secrets()
                .read_subscription_secret(&rec.id)?
                .and_then(|raw| SubscriptionCredential::from_secret_json(&raw).ok())
                .and_then(|cred| match cred {
                    SubscriptionCredential::ImapPassword { username, .. } => {
                        Some(username.trim().to_owned())
                    }
                    _ => None,
                })
        } else {
            None
        };

        let now = utc_now();
        if let Some(ref name) = input.name {
            rec.name = normalize_subscription_name(name)?;
        }
        let mut new_email_cfg: Option<EmailImapConfig> = None;
        let mut new_web_cfg: Option<WebPageSubscriptionConfig> = None;
        let mut new_maildir_cfg: Option<LocalMaildirConfig> = None;
        if input.config.is_some()
            || input.email_config.is_some()
            || input.web_page_config.is_some()
            || input.local_maildir_config.is_some()
        {
            let (config_json, config_val) = validate_and_serialize_config(
                rec.kind,
                input.config,
                input.email_config,
                input.web_page_config,
                input.local_maildir_config,
            )?;
            rec.config_json = config_json;
            match rec.kind {
                SubscriptionKind::EmailImap => {
                    new_email_cfg = Some(EmailImapConfig::from_value(&config_val)?);
                }
                SubscriptionKind::WebPage => {
                    new_web_cfg = Some(WebPageSubscriptionConfig::from_value(&config_val)?);
                }
                SubscriptionKind::LocalMaildir => {
                    new_maildir_cfg = Some(LocalMaildirConfig::from_value(&config_val)?);
                }
                SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {}
            }
        }
        if let Some(poll) = input.poll_interval_sec {
            rec.poll_interval_sec = validate_poll_interval(poll)?;
        }
        if let Some(max_items) = input.max_items_per_sync {
            rec.max_items_per_sync = validate_max_items(max_items)?;
        }
        if let Some(sec) = input.security_level {
            if sec == inflow_domain::enums::SecurityLevel::Secret {
                return Err(IwError::secret_not_supported(
                    "subscriptions do not support security_level = secret",
                )
                .with_detail("field", "securityLevel"));
            }
            rec.security_level = sec;
            if sec == inflow_domain::enums::SecurityLevel::Private && input.cloud_policy.is_none() {
                rec.cloud_policy = inflow_domain::enums::CloudPolicy::LocalOnly;
            }
        }
        if let Some(cloud) = input.cloud_policy {
            rec.cloud_policy = cloud;
        }
        crate::core::ensure_private_stays_local(rec.security_level, rec.cloud_policy)?;

        if input.clear_default_category == Some(true) {
            rec.default_category = None;
        } else if let Some(ref cat) = input.default_category {
            rec.default_category = normalize_opt_category(Some(cat))?;
        }
        if let Some(ref tags) = input.default_tags {
            rec.default_tags = normalize_subscription_tags(tags)?;
        }
        if let Some(mode) = input.auto_pipeline_mode {
            rec.auto_pipeline_mode = mode;
        }

        let new_cred = convert_credential(rec.kind, input.credential)?;
        if input.clear_credential == Some(true) {
            self.secrets().clear_subscription_secret(&rec.id)?;
        } else if let Some(ref c) = new_cred {
            let secret_json = c.to_secret_json()?;
            self.secrets()
                .write_subscription_secret(&rec.id, &secret_json)?;
        }

        let server_changed = old_email_cfg
            .as_ref()
            .zip(new_email_cfg.as_ref())
            .is_some_and(|(old, new)| old.host != new.host || old.port != new.port);
        let account_changed = match (old_imap_username.as_deref(), new_cred.as_ref()) {
            (
                Some(old_u),
                Some(SubscriptionCredential::ImapPassword {
                    username: new_u, ..
                }),
            ) => !old_u.eq_ignore_ascii_case(new_u.trim()),
            (None, Some(SubscriptionCredential::ImapPassword { .. })) => true,
            _ => false,
        };
        let reset_email_sync_state =
            rec.kind == SubscriptionKind::EmailImap && (server_changed || account_changed);
        let reset_web_sync_state = rec.kind == SubscriptionKind::WebPage
            && old_web_cfg
                .as_ref()
                .zip(new_web_cfg.as_ref())
                .is_some_and(|(old, new)| {
                    old.url != new.url
                        || old.css_selector != new.css_selector
                        || old.exclude_selectors != new.exclude_selectors
                });
        let reset_maildir_sync_state = rec.kind == SubscriptionKind::LocalMaildir
            && old_maildir_cfg
                .as_ref()
                .zip(new_maildir_cfg.as_ref())
                .is_some_and(|(old, new)| old.root_path != new.root_path);
        let reset_sync_state =
            reset_email_sync_state || reset_web_sync_state || reset_maildir_sync_state;
        if reset_sync_state {
            rec.cursor_json = "{}".to_owned();
            rec.last_synced_at = None;
        }

        let reactivating = input.enabled == Some(true) || new_cred.is_some() || reset_sync_state;
        if let Some(enabled) = input.enabled {
            rec.enabled = enabled;
            if !enabled {
                rec.status = SubscriptionStatus::Paused;
            }
        }
        if input.clear_credential == Some(true)
            && new_cred.is_none()
            && rec.kind == SubscriptionKind::EmailImap
            && rec.enabled
        {
            rec.status = SubscriptionStatus::AuthRequired;
            rec.last_error_code = Some(ErrorCode::SubscriptionAuthError.as_str().to_owned());
            rec.last_error_message =
                Some("IMAP credentials cleared; please re-authenticate".to_owned());
            rec.next_sync_at = None;
        } else if rec.enabled && (reactivating || rec.status == SubscriptionStatus::Paused) {
            rec.status = SubscriptionStatus::Active;
            rec.consecutive_failures = 0;
            rec.backoff_until = None;
            rec.last_error_code = None;
            rec.last_error_message = None;
            if rec.next_sync_at.is_none() || reactivating {
                rec.next_sync_at = Some(now);
            }
        }
        rec.updated_at = now;

        self.db()
            .write(|tx| sub_store::update_subscription(tx, &rec))?;
        self.notify_subscriptions_mutated();

        let (count, latest) = self.db().snapshot(|conn| {
            let counts = sub_store::ingested_counts_by_subscription(conn)?;
            let runs = sub_store::list_subscription_runs(conn, &rec.id, 1, 0)?;
            Ok((
                counts.get(&rec.id).copied().unwrap_or(0),
                runs.into_iter().next(),
            ))
        })?;
        let cred_configured = self.secrets().subscription_secret_configured(&rec.id)?;
        record_to_dto(&rec, count, latest.as_ref(), cred_configured)
    }

    /// Delete one subscription, optionally soft-deleting exclusively owned ingested items
    /// while preserving items linked to other subscriptions or manually captured items.
    pub fn delete_subscription(
        &self,
        input: DeleteSubscriptionInput,
    ) -> Result<DeleteSubscriptionResult> {
        let now = utc_now();
        let (canonical_id, deleted_exclusive, retained_shared, deleted_children) =
            self.db().write(|tx| {
                let Some(sub) = sub_store::get_subscription(tx, &input.id)? else {
                    return Err(IwError::subscription_not_found(&input.id));
                };
                let plan = if input.delete_ingested_items {
                    sub_store::plan_subscription_item_deletion(tx, &sub.id)?
                } else {
                    sub_store::SubscriptionItemDeletionPlan::default()
                };
                let child_attachment_ids = if input.delete_ingested_items
                    && matches!(
                        sub.kind,
                        SubscriptionKind::EmailImap | SubscriptionKind::LocalMaildir
                    ) {
                    sub_store::find_email_child_attachment_items(
                        tx,
                        &plan.deletable_exclusive_item_ids,
                    )?
                } else {
                    Vec::new()
                };

                sub_store::delete_subscription(tx, &sub.id)?;
                let mut deleted_count = 0u32;
                for item_id in plan.deletable_exclusive_item_ids {
                    if crate::core::soft_delete_item_in_tx(tx, item_id, now)? {
                        deleted_count = deleted_count.saturating_add(1);
                    }
                }
                let mut deleted_child_count = 0u32;
                for child_id in child_attachment_ids {
                    if crate::core::soft_delete_item_in_tx(tx, child_id, now)? {
                        deleted_child_count = deleted_child_count.saturating_add(1);
                    }
                }
                Ok((
                    sub.id,
                    deleted_count,
                    u32::try_from(plan.retained_shared_count).unwrap_or(u32::MAX),
                    deleted_child_count,
                ))
            })?;

        let _ = self.secrets().clear_subscription_secret(&canonical_id);
        self.notify_subscriptions_mutated();
        if deleted_exclusive > 0 || deleted_children > 0 {
            self.refresh_watch_targets();
            self.notify_library_mutated();
        }
        Ok(DeleteSubscriptionResult {
            id: canonical_id,
            deleted_exclusive_items: deleted_exclusive,
            retained_shared_items: retained_shared,
        })
    }

    /// Trigger an immediate synchronous sync for one subscription regardless of schedule or power state.
    pub fn sync_subscription_now(&self, id: &str) -> Result<SubscriptionSyncResult> {
        let res = sync_subscription_once(
            &self.db_handle(),
            self.objects(),
            self.chunker(),
            self.secrets(),
            self.subscription_transport(),
            self.imap_transport(),
            id,
            SubscriptionRunTrigger::Manual,
            Utc::now(),
        )?;
        if res.enqueued_jobs > 0 {
            self.notify_worker();
        }
        if res.run.ingested_count > 0 {
            self.notify_library_mutated();
        }
        self.notify_subscriptions_mutated();

        let (count, cred_configured) = (
            self.db().snapshot(|conn| {
                let counts = sub_store::ingested_counts_by_subscription(conn)?;
                Ok(counts.get(&res.subscription.id).copied().unwrap_or(0))
            })?,
            self.secrets()
                .subscription_secret_configured(&res.subscription.id)?,
        );
        let run_dto = run_to_dto(&res.run);
        let sub_dto = record_to_dto(&res.subscription, count, Some(&res.run), cred_configured)?;
        Ok(SubscriptionSyncResult {
            subscription: sub_dto,
            run: run_dto,
            enqueued_jobs: res.enqueued_jobs,
        })
    }

    /// Trigger immediate synchronization across all currently enabled subscriptions
    /// (`Active` or transient `Error` eligible for backoff recovery).
    pub fn sync_all_subscriptions(&self) -> Result<SyncAllSubscriptionsResult> {
        let subs = self.db().snapshot(sub_store::list_subscriptions)?;
        let active_ids: Vec<String> = subs
            .into_iter()
            .filter(is_schedulable_subscription)
            .map(|s| s.id)
            .collect();

        let mut results = Vec::with_capacity(active_ids.len());
        let mut total_ingested: u32 = 0;
        let mut failed_count: u32 = 0;

        for id in active_ids {
            match self.sync_subscription_now(&id) {
                Ok(res) => {
                    total_ingested = total_ingested.saturating_add(res.run.ingested_count);
                    if res.run.status == inflow_domain::enums::SubscriptionRunStatus::Failed {
                        failed_count = failed_count.saturating_add(1);
                    }
                    results.push(res);
                }
                Err(_) => {
                    failed_count = failed_count.saturating_add(1);
                }
            }
        }

        Ok(SyncAllSubscriptionsResult {
            results,
            total_ingested,
            failed_count,
        })
    }

    /// List paginated synchronization run history rows for one subscription.
    pub fn list_subscription_runs(
        &self,
        input: ListSubscriptionRunsInput,
    ) -> Result<Vec<SubscriptionRunDto>> {
        let limit = input
            .limit
            .unwrap_or(20)
            .clamp(1, limits::MAX_SUBSCRIPTION_RUN_HISTORY as u32);
        let offset = input.offset.unwrap_or(0);
        let runs = self.db().snapshot(|conn| {
            if !sub_store::subscription_exists(conn, &input.subscription_id)? {
                return Err(IwError::subscription_not_found(&input.subscription_id));
            }
            sub_store::list_subscription_runs(conn, &input.subscription_id, limit, offset)
        })?;
        Ok(runs.iter().map(run_to_dto).collect())
    }

    /// Parse OPML XML and batch-create subscriptions for feed URLs not already subscribed.
    pub fn import_opml(&self, input: ImportOpmlInput) -> Result<ImportOpmlResult> {
        let entries = parse_opml(input.opml_xml.as_bytes())?;
        let settings = load_subscription_settings(self.db())?;
        let poll_interval_sec = validate_poll_interval(
            input
                .poll_interval_sec
                .unwrap_or(settings.default_poll_interval_sec),
        )?;
        let (security_level, cloud_policy) =
            settings.resolve_item_policies(input.security_level, input.cloud_policy)?;
        let auto_pipeline_mode = input
            .auto_pipeline_mode
            .unwrap_or(settings.default_auto_pipeline_mode);
        let content_mode: FeedContentMode = input.default_content_mode.unwrap_or_default().into();

        let now = utc_now();
        let (created_ids, skipped_duplicates) = self.db().write(|tx| {
            let existing = sub_store::list_subscriptions(tx)?;
            let mut existing_urls: HashSet<String> = HashSet::new();
            for sub in existing {
                if matches!(
                    sub.kind,
                    SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed
                ) {
                    if let Ok(val) = serde_json::from_str::<Value>(&sub.config_json) {
                        if let Some(url) = val.get("url").and_then(Value::as_str) {
                            let canonical =
                                normalize_canonical_url(url).unwrap_or_else(|_| url.to_owned());
                            existing_urls.insert(canonical);
                        }
                    }
                }
            }

            let mut created = Vec::new();
            let mut skipped = 0u32;

            for entry in entries {
                let canonical = normalize_canonical_url(&entry.feed_url)
                    .unwrap_or_else(|_| entry.feed_url.clone());
                if !existing_urls.insert(canonical) {
                    skipped = skipped.saturating_add(1);
                    continue;
                }
                let mut cfg = FeedSubscriptionConfig {
                    url: entry.feed_url,
                    content_mode,
                    allow_private_network: input.allow_private_network,
                    filters: Default::default(),
                    initial_max_items: limits::DEFAULT_SUBSCRIPTION_INITIAL_ITEMS,
                    follow_item_updates: false,
                };
                cfg.validate()?;
                let config_json = serde_json::to_string(&cfg).map_err(|e| {
                    IwError::validation("config", format!("invalid OPML feed config: {e}"))
                })?;
                let id = Uuid::now_v7().hyphenated().to_string();
                let name = normalize_subscription_name(&entry.title)?;
                let default_tags = normalize_subscription_tags(&entry.tags)?;
                let rec = sub_store::SubscriptionRecord {
                    id: id.clone(),
                    kind: SubscriptionKind::RssAtom,
                    name,
                    enabled: true,
                    status: SubscriptionStatus::Active,
                    config_json,
                    cursor_json: "{}".to_owned(),
                    poll_interval_sec,
                    security_level,
                    cloud_policy,
                    default_category: None,
                    default_tags,
                    auto_pipeline_mode,
                    max_items_per_sync: settings.default_max_items_per_sync,
                    last_synced_at: None,
                    next_sync_at: Some(now),
                    consecutive_failures: 0,
                    backoff_until: None,
                    last_error_code: None,
                    last_error_message: None,
                    created_at: now,
                    updated_at: now,
                };
                sub_store::insert_subscription(tx, &rec)?;
                created.push(id);
            }

            Ok((created, skipped))
        })?;

        self.notify_subscriptions_mutated();
        Ok(ImportOpmlResult {
            created_count: u32::try_from(created_ids.len()).unwrap_or(u32::MAX),
            skipped_duplicate_count: skipped_duplicates,
            created_ids,
        })
    }

    /// Render all RSS/Atom/JSON Feed subscriptions into an OPML 2.0 XML document.
    pub fn export_opml(&self) -> Result<ExportOpmlResult> {
        let subs = self.db().snapshot(sub_store::list_subscriptions)?;
        let mut entries = Vec::new();
        for sub in subs {
            if !matches!(
                sub.kind,
                SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed
            ) {
                continue;
            }
            if let Ok(val) = serde_json::from_str::<Value>(&sub.config_json) {
                if let Ok(cfg) = FeedSubscriptionConfig::from_value(&val) {
                    entries.push(OpmlExportEntry {
                        name: sub.name,
                        feed_url: cfg.url,
                        site_url: None,
                        group: sub
                            .default_category
                            .or_else(|| sub.default_tags.first().cloned()),
                    });
                }
            }
        }
        let exported_count = u32::try_from(entries.len()).unwrap_or(u32::MAX);
        let opml_xml = render_opml(&entries);
        Ok(ExportOpmlResult {
            opml_xml,
            exported_count,
        })
    }

    /// List all configured periodic subscription digest schedules and their latest run summaries.
    pub fn list_subscription_digests(&self) -> Result<Vec<SubscriptionDigestDto>> {
        let (records, latest_runs) = self.db().snapshot(|conn| {
            Ok((
                sub_store::list_subscription_digests(conn)?,
                sub_store::latest_digest_runs_by_digest(conn)?,
            ))
        })?;
        Ok(records
            .iter()
            .map(|rec| digest_record_to_dto(rec, latest_runs.get(&rec.id)))
            .collect())
    }

    /// Create and validate a scheduled AI periodic subscription digest.
    pub fn create_subscription_digest(
        &self,
        input: CreateSubscriptionDigestInput,
    ) -> Result<SubscriptionDigestDto> {
        let name = normalize_digest_name(&input.name)?;
        let (scope_subscription_ids, scope_value) = self.db().snapshot(|conn| {
            validate_digest_scope_in_conn(
                conn,
                input.scope_kind,
                &input.scope_subscription_ids,
                input.scope_value.as_deref(),
            )
        })?;
        let schedule_hour = validate_schedule_hour(input.schedule_hour.unwrap_or(9))?;
        let schedule_minute = validate_schedule_minute(input.schedule_minute.unwrap_or(0))?;
        let schedule_weekday = validate_schedule_weekday(input.schedule_weekday.unwrap_or(1))?;
        let tz_offset_minutes = validate_tz_offset(input.tz_offset_minutes.unwrap_or(480))?;
        let max_source_items = validate_digest_max_items(
            input
                .max_source_items
                .unwrap_or(limits::DEFAULT_DIGEST_MAX_SOURCE_ITEMS),
        )?;
        let skip_when_empty = input.skip_when_empty.unwrap_or(true);
        let custom_prompt = normalize_digest_custom_prompt(input.custom_prompt.as_deref())?;

        let security_level = input.security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "subscription digests do not support security_level = secret",
            )
            .with_detail("field", "securityLevel"));
        }
        let cloud_policy = input
            .cloud_policy
            .unwrap_or_else(|| default_cloud_policy(security_level));
        ensure_private_stays_local(security_level, cloud_policy)?;

        let output_category = normalize_opt_category(input.output_category.as_deref())?;
        let output_tags = normalize_subscription_tags(&input.output_tags)?;
        let enabled = input.enabled.unwrap_or(true);
        let now = utc_now();
        let next_run_at = enabled.then(|| {
            compute_next_digest_run_at(
                input.cadence,
                schedule_hour,
                schedule_minute,
                schedule_weekday,
                tz_offset_minutes,
                now,
            )
        });
        let id = Uuid::now_v7().hyphenated().to_string();

        let rec = sub_store::SubscriptionDigestRecord {
            id: id.clone(),
            name,
            enabled,
            scope_kind: input.scope_kind,
            scope_subscription_ids,
            scope_value,
            cadence: input.cadence,
            schedule_hour,
            schedule_minute,
            schedule_weekday,
            tz_offset_minutes,
            max_source_items,
            skip_when_empty,
            custom_prompt,
            security_level,
            cloud_policy,
            output_category,
            output_tags,
            last_run_at: None,
            last_window_end_at: None,
            next_run_at,
            last_digest_item_id: None,
            last_error_code: None,
            last_error_message: None,
            created_at: now,
            updated_at: now,
        };
        self.db()
            .write(|tx| sub_store::insert_subscription_digest(tx, &rec))?;
        self.notify_subscriptions_mutated();

        if input.run_immediately.unwrap_or(false) && enabled {
            match self.run_subscription_digest_now(RunSubscriptionDigestInput {
                digest_id: id.clone(),
                lookback_hours: None,
            }) {
                Ok(res) => return Ok(res.digest),
                Err(run_err) => {
                    let (saved_rec, latest_run) = self.db().snapshot(|conn| {
                        let rec_opt = sub_store::get_subscription_digest(conn, &id)?;
                        let latest = sub_store::list_subscription_digest_runs(conn, &id, 1, 0)?
                            .into_iter()
                            .next();
                        Ok((rec_opt, latest))
                    })?;
                    let mut dto = digest_record_to_dto(
                        saved_rec.as_ref().unwrap_or(&rec),
                        latest_run.as_ref(),
                    );
                    if dto.last_error_code.is_none() {
                        dto.last_error_code = Some(run_err.code().as_str().to_owned());
                    }
                    if dto.last_error_message.is_none() {
                        dto.last_error_message =
                            Some(super::ingest::redact_error_message(run_err.message()));
                    }
                    return Ok(dto);
                }
            }
        }
        Ok(digest_record_to_dto(&rec, None))
    }

    /// Update schedule, scope, privacy policy, or prompt settings on one digest.
    pub fn update_subscription_digest(
        &self,
        input: UpdateSubscriptionDigestInput,
    ) -> Result<SubscriptionDigestDto> {
        let mut rec = self
            .db()
            .snapshot(|conn| sub_store::get_subscription_digest(conn, &input.id))?
            .ok_or_else(|| IwError::subscription_not_found(&input.id))?;

        let now = utc_now();
        if let Some(ref name) = input.name {
            rec.name = normalize_digest_name(name)?;
        }

        let scope_changed = input.scope_kind.is_some()
            || input.scope_subscription_ids.is_some()
            || input.scope_value.is_some()
            || input.clear_scope_value == Some(true);
        if scope_changed {
            let next_kind = input.scope_kind.unwrap_or(rec.scope_kind);
            let next_sub_ids = input
                .scope_subscription_ids
                .unwrap_or_else(|| rec.scope_subscription_ids.clone());
            let next_val = if input.clear_scope_value == Some(true) {
                None
            } else {
                input.scope_value.or_else(|| rec.scope_value.clone())
            };
            let (validated_ids, validated_val) = self.db().snapshot(|conn| {
                validate_digest_scope_in_conn(conn, next_kind, &next_sub_ids, next_val.as_deref())
            })?;
            rec.scope_kind = next_kind;
            rec.scope_subscription_ids = validated_ids;
            rec.scope_value = validated_val;
        }

        let schedule_changed = input.cadence.is_some()
            || input.schedule_hour.is_some()
            || input.schedule_minute.is_some()
            || input.schedule_weekday.is_some()
            || input.tz_offset_minutes.is_some()
            || input.enabled.is_some();

        if let Some(cadence) = input.cadence {
            rec.cadence = cadence;
        }
        if let Some(hour) = input.schedule_hour {
            rec.schedule_hour = validate_schedule_hour(hour)?;
        }
        if let Some(minute) = input.schedule_minute {
            rec.schedule_minute = validate_schedule_minute(minute)?;
        }
        if let Some(weekday) = input.schedule_weekday {
            rec.schedule_weekday = validate_schedule_weekday(weekday)?;
        }
        if let Some(tz) = input.tz_offset_minutes {
            rec.tz_offset_minutes = validate_tz_offset(tz)?;
        }
        if let Some(max_items) = input.max_source_items {
            rec.max_source_items = validate_digest_max_items(max_items)?;
        }
        if let Some(skip) = input.skip_when_empty {
            rec.skip_when_empty = skip;
        }
        if input.clear_custom_prompt == Some(true) {
            rec.custom_prompt = None;
        } else if let Some(ref prompt) = input.custom_prompt {
            rec.custom_prompt = normalize_digest_custom_prompt(Some(prompt))?;
        }

        if let Some(sec) = input.security_level {
            if sec == SecurityLevel::Secret {
                return Err(IwError::secret_not_supported(
                    "subscription digests do not support security_level = secret",
                )
                .with_detail("field", "securityLevel"));
            }
            rec.security_level = sec;
            if sec == SecurityLevel::Private && input.cloud_policy.is_none() {
                rec.cloud_policy = CloudPolicy::LocalOnly;
            }
        }
        if let Some(cloud) = input.cloud_policy {
            rec.cloud_policy = cloud;
        }
        ensure_private_stays_local(rec.security_level, rec.cloud_policy)?;

        if input.clear_output_category == Some(true) {
            rec.output_category = None;
        } else if let Some(ref cat) = input.output_category {
            rec.output_category = normalize_opt_category(Some(cat))?;
        }
        if let Some(ref tags) = input.output_tags {
            rec.output_tags = normalize_subscription_tags(tags)?;
        }
        if let Some(enabled) = input.enabled {
            rec.enabled = enabled;
        }
        if schedule_changed {
            rec.next_run_at = rec.enabled.then(|| {
                compute_next_digest_run_at(
                    rec.cadence,
                    rec.schedule_hour,
                    rec.schedule_minute,
                    rec.schedule_weekday,
                    rec.tz_offset_minutes,
                    now,
                )
            });
        }
        rec.updated_at = now;

        self.db().write(|tx| {
            if !sub_store::update_subscription_digest(tx, &rec)? {
                return Err(IwError::subscription_not_found(&rec.id));
            }
            Ok(())
        })?;
        self.notify_subscriptions_mutated();

        let latest = self.db().snapshot(|conn| {
            Ok(
                sub_store::list_subscription_digest_runs(conn, &rec.id, 1, 0)?
                    .into_iter()
                    .next(),
            )
        })?;
        Ok(digest_record_to_dto(&rec, latest.as_ref()))
    }

    /// Delete one digest schedule, optionally soft-deleting only its generated digest notes
    /// while preserving all original subscribed articles and emails.
    pub fn delete_subscription_digest(
        &self,
        input: DeleteSubscriptionDigestInput,
    ) -> Result<DeleteSubscriptionDigestResult> {
        let now = utc_now();
        let (canonical_id, deleted_digest_items) = self.db().write(|tx| {
            let Some(digest) = sub_store::get_subscription_digest(tx, &input.id)? else {
                return Err(IwError::subscription_not_found(&input.id));
            };
            let generated_ids = if input.delete_generated_items {
                sub_store::list_digest_generated_item_ids(tx, &digest.id)?
            } else {
                Vec::new()
            };
            sub_store::delete_subscription_digest(tx, &digest.id)?;
            let mut deleted_count = 0u32;
            for item_id in generated_ids {
                if crate::core::soft_delete_item_in_tx(tx, item_id, now)? {
                    deleted_count = deleted_count.saturating_add(1);
                }
            }
            Ok((digest.id, deleted_count))
        })?;

        self.notify_subscriptions_mutated();
        if deleted_digest_items > 0 {
            self.notify_library_mutated();
        }
        Ok(DeleteSubscriptionDigestResult {
            id: canonical_id,
            deleted_digest_items,
        })
    }

    /// Generate a digest immediately regardless of schedule or power state.
    pub fn run_subscription_digest_now(
        &self,
        input: RunSubscriptionDigestInput,
    ) -> Result<SubscriptionDigestRunResult> {
        if let Some(hours) = input.lookback_hours {
            if !(1..=336).contains(&hours) {
                return Err(IwError::validation(
                    "lookbackHours",
                    "lookbackHours must be between 1 and 336",
                ));
            }
        }
        let res = run_subscription_digest_once(
            &self.db_handle(),
            self.chunker(),
            self.secrets(),
            &self.runtime_locale_atomic(),
            self.digest_chat_override(),
            &input.digest_id,
            SubscriptionRunTrigger::Manual,
            input.lookback_hours,
            Utc::now(),
        )?;
        if res.enqueued_jobs > 0 {
            self.notify_worker();
        }
        if res.digest_item_id.is_some() {
            self.notify_library_mutated();
        }
        self.notify_subscriptions_mutated();

        let run_dto = digest_run_to_dto(&res.run);
        let digest_dto = digest_record_to_dto(&res.digest, Some(&res.run));
        Ok(SubscriptionDigestRunResult {
            digest: digest_dto,
            run: run_dto,
            digest_item_id: res.digest_item_id.map(|id| id.to_string()),
            enqueued_jobs: res.enqueued_jobs,
        })
    }

    /// List paginated execution history rows for one digest schedule.
    pub fn list_subscription_digest_runs(
        &self,
        input: ListSubscriptionDigestRunsInput,
    ) -> Result<Vec<SubscriptionDigestRunDto>> {
        let limit = input
            .limit
            .unwrap_or(20)
            .clamp(1, limits::MAX_DIGEST_RUNS_PER_DIGEST);
        let offset = input.offset.unwrap_or(0);
        let runs = self.db().snapshot(|conn| {
            if sub_store::get_subscription_digest(conn, &input.digest_id)?.is_none() {
                return Err(IwError::subscription_not_found(&input.digest_id));
            }
            sub_store::list_subscription_digest_runs(conn, &input.digest_id, limit, offset)
        })?;
        Ok(runs.iter().map(digest_run_to_dto).collect())
    }

    /// Helper invoked in [`crate::core::IwCore::start_worker`] to spin up [`SubscriptionService`].
    pub(crate) fn start_subscription_service(&self) -> Result<SubscriptionService> {
        SubscriptionService::start(
            self.db_handle(),
            self.objects().clone(),
            *self.chunker(),
            self.secrets_handle(),
            Arc::clone(self.subscription_transport()),
            Arc::clone(self.imap_transport()),
            self.worker_wakeup().clone(),
            Arc::clone(self.power_monitor()),
            self.library_mutated_hook(),
            self.runtime_locale_atomic(),
            self.digest_chat_override_slot(),
        )
    }
}

fn ensure_supported_kind(kind: SubscriptionKind) -> Result<()> {
    match kind {
        SubscriptionKind::RssAtom
        | SubscriptionKind::JsonFeed
        | SubscriptionKind::EmailImap
        | SubscriptionKind::WebPage
        | SubscriptionKind::LocalMaildir => Ok(()),
    }
}

fn validate_and_serialize_config(
    kind: SubscriptionKind,
    feed_cfg: Option<SubscriptionFeedConfigDto>,
    email_cfg: Option<SubscriptionEmailConfigDto>,
    web_page_cfg: Option<SubscriptionWebPageConfigDto>,
    local_maildir_cfg: Option<SubscriptionLocalMaildirConfigDto>,
) -> Result<(String, Value)> {
    match kind {
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
            if email_cfg.is_some() || web_page_cfg.is_some() || local_maildir_cfg.is_some() {
                return Err(IwError::validation(
                    "config",
                    "feed subscriptions must use `config` rather than protocol-specific configs",
                ));
            }
            let Some(dto) = feed_cfg else {
                return Err(IwError::validation(
                    "config",
                    "feed subscriptions require `config`",
                ));
            };
            let mut domain_cfg: FeedSubscriptionConfig = dto.into();
            domain_cfg.validate()?;
            let val = serde_json::to_value(&domain_cfg)
                .map_err(|e| IwError::validation("config", format!("invalid feed config: {e}")))?;
            let json_str = serde_json::to_string(&domain_cfg)
                .map_err(|e| IwError::validation("config", format!("invalid feed config: {e}")))?;
            Ok((json_str, val))
        }
        SubscriptionKind::EmailImap => {
            if feed_cfg.is_some() || web_page_cfg.is_some() || local_maildir_cfg.is_some() {
                return Err(IwError::validation(
                    "emailConfig",
                    "email_imap subscriptions must use `emailConfig`",
                ));
            }
            let Some(dto) = email_cfg else {
                return Err(IwError::validation(
                    "emailConfig",
                    "email_imap subscriptions require `emailConfig`",
                ));
            };
            let mut domain_cfg: EmailImapConfig = dto.into();
            domain_cfg.validate()?;
            let val = serde_json::to_value(&domain_cfg).map_err(|e| {
                IwError::validation("emailConfig", format!("invalid email config: {e}"))
            })?;
            let json_str = serde_json::to_string(&domain_cfg).map_err(|e| {
                IwError::validation("emailConfig", format!("invalid email config: {e}"))
            })?;
            Ok((json_str, val))
        }
        SubscriptionKind::WebPage => {
            if feed_cfg.is_some() || email_cfg.is_some() || local_maildir_cfg.is_some() {
                return Err(IwError::validation(
                    "webPageConfig",
                    "web_page subscriptions must use `webPageConfig`",
                ));
            }
            let Some(dto) = web_page_cfg else {
                return Err(IwError::validation(
                    "webPageConfig",
                    "web_page subscriptions require `webPageConfig`",
                ));
            };
            let mut domain_cfg: WebPageSubscriptionConfig = dto.into();
            domain_cfg.validate()?;
            let val = serde_json::to_value(&domain_cfg).map_err(|e| {
                IwError::validation("webPageConfig", format!("invalid web_page config: {e}"))
            })?;
            let json_str = serde_json::to_string(&domain_cfg).map_err(|e| {
                IwError::validation("webPageConfig", format!("invalid web_page config: {e}"))
            })?;
            Ok((json_str, val))
        }
        SubscriptionKind::LocalMaildir => {
            if feed_cfg.is_some() || email_cfg.is_some() || web_page_cfg.is_some() {
                return Err(IwError::validation(
                    "localMaildirConfig",
                    "local_maildir subscriptions must use `localMaildirConfig`",
                ));
            }
            let Some(dto) = local_maildir_cfg else {
                return Err(IwError::validation(
                    "localMaildirConfig",
                    "local_maildir subscriptions require `localMaildirConfig`",
                ));
            };
            let mut domain_cfg: LocalMaildirConfig = dto.into();
            domain_cfg.validate()?;
            let val = serde_json::to_value(&domain_cfg).map_err(|e| {
                IwError::validation(
                    "localMaildirConfig",
                    format!("invalid local_maildir config: {e}"),
                )
            })?;
            let json_str = serde_json::to_string(&domain_cfg).map_err(|e| {
                IwError::validation(
                    "localMaildirConfig",
                    format!("invalid local_maildir config: {e}"),
                )
            })?;
            Ok((json_str, val))
        }
    }
}

fn convert_credential(
    kind: SubscriptionKind,
    input: Option<SubscriptionCredentialInput>,
) -> Result<Option<SubscriptionCredential>> {
    let Some(raw) = input else {
        return Ok(None);
    };
    let cred: SubscriptionCredential = raw.into();
    cred.validate_for_kind(kind)?;
    Ok(Some(cred))
}

fn normalize_subscription_name(raw: &str) -> Result<String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return Err(IwError::validation(
            "name",
            "subscription name must not be empty",
        ));
    }
    if cleaned.chars().count() > limits::MAX_SUBSCRIPTION_NAME_LENGTH {
        return Err(IwError::validation(
            "name",
            format!(
                "subscription name must be at most {} characters",
                limits::MAX_SUBSCRIPTION_NAME_LENGTH
            ),
        ));
    }
    Ok(cleaned)
}

fn validate_poll_interval(sec: u32) -> Result<u32> {
    if !(limits::MIN_SUBSCRIPTION_POLL_SEC..=MAX_POLL_SEC).contains(&sec) {
        return Err(IwError::validation(
            "pollIntervalSec",
            format!(
                "pollIntervalSec must be between {} and {}",
                limits::MIN_SUBSCRIPTION_POLL_SEC,
                MAX_POLL_SEC
            ),
        ));
    }
    Ok(sec)
}

fn validate_max_items(count: u32) -> Result<u32> {
    if count == 0 || count > limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC {
        return Err(IwError::validation(
            "maxItemsPerSync",
            format!(
                "maxItemsPerSync must be between 1 and {}",
                limits::MAX_SUBSCRIPTION_ITEMS_PER_SYNC
            ),
        ));
    }
    Ok(count)
}

fn normalize_opt_category(raw: Option<&str>) -> Result<Option<String>> {
    normalize_category(raw)
}

fn normalize_subscription_tags(raw: &[String]) -> Result<Vec<String>> {
    let mut cleaned = Vec::new();
    for entry in raw {
        if entry.contains('\0') {
            return Err(IwError::validation(
                "defaultTags",
                "tag must not contain NUL bytes",
            ));
        }
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.chars().count() > limits::MAX_TAG_LENGTH {
            return Err(IwError::validation(
                "defaultTags",
                format!(
                    "each tag must be at most {} characters",
                    limits::MAX_TAG_LENGTH
                ),
            ));
        }
        if !cleaned
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(trimmed))
        {
            if cleaned.len() >= limits::MAX_TAGS {
                return Err(IwError::validation(
                    "defaultTags",
                    format!("at most {} default tags are allowed", limits::MAX_TAGS),
                ));
            }
            cleaned.push(trimmed.to_owned());
        }
    }
    Ok(cleaned)
}

fn record_to_dto(
    rec: &sub_store::SubscriptionRecord,
    ingested_count: u64,
    latest_run: Option<&sub_store::SubscriptionRunRecord>,
    credential_configured: bool,
) -> Result<SubscriptionDto> {
    let val: Value = serde_json::from_str(&rec.config_json)
        .map_err(|e| IwError::validation("config", format!("corrupt subscription config: {e}")))?;
    let (config, email_config, web_page_config, local_maildir_config) = match rec.kind {
        SubscriptionKind::EmailImap => {
            let cfg = EmailImapConfig::from_value(&val)?;
            (
                None,
                Some(SubscriptionEmailConfigDto::from(cfg)),
                None,
                None,
            )
        }
        SubscriptionKind::WebPage => {
            let cfg = WebPageSubscriptionConfig::from_value(&val)?;
            (
                None,
                None,
                Some(SubscriptionWebPageConfigDto::from(cfg)),
                None,
            )
        }
        SubscriptionKind::LocalMaildir => {
            let cfg = LocalMaildirConfig::from_value(&val)?;
            (
                None,
                None,
                None,
                Some(SubscriptionLocalMaildirConfigDto::from(cfg)),
            )
        }
        SubscriptionKind::RssAtom | SubscriptionKind::JsonFeed => {
            let cfg = FeedSubscriptionConfig::from_value(&val)?;
            (Some(SubscriptionFeedConfigDto::from(cfg)), None, None, None)
        }
    };
    Ok(SubscriptionDto {
        id: rec.id.clone(),
        kind: rec.kind,
        name: rec.name.clone(),
        enabled: rec.enabled,
        status: rec.status,
        config,
        email_config,
        web_page_config,
        local_maildir_config,
        credential_configured,
        poll_interval_sec: rec.poll_interval_sec,
        security_level: rec.security_level,
        cloud_policy: rec.cloud_policy,
        default_category: rec.default_category.clone(),
        default_tags: rec.default_tags.clone(),
        auto_pipeline_mode: rec.auto_pipeline_mode,
        max_items_per_sync: rec.max_items_per_sync,
        ingested_count: u32::try_from(ingested_count).unwrap_or(u32::MAX),
        last_synced_at: rec.last_synced_at.map(|dt| dt.to_rfc3339()),
        next_sync_at: rec.next_sync_at.map(|dt| dt.to_rfc3339()),
        consecutive_failures: rec.consecutive_failures,
        backoff_until: rec.backoff_until.map(|dt| dt.to_rfc3339()),
        last_error_code: rec.last_error_code.clone(),
        last_error_message: rec.last_error_message.clone(),
        latest_run: latest_run.map(run_to_dto),
        created_at: rec.created_at.to_rfc3339(),
        updated_at: rec.updated_at.to_rfc3339(),
    })
}

fn run_to_dto(run: &sub_store::SubscriptionRunRecord) -> SubscriptionRunDto {
    SubscriptionRunDto {
        id: run.id.clone(),
        subscription_id: run.subscription_id.clone(),
        trigger: run.trigger,
        status: run.status,
        fetched_count: run.fetched_count,
        ingested_count: run.ingested_count,
        deduped_count: run.deduped_count,
        filtered_count: run.filtered_count,
        error_code: run.error_code.clone(),
        error_message: run.error_message.clone(),
        started_at: run.started_at.to_rfc3339(),
        finished_at: run.finished_at.map(|dt| dt.to_rfc3339()),
        duration_ms: run
            .duration_ms
            .map(|ms| u32::try_from(ms.max(0)).unwrap_or(u32::MAX)),
    }
}

fn snapshot_to_runtime_status(snap: SubscriptionRuntimeSnapshot) -> SubscriptionRuntimeStatus {
    SubscriptionRuntimeStatus {
        running: snap.running,
        enabled: snap.enabled,
        paused_by_power: snap.paused_by_power,
        power_pause_reason: snap.power_pause_reason,
        active_syncs: snap.active_syncs,
        total_subscriptions: snap.total_subscriptions,
        enabled_subscriptions: snap.enabled_subscriptions,
        next_due_at: snap.next_due_at.map(|dt| dt.to_rfc3339()),
    }
}

fn normalize_digest_name(raw: &str) -> Result<String> {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return Err(IwError::validation("name", "digest name must not be empty"));
    }
    if cleaned.chars().count() > limits::MAX_DIGEST_NAME_LENGTH {
        return Err(IwError::validation(
            "name",
            format!(
                "digest name must be at most {} characters",
                limits::MAX_DIGEST_NAME_LENGTH
            ),
        ));
    }
    Ok(cleaned)
}

fn validate_digest_scope_in_conn(
    conn: &inflow_storage::db::Connection,
    kind: SubscriptionDigestScopeKind,
    sub_ids: &[String],
    scope_value: Option<&str>,
) -> Result<(Vec<String>, Option<String>)> {
    match kind {
        SubscriptionDigestScopeKind::All => Ok((Vec::new(), None)),
        SubscriptionDigestScopeKind::Subscriptions => {
            let mut normalized = Vec::new();
            for raw_id in sub_ids {
                let canonical = Uuid::parse_str(raw_id.trim())
                    .map(|u| u.hyphenated().to_string())
                    .map_err(|_| {
                        IwError::validation(
                            "scopeSubscriptionIds",
                            format!("invalid subscription id `{raw_id}`"),
                        )
                    })?;
                if !normalized.contains(&canonical) {
                    if sub_store::get_subscription(conn, &canonical)?.is_none() {
                        return Err(IwError::subscription_not_found(&canonical));
                    }
                    normalized.push(canonical);
                }
            }
            if normalized.is_empty() {
                return Err(IwError::validation(
                    "scopeSubscriptionIds",
                    "subscriptions digest scope requires at least one subscription",
                ));
            }
            if normalized.len() > limits::MAX_DIGEST_SCOPE_SUBSCRIPTIONS {
                return Err(IwError::validation(
                    "scopeSubscriptionIds",
                    format!(
                        "scopeSubscriptionIds may contain at most {} subscriptions",
                        limits::MAX_DIGEST_SCOPE_SUBSCRIPTIONS
                    ),
                ));
            }
            Ok((normalized, None))
        }
        SubscriptionDigestScopeKind::Category => {
            let trimmed = scope_value.map(str::trim).unwrap_or_default();
            if trimmed.is_empty() {
                return Err(IwError::validation(
                    "scopeValue",
                    "category digest scope requires a category name",
                ));
            }
            let normalized = normalize_category(Some(trimmed))?.ok_or_else(|| {
                IwError::validation("scopeValue", "category digest scope must not be blank")
            })?;
            Ok((Vec::new(), Some(normalized)))
        }
        SubscriptionDigestScopeKind::Tag => {
            let trimmed = scope_value.map(str::trim).unwrap_or_default();
            if trimmed.is_empty() {
                return Err(IwError::validation(
                    "scopeValue",
                    "tag digest scope requires a tag name",
                ));
            }
            if trimmed.chars().count() > limits::MAX_TAG_LENGTH {
                return Err(IwError::validation(
                    "scopeValue",
                    format!(
                        "tag scope value must be at most {} characters",
                        limits::MAX_TAG_LENGTH
                    ),
                ));
            }
            Ok((Vec::new(), Some(trimmed.to_owned())))
        }
    }
}

fn validate_schedule_hour(hour: u8) -> Result<u8> {
    if hour > 23 {
        return Err(IwError::validation(
            "scheduleHour",
            "scheduleHour must be between 0 and 23",
        ));
    }
    Ok(hour)
}

fn validate_schedule_minute(minute: u8) -> Result<u8> {
    if minute > 59 {
        return Err(IwError::validation(
            "scheduleMinute",
            "scheduleMinute must be between 0 and 59",
        ));
    }
    Ok(minute)
}

fn validate_schedule_weekday(weekday: u8) -> Result<u8> {
    if !(1..=7).contains(&weekday) {
        return Err(IwError::validation(
            "scheduleWeekday",
            "scheduleWeekday must be between 1 and 7",
        ));
    }
    Ok(weekday)
}

fn validate_tz_offset(minutes: i32) -> Result<i32> {
    if !(-720..=840).contains(&minutes) {
        return Err(IwError::validation(
            "tzOffsetMinutes",
            "tzOffsetMinutes must be between -720 and 840",
        ));
    }
    Ok(minutes)
}

fn validate_digest_max_items(count: u32) -> Result<u32> {
    if count == 0 || count > limits::MAX_DIGEST_SOURCE_ITEMS {
        return Err(IwError::validation(
            "maxSourceItems",
            format!(
                "maxSourceItems must be between 1 and {}",
                limits::MAX_DIGEST_SOURCE_ITEMS
            ),
        ));
    }
    Ok(count)
}

fn normalize_digest_custom_prompt(raw: Option<&str>) -> Result<Option<String>> {
    let Some(text) = raw else {
        return Ok(None);
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > limits::MAX_DIGEST_CUSTOM_PROMPT_CHARS {
        return Err(IwError::validation(
            "customPrompt",
            format!(
                "customPrompt must be at most {} characters",
                limits::MAX_DIGEST_CUSTOM_PROMPT_CHARS
            ),
        ));
    }
    Ok(Some(trimmed.to_owned()))
}

fn digest_run_to_dto(run: &sub_store::SubscriptionDigestRunRecord) -> SubscriptionDigestRunDto {
    SubscriptionDigestRunDto {
        id: run.id.clone(),
        digest_id: run.digest_id.clone(),
        trigger: run.trigger,
        status: run.status,
        generation_mode: run.generation_mode,
        window_start_at: run.window_start_at.to_rfc3339(),
        window_end_at: run.window_end_at.to_rfc3339(),
        source_item_count: run.source_item_count,
        cited_item_count: run.cited_item_count,
        excluded_private_count: run.excluded_private_count,
        digest_item_id: run.digest_item_id.map(|id| id.to_string()),
        model_id: run.model_id.clone(),
        error_code: run.error_code.clone(),
        error_message: run.error_message.clone(),
        started_at: run.started_at.to_rfc3339(),
        finished_at: run.finished_at.map(|dt| dt.to_rfc3339()),
        duration_ms: run
            .duration_ms
            .map(|ms| u32::try_from(ms.max(0)).unwrap_or(u32::MAX)),
    }
}

fn digest_record_to_dto(
    rec: &sub_store::SubscriptionDigestRecord,
    latest_run: Option<&sub_store::SubscriptionDigestRunRecord>,
) -> SubscriptionDigestDto {
    SubscriptionDigestDto {
        id: rec.id.clone(),
        name: rec.name.clone(),
        enabled: rec.enabled,
        scope_kind: rec.scope_kind,
        scope_subscription_ids: rec.scope_subscription_ids.clone(),
        scope_value: rec.scope_value.clone(),
        cadence: rec.cadence,
        schedule_hour: rec.schedule_hour,
        schedule_minute: rec.schedule_minute,
        schedule_weekday: rec.schedule_weekday,
        tz_offset_minutes: rec.tz_offset_minutes,
        max_source_items: rec.max_source_items,
        skip_when_empty: rec.skip_when_empty,
        custom_prompt: rec.custom_prompt.clone(),
        security_level: rec.security_level,
        cloud_policy: rec.cloud_policy,
        output_category: rec.output_category.clone(),
        output_tags: rec.output_tags.clone(),
        last_run_at: rec.last_run_at.map(|dt| dt.to_rfc3339()),
        last_window_end_at: rec.last_window_end_at.map(|dt| dt.to_rfc3339()),
        next_run_at: rec.next_run_at.map(|dt| dt.to_rfc3339()),
        last_digest_item_id: rec.last_digest_item_id.map(|id| id.to_string()),
        last_error_code: rec.last_error_code.clone(),
        last_error_message: rec.last_error_message.clone(),
        latest_run: latest_run.map(digest_run_to_dto),
        created_at: rec.created_at.to_rfc3339(),
        updated_at: rec.updated_at.to_rfc3339(),
    }
}
