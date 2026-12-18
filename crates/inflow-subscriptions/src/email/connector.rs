//! Strictly read-only [`EmailImapConnector`] implementing [`SubscriptionConnector`].

use std::sync::Arc;

use chrono::Utc;
use inflow_domain::enums::SubscriptionKind;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::connector::{
    ConnectionProbeResult, FetchBatchOutcome, FetchedEntry, SubscriptionConnector,
    SubscriptionCredential, SyncCursor, SyncFetchOptions,
};
use crate::email::config::{EmailImapConfig, EmailMailboxCursor};
use crate::email::imap_wire::{
    ImapConnectRequest, ImapOpError, ImapSession, ImapTransport, MAX_EMAIL_BATCH_BYTES,
    UID_FETCH_CHUNK_SIZE,
};
use crate::email::mime::{parse_raw_email, MAX_EMAIL_RAW_BYTES};
use crate::email::utf7::encode_mailbox_name;

/// Connects to an IMAP4rev1 mailbox using read-only `EXAMINE` + `BODY.PEEK[]`
/// with independent per-mailbox `UIDVALIDITY` / `lastUid` cursors.
pub struct EmailImapConnector {
    transport: Arc<dyn ImapTransport>,
}

impl EmailImapConnector {
    #[must_use]
    pub fn new(transport: Arc<dyn ImapTransport>) -> Self {
        Self { transport }
    }

    fn require_imap_credentials(
        credential: Option<&SubscriptionCredential>,
    ) -> Result<(&str, &str)> {
        let Some(cred) = credential else {
            return Err(IwError::new(
                ErrorCode::SubscriptionAuthError,
                "IMAP credentials are missing; provide username and app password",
            ));
        };
        cred.validate_for_kind(SubscriptionKind::EmailImap)?;
        match cred {
            SubscriptionCredential::ImapPassword { username, password } => {
                Ok((username.trim(), password.as_str()))
            }
            _ => Err(IwError::validation(
                "credential",
                "email_imap requires imap_password credentials",
            )),
        }
    }
}

impl SubscriptionConnector for EmailImapConnector {
    fn kind(&self) -> SubscriptionKind {
        SubscriptionKind::EmailImap
    }

    fn test_connection(
        &self,
        config_json: &Value,
        credential: Option<&SubscriptionCredential>,
    ) -> Result<ConnectionProbeResult> {
        let config = EmailImapConfig::from_value(config_json)?;
        let (username, password) = Self::require_imap_credentials(credential)?;
        let req = ImapConnectRequest {
            host: config.host.clone(),
            port: config.port,
            security: config.security,
            network_policy: config.network_policy(),
        };

        let mut session = ImapSession::connect_with(self.transport.as_ref(), &req)?;
        if let Err(err) = session.login(username, password) {
            return Err(match err {
                ImapOpError::AuthFailed => IwError::new(
                    ErrorCode::SubscriptionAuthError,
                    "IMAP authentication rejected by mail server",
                ),
                ImapOpError::Other(e) => e,
            });
        }
        if config.should_send_imap_id() {
            session.send_client_id()?;
        }

        let mailboxes = session.list_mailboxes()?;
        let primary_box = config
            .mailboxes
            .first()
            .map(String::as_str)
            .unwrap_or("INBOX");
        let examine = session.examine_mailbox(&encode_mailbox_name(primary_box))?;
        session.logout();

        Ok(ConnectionProbeResult {
            ok: true,
            resolved_title: Some(username.to_owned()),
            resolved_kind: SubscriptionKind::EmailImap,
            sample_count: examine.exists,
            mailboxes,
        })
    }

    fn fetch_incremental(
        &self,
        config_json: &Value,
        cursor: &SyncCursor,
        credential: Option<&SubscriptionCredential>,
        options: &SyncFetchOptions,
    ) -> Result<FetchBatchOutcome> {
        let config = EmailImapConfig::from_value(config_json)?;
        let (username, password) = match Self::require_imap_credentials(credential) {
            Ok(pair) => pair,
            Err(_) => return Ok(FetchBatchOutcome::AuthFailed { status: 401 }),
        };

        let req = ImapConnectRequest {
            host: config.host.clone(),
            port: config.port,
            security: config.security,
            network_policy: config.network_policy(),
        };
        let mut session = ImapSession::connect_with(self.transport.as_ref(), &req)?;
        match session.login(username, password) {
            Ok(()) => {}
            Err(ImapOpError::AuthFailed) => {
                session.logout();
                return Ok(FetchBatchOutcome::AuthFailed { status: 401 });
            }
            Err(ImapOpError::Other(err)) => return Err(err),
        }
        if config.should_send_imap_id() {
            session.send_client_id()?;
        }

        let prev_cursor = cursor.as_email();
        let mut next_cursor = prev_cursor.clone();
        let mut remaining_budget = options.batch_limit.max(1) as usize;
        let max_batch_bytes = options
            .max_batch_bytes
            .unwrap_or(MAX_EMAIL_BATCH_BYTES)
            .max(1);
        let mut batch_raw_bytes: usize = 0;
        let mut batch_retained_bytes: usize = 0;
        let mut byte_budget_exhausted = false;
        let mut has_more = false;
        let mut entries: Vec<FetchedEntry> = Vec::new();
        let now = Utc::now();

        for mailbox in &config.mailboxes {
            if remaining_budget == 0 || (!entries.is_empty() && byte_budget_exhausted) {
                has_more = true;
                break;
            }

            let encoded_box = encode_mailbox_name(mailbox);
            let examine = session.examine_mailbox(&encoded_box)?;
            let prev_box_cursor = prev_cursor.mailboxes.get(mailbox).copied();
            let mailbox_frontier = if let Some(uid_next) = examine.uid_next {
                uid_next.saturating_sub(1)
            } else if examine.exists > 0 {
                session.fetch_highest_uid()?.unwrap_or(0)
            } else {
                0
            };
            let upper_uid_hint = if examine.exists == 0 {
                Some(0)
            } else if mailbox_frontier > 0 {
                Some(mailbox_frontier)
            } else {
                None
            };

            let (mut pending_uids, is_mailbox_initial, is_uidvalidity_reset, fallback_frontier) =
                match prev_box_cursor {
                    None => {
                        let since = ImapSession::lookback_since(now, config.lookback_days);
                        let uids = if examine.exists == 0 {
                            Vec::new()
                        } else {
                            session.uid_search_since_windowed(
                                since,
                                upper_uid_hint,
                                Some(remaining_budget.max(1)),
                                true,
                            )?
                        };
                        let frontier = mailbox_frontier.max(uids.last().copied().unwrap_or(0));
                        (uids, true, false, frontier)
                    }
                    Some(prev_box) if prev_box.uid_validity == examine.uid_validity => {
                        let start_uid = prev_box.last_uid.saturating_add(1);
                        let mut uids: Vec<u32> = if examine.exists == 0 {
                            Vec::new()
                        } else {
                            session
                                .uid_search_from_windowed(
                                    start_uid,
                                    upper_uid_hint,
                                    remaining_budget.saturating_add(1),
                                )?
                                .into_iter()
                                .filter(|&uid| uid > prev_box.last_uid)
                                .collect()
                        };
                        uids.sort_unstable();
                        (uids, false, false, prev_box.last_uid)
                    }
                    Some(_) => {
                        // Server reassigned UIDVALIDITY: re-query the lookback window forward;
                        // L1 `Message-ID` ledger deduplicates already-ingested emails.
                        let since = ImapSession::lookback_since(now, config.lookback_days);
                        let uids = if examine.exists == 0 {
                            Vec::new()
                        } else {
                            session.uid_search_since_windowed(
                                since,
                                upper_uid_hint,
                                Some(remaining_budget.saturating_add(1)),
                                false,
                            )?
                        };
                        let frontier = mailbox_frontier.max(uids.last().copied().unwrap_or(0));
                        (uids, false, true, frontier)
                    }
                };

            if pending_uids.is_empty() {
                next_cursor.mailboxes.insert(
                    mailbox.clone(),
                    EmailMailboxCursor {
                        uid_validity: examine.uid_validity,
                        last_uid: fallback_frontier,
                    },
                );
                continue;
            }

            let is_cold_start = is_mailbox_initial || options.is_initial_sync;
            let (selected_uids, mut box_has_more): (Vec<u32>, bool) = if is_cold_start {
                // Cold-start mailbox sync takes the NEWEST messages within budget and
                // records the full `UIDNEXT - 1` frontier so older history is not pulled later.
                let skip = pending_uids.len().saturating_sub(remaining_budget);
                (pending_uids.split_off(skip), false)
            } else {
                // Incremental / UIDVALIDITY-reset advances strictly oldest-first and sets
                // `has_more` whenever unseen UIDs exceed `remaining_budget`.
                let take = pending_uids.len().min(remaining_budget);
                let more = pending_uids.len() > take;
                (pending_uids.drain(..take).collect(), more)
            };

            let mut fetched_count: usize = 0;
            let mut max_processed_uid: Option<u32> = None;

            if is_cold_start {
                // Fetch newest-first in bounded chunks so hitting `max_batch_bytes`
                // retains the newest messages instead of saturating memory on large ones.
                let mut end = selected_uids.len();
                let mut cold_items: Vec<(u32, FetchedEntry)> = Vec::new();
                while end > 0 {
                    if (!entries.is_empty() || !cold_items.is_empty())
                        && (batch_raw_bytes >= max_batch_bytes
                            || batch_retained_bytes >= max_batch_bytes)
                    {
                        byte_budget_exhausted = true;
                        break;
                    }
                    let remaining_raw = max_batch_bytes.saturating_sub(batch_raw_bytes);
                    let remaining_ret = max_batch_bytes.saturating_sub(batch_retained_bytes);
                    let chunk_len = if remaining_raw < MAX_EMAIL_RAW_BYTES
                        || remaining_ret < MAX_EMAIL_RAW_BYTES
                    {
                        1
                    } else {
                        UID_FETCH_CHUNK_SIZE
                    };
                    let start = end.saturating_sub(chunk_len);
                    let chunk = &selected_uids[start..end];
                    session.uid_fetch_chunk_streaming(chunk, |msg| {
                        batch_raw_bytes = batch_raw_bytes.saturating_add(msg.raw_bytes.len());
                        let msg_uid = msg.uid;
                        let parsed = parse_raw_email(
                            &msg.raw_bytes,
                            msg.internal_date,
                            mailbox,
                            msg_uid,
                            &config,
                        )?;
                        drop(msg);
                        let entry = parsed.into_fetched_entry();
                        batch_retained_bytes =
                            batch_retained_bytes.saturating_add(entry_retained_bytes(&entry));
                        cold_items.push((msg_uid, entry));
                        Ok(())
                    })?;
                    fetched_count = fetched_count.saturating_add(chunk.len());
                    end = start;
                }
                // Preserve chronological oldest-to-newest UID order across chunks.
                cold_items.sort_by_key(|(uid, _)| *uid);
                entries.extend(cold_items.into_iter().map(|(_, entry)| entry));
            } else {
                let mut start = 0usize;
                while start < selected_uids.len() {
                    if !entries.is_empty()
                        && (batch_raw_bytes >= max_batch_bytes
                            || batch_retained_bytes >= max_batch_bytes)
                    {
                        byte_budget_exhausted = true;
                        box_has_more = true;
                        break;
                    }
                    let remaining_raw = max_batch_bytes.saturating_sub(batch_raw_bytes);
                    let remaining_ret = max_batch_bytes.saturating_sub(batch_retained_bytes);
                    let chunk_len = if remaining_raw < MAX_EMAIL_RAW_BYTES
                        || remaining_ret < MAX_EMAIL_RAW_BYTES
                    {
                        1
                    } else {
                        UID_FETCH_CHUNK_SIZE
                    };
                    let end = start.saturating_add(chunk_len).min(selected_uids.len());
                    let chunk = &selected_uids[start..end];
                    session.uid_fetch_chunk_streaming(chunk, |msg| {
                        batch_raw_bytes = batch_raw_bytes.saturating_add(msg.raw_bytes.len());
                        let msg_uid = msg.uid;
                        let parsed = parse_raw_email(
                            &msg.raw_bytes,
                            msg.internal_date,
                            mailbox,
                            msg_uid,
                            &config,
                        )?;
                        drop(msg);
                        let entry = parsed.into_fetched_entry();
                        batch_retained_bytes =
                            batch_retained_bytes.saturating_add(entry_retained_bytes(&entry));
                        max_processed_uid =
                            Some(max_processed_uid.map_or(msg_uid, |prev| prev.max(msg_uid)));
                        entries.push(entry);
                        Ok(())
                    })?;
                    if let Some(&chunk_last) = chunk.last() {
                        max_processed_uid =
                            Some(max_processed_uid.map_or(chunk_last, |prev| prev.max(chunk_last)));
                    }
                    fetched_count = fetched_count.saturating_add(chunk.len());
                    start = end;
                }
            }

            let next_last_uid = if is_cold_start {
                fallback_frontier
            } else if box_has_more {
                has_more = true;
                max_processed_uid.unwrap_or(fallback_frontier)
            } else if is_uidvalidity_reset {
                fallback_frontier.max(max_processed_uid.unwrap_or(0))
            } else {
                max_processed_uid.unwrap_or(fallback_frontier)
            };

            next_cursor.mailboxes.insert(
                mailbox.clone(),
                EmailMailboxCursor {
                    uid_validity: examine.uid_validity,
                    last_uid: next_last_uid,
                },
            );

            remaining_budget = remaining_budget.saturating_sub(fetched_count);
        }

        session.logout();

        Ok(FetchBatchOutcome::Entries {
            entries,
            candidate_cursor: SyncCursor::from_email(&next_cursor),
            permanent_redirect_url: None,
            has_more,
        })
    }
}

fn entry_retained_bytes(entry: &FetchedEntry) -> usize {
    entry.title.len()
        + entry.body_markdown.len()
        + entry.summary.as_ref().map_or(0, String::len)
        + entry
            .attachments
            .iter()
            .map(|att| att.bytes.len())
            .sum::<usize>()
}
