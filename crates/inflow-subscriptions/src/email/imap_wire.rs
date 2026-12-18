//! Strictly read-only IMAP4rev1 wire client + injectable transport contract.
//!
//! Security & read-only invariants:
//! * NEVER emits mutating IMAP commands (`SELECT`, `STORE`, `EXPUNGE`, `DELETE`, `APPEND`).
//! * ONLY issues `CAPABILITY`, `ID`, `LOGIN`, `LIST "" "*"`, `EXAMINE`, `UID SEARCH`,
//!   `UID FETCH ... (UID INTERNALDATE BODY.PEEK[])`, and `LOGOUT`.
//! * Uses byte-accurate `{N}\r\n` literal framing capped at [`MAX_EMAIL_RAW_BYTES`] so
//!   embedded CRLF or parentheses in emails cannot desynchronize protocol parsing.

use std::io::{BufRead, BufReader, Read, Write};

use chrono::{DateTime, Datelike, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use inflow_domain::{ErrorCode, IwError, Result};

use crate::email::config::{ImapSecurity, MAX_EMAIL_LOOKBACK_DAYS};
use crate::email::mime::MAX_EMAIL_RAW_BYTES;
use crate::email::utf7::decode_mailbox_name;
use crate::transport::FetchNetworkPolicy;

const MAX_IMAP_LINE_BYTES: usize = 64 * 1024;
const MAX_SEARCH_LINE_BYTES: usize = 16 * 1024 * 1024;
const MAX_FETCH_RESPONSE_BYTES: usize = MAX_EMAIL_RAW_BYTES + 128 * 1024;
pub const UID_FETCH_CHUNK_SIZE: usize = 4;
pub const MAX_EMAIL_BATCH_BYTES: usize = 64 * 1024 * 1024;
pub const UID_SEARCH_WINDOW: u32 = 2_000;
const MAX_EMPTY_WINDOW_STRIDE: u32 = 65_536;

/// Abstract byte stream for IMAP4rev1 sessions (real `rustls`/`TcpStream` or test loopback).
pub trait ImapStream: Read + Write + Send {}
impl<T: Read + Write + Send> ImapStream for T {}

/// Connection parameters handed to [`ImapTransport::connect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImapConnectRequest {
    pub host: String,
    pub port: u16,
    pub security: ImapSecurity,
    pub network_policy: FetchNetworkPolicy,
}

/// Connected IMAP stream alongside whether the server greeting was already consumed (e.g. `STARTTLS`).
pub struct ImapConnectOutcome {
    pub stream: Box<dyn ImapStream>,
    pub greeting_consumed: bool,
}

/// Injectable network transport factory allowing `inflow-subscriptions` to remain free of TLS deps.
pub trait ImapTransport: Send + Sync {
    fn connect(&self, req: &ImapConnectRequest) -> Result<ImapConnectOutcome>;
}

/// Result returned by read-only IMAP `EXAMINE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ExamineInfo {
    pub uid_validity: u32,
    pub uid_next: Option<u32>,
    pub exists: u32,
}

/// Raw message envelope + RFC 2822 bytes returned by `UID FETCH ... (UID INTERNALDATE BODY.PEEK[])`.
#[derive(Debug, Clone)]
pub struct FetchedRawMessage {
    pub uid: u32,
    pub internal_date: Option<DateTime<Utc>>,
    pub raw_bytes: Vec<u8>,
}

/// Distinguish login rejection (`AuthRequired`) from transient protocol/network failures.
#[derive(Debug)]
pub enum ImapOpError {
    AuthFailed,
    Other(IwError),
}

impl From<IwError> for ImapOpError {
    fn from(value: IwError) -> Self {
        Self::Other(value)
    }
}

struct ImapFrame {
    header_line: String,
    literals: Vec<Vec<u8>>,
    suffix_lines: Vec<String>,
}

impl ImapFrame {
    fn first_literal(&self) -> Option<&[u8]> {
        self.literals.first().map(Vec::as_slice)
    }

    fn all_text_upper(&self) -> String {
        let mut combined = self.header_line.clone();
        for s in &self.suffix_lines {
            combined.push(' ');
            combined.push_str(s);
        }
        combined.to_ascii_uppercase()
    }
}

/// Strictly read-only IMAP4rev1 protocol client over an authenticated or pre-auth [`ImapStream`].
pub struct ImapSession {
    reader: BufReader<Box<dyn ImapStream>>,
    next_tag: u32,
    logged_out: bool,
}

impl ImapSession {
    /// Open an [`ImapSession`] from a newly connected [`ImapConnectOutcome`], reading the greeting
    /// unless [`ImapConnectOutcome::greeting_consumed`] is already true (e.g. post-`STARTTLS`).
    pub fn connect_with(transport: &dyn ImapTransport, req: &ImapConnectRequest) -> Result<Self> {
        let outcome = transport.connect(req)?;
        let mut session = Self {
            reader: BufReader::new(outcome.stream),
            next_tag: 1,
            logged_out: false,
        };
        if !outcome.greeting_consumed {
            let greeting = session.read_frame()?;
            let line = greeting.header_line.trim_start();
            if line.starts_with("* BYE") || line.starts_with("* BAD") {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "IMAP server rejected connection during greeting",
                ));
            }
            if !line.starts_with("* OK") && !line.starts_with("* PREAUTH") {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "unexpected IMAP server greeting",
                ));
            }
        }
        Ok(session)
    }

    fn alloc_tag(&mut self) -> String {
        let tag = format!("A{:04}", self.next_tag);
        self.next_tag = self.next_tag.saturating_add(1);
        tag
    }

    fn send_line(&mut self, line: &str) -> Result<()> {
        let stream = self.reader.get_mut();
        stream.write_all(line.as_bytes()).map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed writing IMAP command",
            )
        })?;
        stream.write_all(b"\r\n").map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed flushing IMAP newline",
            )
        })?;
        stream.flush().map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed flushing IMAP stream",
            )
        })?;
        Ok(())
    }

    fn read_command_responses(&mut self, tag: &str) -> Result<(String, Vec<ImapFrame>)> {
        let mut untagged = Vec::new();
        loop {
            let frame = self.read_frame()?;
            let trimmed = frame.header_line.trim_start();
            if let Some(rest) = trimmed.strip_prefix(tag) {
                if rest.is_empty() || rest.starts_with(' ') {
                    return Ok((frame.header_line, untagged));
                }
            }
            untagged.push(frame);
        }
    }

    fn read_frame(&mut self) -> Result<ImapFrame> {
        let first_line = read_crlf_line(&mut self.reader, MAX_IMAP_LINE_BYTES)?;
        self.read_frame_from_first_line(first_line)
    }

    fn read_frame_from_first_line(&mut self, first_line: String) -> Result<ImapFrame> {
        let mut literals = Vec::new();
        let mut suffix_lines = Vec::new();
        let mut total_bytes = first_line.len();
        let mut pending_lit = parse_trailing_literal_len(&first_line)?;

        while let Some(lit_len) = pending_lit.take() {
            total_bytes = total_bytes.saturating_add(lit_len);
            if lit_len > MAX_EMAIL_RAW_BYTES || total_bytes > MAX_FETCH_RESPONSE_BYTES {
                return Err(IwError::new(
                    ErrorCode::InputTooLarge,
                    "IMAP literal payload exceeds safe size cap",
                ));
            }
            let mut buf = vec![0u8; lit_len];
            self.reader.read_exact(&mut buf).map_err(|_| {
                IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "truncated IMAP literal payload",
                )
            })?;
            literals.push(buf);

            let next_line = read_crlf_line(&mut self.reader, MAX_IMAP_LINE_BYTES)?;
            total_bytes = total_bytes.saturating_add(next_line.len());
            if total_bytes > MAX_FETCH_RESPONSE_BYTES {
                return Err(IwError::new(
                    ErrorCode::InputTooLarge,
                    "IMAP response exceeds maximum allowed frame size",
                ));
            }
            pending_lit = parse_trailing_literal_len(&next_line)?;
            suffix_lines.push(next_line);
        }

        Ok(ImapFrame {
            header_line: first_line,
            literals,
            suffix_lines,
        })
    }

    /// Authenticate with RFC 3501 `LOGIN`. Maps server `NO` to [`ImapOpError::AuthFailed`].
    pub fn login(
        &mut self,
        username: &str,
        password: &str,
    ) -> std::result::Result<(), ImapOpError> {
        let tag = self.alloc_tag();
        if username.is_ascii() && password.is_ascii() {
            let cmd = format!(
                "{tag} LOGIN {} {}",
                quote_imap_string(username),
                quote_imap_string(password)
            );
            self.send_line(&cmd)?;
        } else {
            // Standard synchronizing IMAP literal avoids rejecting non-ASCII account passwords.
            let u_bytes = username.as_bytes();
            let p_bytes = password.as_bytes();
            self.send_line(&format!("{tag} LOGIN {{{}}}", u_bytes.len()))?;
            self.wait_continuation()?;
            self.reader
                .get_mut()
                .write_all(u_bytes)
                .and_then(|()| {
                    self.reader
                        .get_mut()
                        .write_all(format!(" {{{}}}\r\n", p_bytes.len()).as_bytes())
                })
                .and_then(|()| self.reader.get_mut().flush())
                .map_err(|_| {
                    IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "failed sending IMAP LOGIN username literal",
                    )
                })?;
            self.wait_continuation()?;
            self.reader
                .get_mut()
                .write_all(p_bytes)
                .and_then(|()| self.reader.get_mut().write_all(b"\r\n"))
                .and_then(|()| self.reader.get_mut().flush())
                .map_err(|_| {
                    IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "failed sending IMAP LOGIN password literal",
                    )
                })?;
        }

        let (status_line, _) = self.read_command_responses(&tag)?;
        match tag_outcome(&status_line, &tag) {
            Some("OK") => Ok(()),
            Some("NO") => Err(ImapOpError::AuthFailed),
            _ => Err(ImapOpError::Other(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "IMAP LOGIN failed with protocol error",
            ))),
        }
    }

    fn wait_continuation(&mut self) -> Result<()> {
        loop {
            let frame = self.read_frame()?;
            let trimmed = frame.header_line.trim_start();
            if trimmed.starts_with('+') {
                return Ok(());
            }
            if !trimmed.starts_with('*') {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "IMAP server rejected synchronizing literal continuation",
                ));
            }
        }
    }

    /// Send RFC 2971 IMAP `ID` (required by 163/126 before `EXAMINE`); ignores server `BAD`.
    pub fn send_client_id(&mut self) -> Result<()> {
        let tag = self.alloc_tag();
        let cmd = format!(
            r#"{tag} ID ("name" "inflow" "version" "{}" "vendor" "inflow")"#,
            env!("CARGO_PKG_VERSION")
        );
        self.send_line(&cmd)?;
        let (status_line, _) = self.read_command_responses(&tag)?;
        if matches!(
            tag_outcome(&status_line, &tag),
            Some("OK") | Some("BAD") | Some("NO")
        ) {
            Ok(())
        } else {
            Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "unexpected IMAP ID response",
            ))
        }
    }

    /// List selectable mailboxes via `LIST "" "*"`, decoding Modified UTF-7 and putting `INBOX` first.
    pub fn list_mailboxes(&mut self) -> Result<Vec<String>> {
        let tag = self.alloc_tag();
        self.send_line(&format!(r#"{tag} LIST "" "*""#))?;
        let (status_line, untagged) = self.read_command_responses(&tag)?;
        if tag_outcome(&status_line, &tag) != Some("OK") {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                "IMAP LIST command failed",
            ));
        }

        let mut mailboxes = Vec::new();
        for frame in untagged {
            let line = frame.header_line.trim();
            if !line.to_ascii_uppercase().starts_with("* LIST ") {
                continue;
            }
            let Some((attrs, raw_name)) = parse_list_response(line, frame.first_literal()) else {
                continue;
            };
            let upper_attrs = attrs.to_ascii_uppercase();
            if upper_attrs.contains("\\NOSELECT") || upper_attrs.contains("\\NONEXISTENT") {
                continue;
            }
            let decoded = decode_mailbox_name(&raw_name);
            let normalized = if decoded.eq_ignore_ascii_case("INBOX") {
                "INBOX".to_owned()
            } else {
                decoded
            };
            if !normalized.is_empty() && !mailboxes.contains(&normalized) {
                mailboxes.push(normalized);
            }
        }

        if let Some(pos) = mailboxes.iter().position(|m| m == "INBOX") {
            let inbox = mailboxes.remove(pos);
            mailboxes.insert(0, inbox);
        }
        Ok(mailboxes)
    }

    /// Open a mailbox strictly read-only via `EXAMINE` (NEVER `SELECT`).
    pub fn examine_mailbox(&mut self, encoded_mailbox: &str) -> Result<ExamineInfo> {
        let tag = self.alloc_tag();
        self.send_line(&format!(
            "{tag} EXAMINE {}",
            quote_imap_string(encoded_mailbox)
        ))?;
        let (status_line, untagged) = self.read_command_responses(&tag)?;
        if tag_outcome(&status_line, &tag) != Some("OK") {
            return Err(IwError::new(
                ErrorCode::SubscriptionSyncError,
                format!(
                    "IMAP EXAMINE failed for mailbox '{}'",
                    decode_mailbox_name(encoded_mailbox)
                ),
            ));
        }

        let mut info = ExamineInfo::default();
        for frame in untagged {
            let upper = frame.header_line.trim().to_ascii_uppercase();
            if let Some(uid_val) = extract_bracket_u32(&upper, "UIDVALIDITY") {
                info.uid_validity = uid_val;
            }
            if let Some(uid_next) = extract_bracket_u32(&upper, "UIDNEXT") {
                info.uid_next = Some(uid_next);
            }
            if let Some(exists) = extract_exists_count(&upper) {
                info.exists = exists;
            }
        }
        Ok(info)
    }

    /// Query the highest UID in the examined mailbox using read-only `FETCH * (UID)`.
    /// Used only as a frontier fallback when `EXAMINE` omits `UIDNEXT`.
    pub fn fetch_highest_uid(&mut self) -> Result<Option<u32>> {
        let tag = self.alloc_tag();
        self.send_line(&format!("{tag} FETCH * (UID)"))?;
        let (status_line, untagged) = self.read_command_responses(&tag)?;
        if tag_outcome(&status_line, &tag) != Some("OK") {
            return Ok(None);
        }
        let mut highest = None;
        for frame in untagged {
            if !frame.header_line.to_ascii_uppercase().contains(" FETCH ") {
                continue;
            }
            let text_upper = frame.all_text_upper();
            if let Some(uid) = extract_token_u32(&text_upper, "UID") {
                highest = Some(highest.map_or(uid, |prev: u32| prev.max(uid)));
            }
        }
        Ok(highest)
    }

    /// Query UIDs in the currently examined mailbox since `since` (`UID SEARCH SINCE DD-Mon-YYYY`).
    pub fn uid_search_since(&mut self, since: DateTime<Utc>) -> Result<Vec<u32>> {
        let tag = self.alloc_tag();
        let imap_date = format_imap_search_date(since.date_naive());
        self.send_line(&format!("{tag} UID SEARCH SINCE {imap_date}"))?;
        self.collect_uid_search_results(&tag)
    }

    /// Query UIDs from `start_uid` upward (`UID SEARCH UID <start_uid>:*`).
    pub fn uid_search_from(&mut self, start_uid: u32) -> Result<Vec<u32>> {
        let tag = self.alloc_tag();
        self.send_line(&format!("{tag} UID SEARCH UID {start_uid}:*"))?;
        self.collect_uid_search_results(&tag)
    }

    /// Query UIDs within closed range `lo..=hi` (`UID SEARCH UID <lo>:<hi>`).
    pub fn uid_search_range(&mut self, lo: u32, hi: u32) -> Result<Vec<u32>> {
        let tag = self.alloc_tag();
        self.send_line(&format!("{tag} UID SEARCH UID {lo}:{hi}"))?;
        Ok(self
            .collect_uid_search_results(&tag)?
            .into_iter()
            .filter(|&uid| (lo..=hi).contains(&uid))
            .collect())
    }

    /// Query UIDs within closed range `lo..=hi` matching `SINCE <date>`.
    pub fn uid_search_since_range(
        &mut self,
        since: DateTime<Utc>,
        lo: u32,
        hi: u32,
    ) -> Result<Vec<u32>> {
        let tag = self.alloc_tag();
        let imap_date = format_imap_search_date(since.date_naive());
        self.send_line(&format!("{tag} UID SEARCH UID {lo}:{hi} SINCE {imap_date}"))?;
        Ok(self
            .collect_uid_search_results(&tag)?
            .into_iter()
            .filter(|&uid| (lo..=hi).contains(&uid))
            .collect())
    }

    /// Page `UID SEARCH UID lo:hi` forward from `start_uid` up to `upper_uid` (inclusive),
    /// expanding empty windows adaptively and stopping once `stop_after` UIDs are collected.
    pub fn uid_search_from_windowed(
        &mut self,
        start_uid: u32,
        upper_uid: Option<u32>,
        stop_after: usize,
    ) -> Result<Vec<u32>> {
        let Some(max_u) = upper_uid else {
            return self.uid_search_from(start_uid);
        };
        if max_u == 0 || start_uid > max_u {
            return Ok(Vec::new());
        }
        let target = stop_after.max(1);
        let mut collected = Vec::new();
        let mut cursor = start_uid.max(1);
        let mut stride = UID_SEARCH_WINDOW;
        while cursor <= max_u {
            let hi = cursor.saturating_add(stride - 1).min(max_u);
            let chunk = self.uid_search_range(cursor, hi)?;
            if chunk.is_empty() {
                stride = stride.saturating_mul(2).min(MAX_EMPTY_WINDOW_STRIDE);
            } else {
                stride = UID_SEARCH_WINDOW;
                collected.extend(chunk);
                if collected.len() >= target {
                    break;
                }
            }
            if hi == max_u {
                break;
            }
            cursor = hi.saturating_add(1);
        }
        collected.sort_unstable();
        collected.dedup();
        Ok(collected)
    }

    /// Page `UID SEARCH UID lo:hi SINCE <date>` backward (newest-first) or forward
    /// across bounded UID windows so large mailboxes never emit oversized `* SEARCH` lines.
    pub fn uid_search_since_windowed(
        &mut self,
        since: DateTime<Utc>,
        upper_uid: Option<u32>,
        stop_after: Option<usize>,
        newest_first: bool,
    ) -> Result<Vec<u32>> {
        let Some(max_u) = upper_uid else {
            return self.uid_search_since(since);
        };
        if max_u == 0 {
            return Ok(Vec::new());
        }
        let mut collected = Vec::new();
        let mut stride = UID_SEARCH_WINDOW;
        if newest_first {
            let mut hi = max_u;
            while hi >= 1 {
                let lo = hi.saturating_sub(stride - 1).max(1);
                let chunk = self.uid_search_since_range(since, lo, hi)?;
                if chunk.is_empty() {
                    stride = stride.saturating_mul(2).min(MAX_EMPTY_WINDOW_STRIDE);
                } else {
                    stride = UID_SEARCH_WINDOW;
                    collected.extend(chunk);
                    if stop_after.is_some_and(|cap| collected.len() >= cap.max(1)) {
                        break;
                    }
                }
                if lo == 1 {
                    break;
                }
                hi = lo - 1;
            }
        } else {
            let mut lo = 1u32;
            while lo <= max_u {
                let hi = lo.saturating_add(stride - 1).min(max_u);
                let chunk = self.uid_search_since_range(since, lo, hi)?;
                if chunk.is_empty() {
                    stride = stride.saturating_mul(2).min(MAX_EMPTY_WINDOW_STRIDE);
                } else {
                    stride = UID_SEARCH_WINDOW;
                    collected.extend(chunk);
                    if stop_after.is_some_and(|cap| collected.len() >= cap.max(1)) {
                        break;
                    }
                }
                if hi == max_u {
                    break;
                }
                lo = hi.saturating_add(1);
            }
        }
        collected.sort_unstable();
        collected.dedup();
        Ok(collected)
    }

    /// Compute the lookback cutoff date clamped cleanly within [`MAX_EMAIL_LOOKBACK_DAYS`].
    #[must_use]
    pub fn lookback_since(now: DateTime<Utc>, lookback_days: u32) -> DateTime<Utc> {
        let days = i64::from(lookback_days.clamp(1, MAX_EMAIL_LOOKBACK_DAYS));
        now - chrono::Duration::days(days)
    }

    fn collect_uid_search_results(&mut self, tag: &str) -> Result<Vec<u32>> {
        let mut uids = Vec::new();
        loop {
            match read_search_response_line(&mut self.reader)? {
                SearchResponseLine::SearchUids(batch) => {
                    uids.extend(batch);
                }
                SearchResponseLine::OtherLine(first_line) => {
                    let frame = self.read_frame_from_first_line(first_line)?;
                    let trimmed = frame.header_line.trim_start();
                    if let Some(rest) = trimmed.strip_prefix(tag) {
                        if rest.is_empty() || rest.starts_with(' ') {
                            if tag_outcome(&frame.header_line, tag) != Some("OK") {
                                return Err(IwError::new(
                                    ErrorCode::SubscriptionSyncError,
                                    "IMAP UID SEARCH command failed",
                                ));
                            }
                            uids.sort_unstable();
                            uids.dedup();
                            return Ok(uids);
                        }
                    }
                }
            }
        }
    }

    /// Stream one UID chunk via `BODY.PEEK[]`, passing ownership of each raw email
    /// immediately to `on_message` without cloning or buffering across chunks.
    pub fn uid_fetch_chunk_streaming<F>(&mut self, chunk: &[u32], mut on_message: F) -> Result<()>
    where
        F: FnMut(FetchedRawMessage) -> Result<()>,
    {
        if chunk.is_empty() {
            return Ok(());
        }
        let seq = chunk
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let tag = self.alloc_tag();
        self.send_line(&format!(
            "{tag} UID FETCH {seq} (UID INTERNALDATE BODY.PEEK[])"
        ))?;

        loop {
            let frame = self.read_frame()?;
            let trimmed = frame.header_line.trim_start();
            if let Some(rest) = trimmed.strip_prefix(&tag) {
                if rest.is_empty() || rest.starts_with(' ') {
                    if tag_outcome(&frame.header_line, &tag) != Some("OK") {
                        return Err(IwError::new(
                            ErrorCode::SubscriptionSyncError,
                            "IMAP UID FETCH command failed",
                        ));
                    }
                    return Ok(());
                }
            }
            if !frame.header_line.to_ascii_uppercase().contains(" FETCH ") {
                continue;
            }
            let text_upper = frame.all_text_upper();
            let Some(uid) = extract_token_u32(&text_upper, "UID") else {
                continue;
            };
            let internal_date = extract_quoted_internaldate(&frame.header_line);
            let Some(raw_bytes) = frame.literals.into_iter().next() else {
                continue;
            };
            if let Err(err) = on_message(FetchedRawMessage {
                uid,
                internal_date,
                raw_bytes,
            }) {
                self.logged_out = true;
                return Err(err);
            }
        }
    }

    /// Fetch raw RFC 2822 bytes cleanly using `BODY.PEEK[]` so `\Seen` flags are NEVER modified.
    pub fn uid_fetch_messages(&mut self, uids: &[u32]) -> Result<Vec<FetchedRawMessage>> {
        if uids.is_empty() {
            return Ok(Vec::new());
        }
        let mut results = Vec::with_capacity(uids.len());
        for chunk in uids.chunks(UID_FETCH_CHUNK_SIZE) {
            self.uid_fetch_chunk_streaming(chunk, |msg| {
                results.push(msg);
                Ok(())
            })?;
        }
        results.sort_by_key(|m| m.uid);
        Ok(results)
    }

    /// Gracefully send `LOGOUT`.
    pub fn logout(&mut self) {
        if self.logged_out {
            return;
        }
        self.logged_out = true;
        let tag = self.alloc_tag();
        if self.send_line(&format!("{tag} LOGOUT")).is_ok() {
            let _ = self.read_command_responses(&tag);
        }
    }
}

impl Drop for ImapSession {
    fn drop(&mut self) {
        self.logout();
    }
}

enum SearchResponseLine {
    SearchUids(Vec<u32>),
    OtherLine(String),
}

fn read_search_response_line(
    reader: &mut BufReader<Box<dyn ImapStream>>,
) -> Result<SearchResponseLine> {
    let mut prefix = [0u8; 9];
    let mut prefix_len = 0usize;
    let mut saw_newline = false;
    while prefix_len < prefix.len() {
        let mut byte = [0u8; 1];
        match reader.read(&mut byte) {
            Ok(0) => {
                if prefix_len == 0 {
                    return Err(IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "IMAP connection closed unexpectedly",
                    ));
                }
                break;
            }
            Ok(_) => {
                prefix[prefix_len] = byte[0];
                prefix_len += 1;
                if byte[0] == b'\n' {
                    saw_newline = true;
                    break;
                }
            }
            Err(_) => {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "failed reading line from IMAP server",
                ));
            }
        }
    }

    let is_search_line = prefix_len >= 8
        && prefix[..8].eq_ignore_ascii_case(b"* SEARCH")
        && (prefix_len == 8 || matches!(prefix[8], b' ' | b'\t' | b'\r' | b'\n'));

    if is_search_line {
        let mut uids = Vec::new();
        if !saw_newline {
            let mut line_bytes = prefix_len;
            let mut cur_uid: Option<u64> = None;
            let mut overflowed = false;
            loop {
                let available = reader.fill_buf().map_err(|_| {
                    IwError::new(
                        ErrorCode::SubscriptionSyncError,
                        "failed reading IMAP SEARCH response",
                    )
                })?;
                if available.is_empty() {
                    break;
                }
                let nl_pos = available.iter().position(|&b| b == b'\n');
                let slice_end = nl_pos.map_or(available.len(), |p| p + 1);
                line_bytes = line_bytes.saturating_add(slice_end);
                if line_bytes > MAX_SEARCH_LINE_BYTES {
                    return Err(IwError::new(
                        ErrorCode::InputTooLarge,
                        "IMAP SEARCH response exceeds maximum size",
                    ));
                }
                for &b in &available[..slice_end] {
                    if b.is_ascii_digit() {
                        let next = cur_uid
                            .unwrap_or(0)
                            .saturating_mul(10)
                            .saturating_add(u64::from(b - b'0'));
                        if next > u64::from(u32::MAX) {
                            overflowed = true;
                        }
                        cur_uid = Some(next);
                    } else if overflowed {
                        cur_uid = None;
                        overflowed = false;
                    } else if let Some(uid) = cur_uid.take().and_then(|v| u32::try_from(v).ok()) {
                        if uid > 0 {
                            uids.push(uid);
                        }
                    }
                }
                reader.consume(slice_end);
                if nl_pos.is_some() {
                    break;
                }
            }
            if !overflowed {
                if let Some(uid) = cur_uid.take().and_then(|v| u32::try_from(v).ok()) {
                    if uid > 0 {
                        uids.push(uid);
                    }
                }
            }
        }
        return Ok(SearchResponseLine::SearchUids(uids));
    }

    let mut raw = prefix[..prefix_len].to_vec();
    if !saw_newline {
        read_crlf_line_into(reader, &mut raw, MAX_IMAP_LINE_BYTES)?;
    }
    while matches!(raw.last(), Some(b'\n' | b'\r')) {
        raw.pop();
    }
    Ok(SearchResponseLine::OtherLine(
        String::from_utf8_lossy(&raw).into_owned(),
    ))
}

fn read_crlf_line(reader: &mut BufReader<Box<dyn ImapStream>>, max_bytes: usize) -> Result<String> {
    let mut raw = Vec::with_capacity(256);
    read_crlf_line_into(reader, &mut raw, max_bytes)?;
    while matches!(raw.last(), Some(b'\n' | b'\r')) {
        raw.pop();
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn read_crlf_line_into(
    reader: &mut BufReader<Box<dyn ImapStream>>,
    raw: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<()> {
    loop {
        let available = reader.fill_buf().map_err(|_| {
            IwError::new(
                ErrorCode::SubscriptionSyncError,
                "failed reading line from IMAP server",
            )
        })?;
        if available.is_empty() {
            if raw.is_empty() {
                return Err(IwError::new(
                    ErrorCode::SubscriptionSyncError,
                    "IMAP connection closed unexpectedly",
                ));
            }
            break;
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            if raw.len().saturating_add(pos + 1) > max_bytes {
                return Err(IwError::new(
                    ErrorCode::InputTooLarge,
                    "IMAP response line exceeds maximum size",
                ));
            }
            raw.extend_from_slice(&available[..=pos]);
            reader.consume(pos + 1);
            break;
        }
        let take = available.len();
        if raw.len().saturating_add(take) > max_bytes {
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "IMAP response line exceeds maximum size",
            ));
        }
        raw.extend_from_slice(available);
        reader.consume(take);
    }
    Ok(())
}

fn parse_trailing_literal_len(line: &str) -> Result<Option<usize>> {
    let trimmed = line.trim_end();
    if !trimmed.ends_with('}') {
        return Ok(None);
    }
    let Some(open) = trimmed.rfind('{') else {
        return Ok(None);
    };
    let inside = trimmed[open + 1..trimmed.len() - 1]
        .trim_end_matches('+')
        .trim();
    if inside.is_empty() || !inside.bytes().all(|b| b.is_ascii_digit()) {
        return Ok(None);
    }
    let len = inside.parse::<usize>().map_err(|_| {
        IwError::new(
            ErrorCode::InputTooLarge,
            "IMAP literal size overflows usize",
        )
    })?;
    Ok(Some(len))
}

fn quote_imap_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if matches!(ch, '"' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

fn tag_outcome<'a>(status_line: &'a str, tag: &str) -> Option<&'a str> {
    let rest = status_line.trim_start().strip_prefix(tag)?.trim_start();
    let code = rest.split_whitespace().next()?;
    if code.eq_ignore_ascii_case("OK") {
        Some("OK")
    } else if code.eq_ignore_ascii_case("NO") {
        Some("NO")
    } else if code.eq_ignore_ascii_case("BAD") {
        Some("BAD")
    } else {
        None
    }
}

fn parse_list_response(line: &str, literal_fallback: Option<&[u8]>) -> Option<(String, String)> {
    let open = line.find('(')?;
    let close = line[open..].find(')')? + open;
    let attrs = line[open + 1..close].to_owned();
    let after_attrs = line[close + 1..].trim_start();
    // Next token is delimiter (`"/"`, `"."`, or `NIL`)
    let rest = if let Some(after_q) = after_attrs.strip_prefix('"') {
        let chars = after_q.char_indices();
        let mut end_idx = None;
        let mut escaped = false;
        for (idx, ch) in chars {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                end_idx = Some(idx);
                break;
            }
        }
        after_q[end_idx? + 1..].trim_start()
    } else {
        let space = after_attrs.find(char::is_whitespace)?;
        after_attrs[space..].trim_start()
    };

    if rest.starts_with('{') {
        let lit = literal_fallback?;
        return Some((attrs, String::from_utf8_lossy(lit).into_owned()));
    }
    let mailbox_name = if let Some(stripped) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut escaped = false;
        for ch in stripped.chars() {
            if escaped {
                out.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                break;
            } else {
                out.push(ch);
            }
        }
        out
    } else {
        rest.trim().to_owned()
    };
    Some((attrs, mailbox_name))
}

fn extract_bracket_u32(upper_line: &str, key: &str) -> Option<u32> {
    let start = upper_line.find('[')?;
    let end = upper_line[start..].find(']')? + start;
    extract_token_u32(&upper_line[start + 1..end], key)
}

fn extract_token_u32(upper_text: &str, key: &str) -> Option<u32> {
    let mut tokens = upper_text
        .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']'))
        .filter(|t| !t.is_empty());
    while let Some(tok) = tokens.next() {
        if tok == key {
            if let Some(val) = tokens.next() {
                if let Ok(num) = val.parse::<u32>() {
                    return Some(num);
                }
            }
        }
    }
    None
}

fn extract_exists_count(upper_line: &str) -> Option<u32> {
    let rest = upper_line.strip_prefix("* ")?;
    let mut parts = rest.split_whitespace();
    let num = parts.next()?.parse::<u32>().ok()?;
    let word = parts.next()?;
    (word == "EXISTS").then_some(num)
}

fn extract_quoted_internaldate(header_line: &str) -> Option<DateTime<Utc>> {
    let idx = header_line.to_ascii_uppercase().find("INTERNALDATE ")?;
    let after = header_line[idx + "INTERNALDATE ".len()..].trim_start();
    let quoted = after.strip_prefix('"')?;
    let end = quoted.find('"')?;
    parse_imap_internaldate(&quoted[..end])
}

fn parse_imap_internaldate(raw: &str) -> Option<DateTime<Utc>> {
    // e.g. "18-Dec-2026 03:00:00 +0000" or " 5-Dec-2026 03:00:00 -0800"
    let trimmed = raw.trim();
    if let Ok(dt) = DateTime::parse_from_str(trimmed, "%d-%b-%Y %H:%M:%S %z") {
        return Some(dt.with_timezone(&Utc));
    }
    // Locale-safe fallback manual parser so non-English C locales cannot interfere.
    let mut parts = trimmed.split_whitespace();
    let date_part = parts.next()?;
    let time_part = parts.next()?;
    let tz_part = parts.next()?;
    let mut dp = date_part.split('-');
    let day: u32 = dp.next()?.parse().ok()?;
    let mon = parse_english_month(dp.next()?)?;
    let year: i32 = dp.next()?.parse().ok()?;
    let mut tp = time_part.split(':');
    let hour: u32 = tp.next()?.parse().ok()?;
    let min: u32 = tp.next()?.parse().ok()?;
    let sec: u32 = tp.next()?.parse().ok()?;
    let date = NaiveDate::from_ymd_opt(year, mon, day)?;
    let time = NaiveTime::from_hms_opt(hour, min, sec)?;
    let naive = NaiveDateTime::new(date, time);
    let offset_sec = parse_numeric_tz_offset(tz_part)?;
    let offset = chrono::FixedOffset::east_opt(offset_sec)?;
    naive
        .and_local_timezone(offset)
        .single()
        .map(|dt| dt.with_timezone(&Utc))
}

fn parse_english_month(mon: &str) -> Option<u32> {
    match mon.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_numeric_tz_offset(tz: &str) -> Option<i32> {
    let bytes = tz.as_bytes();
    if bytes.len() != 5 {
        return None;
    }
    let sign = match bytes[0] {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let hh: i32 = tz[1..3].parse().ok()?;
    let mm: i32 = tz[3..5].parse().ok()?;
    Some(sign * (hh * 3600 + mm * 60))
}

fn format_imap_search_date(date: NaiveDate) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month_idx = (date.month().saturating_sub(1) as usize).min(11);
    format!("{:02}-{}-{:04}", date.day(), MONTHS[month_idx], date.year())
}
