//! Keyword filter evaluation and backlog-safe entry partitioning.

use std::collections::{HashMap, HashSet};

use chrono::DateTime;

use crate::connector::{FetchedEntry, SubscriptionFilterRules};
use crate::url::normalize_external_key;

/// Policy evaluated for each previously seen external entry during feed partitioning.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeenEntryState {
    /// Entry was already ingested, filtered, skipped, or deleted; skip it cleanly.
    Skip,
    /// `follow_item_updates` is active on an owned ingested entry with this previous
    /// `content_hash`: re-queue it whenever `entry.content_hash` differs.
    UpdateIfChanged(String),
}

/// Outcome of partitioning fetched entries against seen ledger keys and per-sync caps.
#[derive(Debug, Clone, Default)]
pub struct PendingPartition {
    /// Pending unseen entries selected for this sync pass (`<= max_items`).
    pub to_process: Vec<FetchedEntry>,
    /// Overflow unseen entries from an *initial* sync that must be recorded as
    /// `status = 'skipped_initial'` so cold-start history never floods the queue.
    pub skipped_initial: Vec<FetchedEntry>,
    /// For incremental syncs: `true` when more unseen entries remain above `max_items`,
    /// signaling that conditional HTTP cursors (`ETag` / `Last-Modified`) must NOT
    /// advance yet and a short follow-up sync should run.
    pub has_more: bool,
}

impl SubscriptionFilterRules {
    /// Returns `true` when the entry passes sender, List-Unsubscribe, and keyword rules.
    #[must_use]
    pub fn matches_entry(&self, title: &str, body_markdown: &str, author: Option<&str>) -> bool {
        self.matches_entry_with_meta(title, body_markdown, author, false)
    }

    /// Evaluate filter rules including protocol metadata (such as email `List-Unsubscribe`).
    #[must_use]
    pub fn matches_entry_with_meta(
        &self,
        title: &str,
        body_markdown: &str,
        author: Option<&str>,
        has_list_unsubscribe: bool,
    ) -> bool {
        if self.require_list_unsubscribe && !has_list_unsubscribe {
            return false;
        }
        let sender_addrs = author.map(extract_email_addrs).unwrap_or_default();
        if !self.blocked_senders.is_empty()
            && sender_addrs
                .iter()
                .any(|addr| addr_matches_any(addr, &self.blocked_senders))
        {
            return false;
        }
        if !self.allowed_senders.is_empty()
            && (sender_addrs.is_empty()
                || !sender_addrs
                    .iter()
                    .all(|addr| addr_matches_any(addr, &self.allowed_senders)))
        {
            return false;
        }
        let haystack = format!(
            "{}\n{}\n{}",
            title.to_lowercase(),
            body_markdown.to_lowercase(),
            author.unwrap_or("").to_lowercase()
        );
        if !self.include_keywords.is_empty()
            && !self
                .include_keywords
                .iter()
                .any(|kw| haystack.contains(&kw.to_lowercase()))
        {
            return false;
        }
        if self
            .exclude_keywords
            .iter()
            .any(|kw| haystack.contains(&kw.to_lowercase()))
        {
            return false;
        }
        true
    }
}

fn strip_rfc5322_quotes_and_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut in_quotes = false;
    let mut comment_depth: usize = 0;
    let mut escaped = false;

    for ch in raw.chars() {
        if escaped {
            escaped = false;
            out.push(' ');
            continue;
        }
        if ch == '\\' && (in_quotes || comment_depth > 0) {
            escaped = true;
            out.push(' ');
            continue;
        }
        if comment_depth > 0 {
            if ch == '(' {
                comment_depth = comment_depth.saturating_add(1);
            } else if ch == ')' {
                comment_depth -= 1;
            }
            out.push(' ');
            continue;
        }
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(' ');
            continue;
        }
        if in_quotes {
            out.push(' ');
            continue;
        }
        if ch == '(' {
            comment_depth = 1;
            out.push(' ');
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_valid_addr_spec(candidate: &str) -> bool {
    let Some((local, dom)) = candidate.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !dom.is_empty()
        && !dom.contains('@')
        && !dom.starts_with('.')
        && !dom.ends_with('.')
        && !candidate
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '<' | '>' | '"' | '(' | ')' | ',' | ';'))
}

/// Extract normalized RFC 5322 `addr-spec` email addresses strictly from structured
/// address syntax, ignoring forged display names and parenthesized comments.
#[must_use]
pub(crate) fn extract_email_addrs(raw: &str) -> Vec<String> {
    let stripped = strip_rfc5322_quotes_and_comments(raw);
    let mut addrs = Vec::new();
    for segment in stripped.split(',') {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        let candidate = if let (Some(start), Some(end)) = (seg.rfind('<'), seg.rfind('>')) {
            if start >= end {
                continue;
            }
            seg[start + 1..end].trim()
        } else if seg.contains('<') || seg.contains('>') {
            continue;
        } else {
            seg
        };
        let lower = candidate.to_ascii_lowercase();
        if is_valid_addr_spec(&lower) {
            addrs.push(lower);
        }
    }
    addrs
}

fn addr_matches_any(addr: &str, patterns: &[String]) -> bool {
    let Some((_, dom)) = addr.split_once('@') else {
        return false;
    };

    patterns.iter().any(|pattern| {
        let pat = pattern.trim().to_lowercase();
        if pat.is_empty() {
            return false;
        }
        if let Some(domain_pat) = pat.strip_prefix('@') {
            return !domain_pat.is_empty()
                && (dom == domain_pat || dom.ends_with(&format!(".{domain_pat}")));
        }
        if pat.contains('@') {
            return addr == pat;
        }
        dom == pat || dom.ends_with(&format!(".{pat}"))
    })
}

/// Filter unseen (or changed, when `UpdateIfChanged` is supplied) entries and enforce
/// backlog-safe capping:
/// * Entries in `Skip` or `UpdateIfChanged(same_hash)` are excluded first so backlog
///   cannot be starved by repeatedly seeing the same newest items.
/// * On `is_initial_sync = true`, sorts newest-first (`published_at DESC`) and
///   puts overflow past `max_items` into `skipped_initial` (`has_more = false`).
/// * On `is_initial_sync = false`, sorts oldest-first (`published_at ASC`),
///   selects at most `max_items`, leaves excess unseen for follow-up runs, and
///   sets `has_more = pending.len() > max_items`.
#[must_use]
pub fn partition_pending_entries(
    entries: Vec<FetchedEntry>,
    seen_keys: &HashSet<String>,
    is_initial_sync: bool,
    max_items: u32,
) -> PendingPartition {
    let seen_states: HashMap<String, SeenEntryState> = seen_keys
        .iter()
        .map(|k| (k.clone(), SeenEntryState::Skip))
        .collect();
    partition_pending_entries_with_updates(entries, &seen_states, is_initial_sync, max_items)
}

/// Filter entries against per-key [`SeenEntryState`] policies (supporting both
/// skip-only ledgers and `follow_item_updates` content-hash change detection).
#[must_use]
pub fn partition_pending_entries_with_updates(
    entries: Vec<FetchedEntry>,
    seen_states: &HashMap<String, SeenEntryState>,
    is_initial_sync: bool,
    max_items: u32,
) -> PendingPartition {
    let mut batch_seen: HashSet<String> = HashSet::new();
    let mut indexed: Vec<(usize, FetchedEntry)> = Vec::new();
    for (idx, entry) in entries.into_iter().enumerate() {
        let key = normalize_external_key(&entry.external_id);
        let should_process = match seen_states.get(&key) {
            None => true,
            Some(SeenEntryState::Skip) => false,
            Some(SeenEntryState::UpdateIfChanged(prev_hash)) => entry.content_hash != *prev_hash,
        };
        if !should_process || !batch_seen.insert(key) {
            continue;
        }
        indexed.push((idx, entry));
    }

    if indexed.is_empty() {
        return PendingPartition::default();
    }

    if is_initial_sync {
        // Newest first (larger published_at first; ties/missing preserve feed order `idx ASC`).
        indexed.sort_by(|(idx_a, a), (idx_b, b)| {
            cmp_opt_desc(a.published_at, b.published_at).then_with(|| idx_a.cmp(idx_b))
        });
        let cap = (max_items as usize).min(indexed.len());
        let mut iter = indexed.into_iter().map(|(_, entry)| entry);
        let to_process: Vec<FetchedEntry> = iter.by_ref().take(cap).collect();
        let skipped_initial: Vec<FetchedEntry> = iter.collect();
        PendingPartition {
            to_process,
            skipped_initial,
            has_more: false,
        }
    } else {
        // Oldest unseen first so incremental backlog drains strictly forward without drops.
        indexed.sort_by(|(idx_a, a), (idx_b, b)| {
            cmp_opt_asc(a.published_at, b.published_at).then_with(|| idx_b.cmp(idx_a))
        });
        let total = indexed.len();
        let cap = (max_items as usize).min(total);
        let has_more = total > cap;
        let to_process: Vec<FetchedEntry> = indexed
            .into_iter()
            .take(cap)
            .map(|(_, entry)| entry)
            .collect();
        PendingPartition {
            to_process,
            skipped_initial: Vec::new(),
            has_more,
        }
    }
}

fn cmp_opt_desc(
    a: Option<DateTime<chrono::Utc>>,
    b: Option<DateTime<chrono::Utc>>,
) -> std::cmp::Ordering {
    match (a, b) {
        (Some(ta), Some(tb)) => tb.cmp(&ta),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn cmp_opt_asc(
    a: Option<DateTime<chrono::Utc>>,
    b: Option<DateTime<chrono::Utc>>,
) -> std::cmp::Ordering {
    match (a, b) {
        (Some(ta), Some(tb)) => ta.cmp(&tb),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}
