//! Zero-dependency RFC 2822 / MIME parser, RFC 2047 & RFC 2231 header decoder,
//! HTML tracking-pixel sanitizer, quote-chain folder, and safe attachment filter.

use std::collections::BTreeMap;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use encoding_rs::Encoding;
use inflow_domain::enums::ItemType;
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::connector::{FetchedAttachment, FetchedEntry};
use crate::email::config::{EmailAttachmentPolicy, EmailImapConfig};
use crate::feed::rss_atom::parse_feed_datetime;
use crate::sanitize::{clean_plain_text, html_to_safe_email_markdown};
use crate::url::content_hash_sha256;

pub const MAX_EMAIL_RAW_BYTES: usize = limits::MAX_EMAIL_MESSAGE_BYTES;
pub const MAX_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
pub const MAX_ATTACHMENTS_PER_EMAIL: usize = limits::MAX_EMAIL_ATTACHMENTS_PER_MESSAGE;
const MAX_MIME_DEPTH: usize = 16;

const SAFE_ATTACHMENT_EXTENSIONS: &[&str] = &[
    "pdf", "docx", "xlsx", "pptx", "txt", "md", "csv", "png", "jpg", "jpeg", "webp",
];

/// Attachment manifest metadata stored on `source.metadata["email"]["attachments"]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmailAttachmentRecord {
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_reason: Option<String>,
}

/// Decoded, sanitized email ready to be converted into [`FetchedEntry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedEmail {
    pub external_id: String,
    pub message_id: Option<String>,
    pub subject: String,
    pub body_markdown: String,
    pub summary: Option<String>,
    pub from: Option<String>,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub published_at: Option<DateTime<Utc>>,
    pub mailbox: String,
    pub uid: u32,
    pub has_list_unsubscribe: bool,
    pub is_auto_submitted: bool,
    pub attachment_records: Vec<EmailAttachmentRecord>,
    pub attachments: Vec<FetchedAttachment>,
}

impl ParsedEmail {
    #[must_use]
    pub fn into_fetched_entry(self) -> FetchedEntry {
        let content_hash =
            content_hash_sha256(&format!("{}\n{}", self.subject, self.body_markdown));
        let mut email_obj = serde_json::Map::new();
        if let Some(ref from) = self.from {
            email_obj.insert("from".to_owned(), Value::String(from.clone()));
        }
        email_obj.insert("to".to_owned(), json!(self.to));
        email_obj.insert("cc".to_owned(), json!(self.cc));
        if let Some(dt) = self.published_at {
            email_obj.insert("date".to_owned(), Value::String(dt.to_rfc3339()));
        }
        email_obj.insert("mailbox".to_owned(), Value::String(self.mailbox.clone()));
        email_obj.insert("uid".to_owned(), json!(self.uid));
        if let Some(ref msg_id) = self.message_id {
            email_obj.insert("messageId".to_owned(), Value::String(msg_id.clone()));
        }
        email_obj.insert(
            "hasListUnsubscribe".to_owned(),
            Value::Bool(self.has_list_unsubscribe),
        );
        email_obj.insert(
            "isAutoSubmitted".to_owned(),
            Value::Bool(self.is_auto_submitted),
        );
        email_obj.insert(
            "attachments".to_owned(),
            serde_json::to_value(&self.attachment_records).unwrap_or_else(|_| json!([])),
        );

        let mut metadata = JsonMap::new();
        metadata.insert("email".to_owned(), Value::Object(email_obj));
        if let Some(ref from) = self.from {
            metadata.insert("author".to_owned(), Value::String(from.clone()));
        }

        FetchedEntry {
            external_id: self.external_id,
            content_hash,
            title: self.subject,
            body_markdown: self.body_markdown,
            summary: self.summary,
            canonical_url: None,
            published_at: self.published_at,
            author: self.from,
            item_type: ItemType::Email,
            needs_full_fetch: false,
            metadata,
            attachments: self.attachments,
        }
    }
}

/// Shared attachment extraction flags usable by both IMAP and local Maildir connectors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EmailParseOptions {
    pub attachment_policy: EmailAttachmentPolicy,
    pub save_inline_images: bool,
}

impl From<&EmailImapConfig> for EmailParseOptions {
    fn from(config: &EmailImapConfig) -> Self {
        Self {
            attachment_policy: config.attachment_policy,
            save_inline_images: config.save_inline_images,
        }
    }
}

/// Parse one raw RFC 2822 / MIME message fetched via `UID FETCH ... BODY.PEEK[]`.
pub fn parse_raw_email(
    raw: &[u8],
    internal_date: Option<DateTime<Utc>>,
    mailbox: &str,
    uid: u32,
    config: &EmailImapConfig,
) -> Result<ParsedEmail> {
    parse_raw_email_with_options(raw, internal_date, mailbox, uid, config.into())
}

/// Parse one raw RFC 2822 / MIME message from IMAP or local Maildir/`.eml` storage.
pub fn parse_raw_email_with_options(
    raw: &[u8],
    internal_date: Option<DateTime<Utc>>,
    mailbox: &str,
    uid: u32,
    options: EmailParseOptions,
) -> Result<ParsedEmail> {
    if raw.len() > MAX_EMAIL_RAW_BYTES {
        return Err(IwError::new(
            ErrorCode::InputTooLarge,
            format!("raw email exceeds {MAX_EMAIL_RAW_BYTES} bytes limit"),
        ));
    }

    let (head_bytes, body_bytes) = split_header_body(raw);
    let headers = parse_headers(head_bytes);

    let subject_raw = headers
        .get("subject")
        .map(String::as_str)
        .unwrap_or_default();
    let subject_decoded = decode_rfc2047_text(subject_raw).trim().to_owned();
    let from = headers
        .get("from")
        .map(|s| decode_rfc2047_text(s))
        .map(|s| collapse_spaces(&s))
        .filter(|s| !s.is_empty());
    let to = headers
        .get("to")
        .map(|s| parse_address_list(s))
        .unwrap_or_default();
    let cc = headers
        .get("cc")
        .map(|s| parse_address_list(s))
        .unwrap_or_default();

    let published_at = headers
        .get("date")
        .and_then(|raw_date| parse_email_date(raw_date))
        .or(internal_date);

    let message_id = headers
        .get("message-id")
        .and_then(|s| normalize_message_id(s));

    let has_list_unsubscribe = headers
        .get("list-unsubscribe")
        .is_some_and(|v| !v.trim().is_empty());
    let is_auto_submitted = detect_auto_submitted(&headers);

    let mut collector = MimeCollector::default();
    walk_mime_entity(&headers, body_bytes, 0, &mut collector);

    let chosen_raw_body = if let Some(ref html) = collector.first_nonempty_html() {
        html_to_safe_email_markdown(html)
    } else if let Some(ref plain) = collector.first_nonempty_plain() {
        clean_plain_text(plain)
    } else {
        String::new()
    };

    let body_markdown = fold_email_quotes(&chosen_raw_body);
    let subject = if subject_decoded.is_empty() {
        from.clone().unwrap_or_else(|| "Untitled email".to_owned())
    } else {
        subject_decoded
    };
    let summary = derive_summary(&body_markdown);

    let external_id = match message_id.as_deref() {
        Some(mid) => format!("msgid:{mid}"),
        None => {
            let fallback_seed = format!(
                "{}|{}|{}|{}",
                from.as_deref().unwrap_or(""),
                subject,
                published_at.map(|d| d.to_rfc3339()).unwrap_or_default(),
                content_hash_sha256(&body_markdown),
            );
            format!("hash:{}", content_hash_sha256(&fallback_seed))
        }
    };

    let (attachment_records, attachments) = evaluate_attachments(collector.attachments, options);

    Ok(ParsedEmail {
        external_id,
        message_id,
        subject,
        body_markdown,
        summary,
        from,
        to,
        cc,
        published_at,
        mailbox: mailbox.to_owned(),
        uid,
        has_list_unsubscribe,
        is_auto_submitted,
        attachment_records,
        attachments,
    })
}

fn evaluate_attachments(
    raw_attachments: Vec<RawAttachment>,
    options: EmailParseOptions,
) -> (Vec<EmailAttachmentRecord>, Vec<FetchedAttachment>) {
    let mut records = Vec::with_capacity(raw_attachments.len());
    let mut saved = Vec::new();

    for att in raw_attachments {
        let size_bytes = att.bytes.len() as u64;
        if options.attachment_policy == EmailAttachmentPolicy::Ignore {
            records.push(EmailAttachmentRecord {
                filename: att.filename,
                mime_type: att.mime_type,
                size_bytes,
                saved_item_id: None,
                skipped_reason: Some("policy_ignore".to_owned()),
            });
            continue;
        }
        if att.is_inline && !options.save_inline_images {
            records.push(EmailAttachmentRecord {
                filename: att.filename,
                mime_type: att.mime_type,
                size_bytes,
                saved_item_id: None,
                skipped_reason: Some("inline_skipped".to_owned()),
            });
            continue;
        }
        if att.bytes.len() > MAX_ATTACHMENT_BYTES {
            records.push(EmailAttachmentRecord {
                filename: att.filename,
                mime_type: att.mime_type,
                size_bytes,
                saved_item_id: None,
                skipped_reason: Some("too_large".to_owned()),
            });
            continue;
        }
        if !is_safe_attachment_filename(&att.filename, &att.mime_type) {
            records.push(EmailAttachmentRecord {
                filename: att.filename,
                mime_type: att.mime_type,
                size_bytes,
                saved_item_id: None,
                skipped_reason: Some("unsupported_type".to_owned()),
            });
            continue;
        }
        if saved.len() >= MAX_ATTACHMENTS_PER_EMAIL {
            records.push(EmailAttachmentRecord {
                filename: att.filename,
                mime_type: att.mime_type,
                size_bytes,
                saved_item_id: None,
                skipped_reason: Some("count_limit".to_owned()),
            });
            continue;
        }

        records.push(EmailAttachmentRecord {
            filename: att.filename.clone(),
            mime_type: att.mime_type.clone(),
            size_bytes,
            saved_item_id: None,
            skipped_reason: None,
        });
        saved.push(FetchedAttachment {
            filename: att.filename,
            mime_type: att.mime_type,
            bytes: att.bytes,
            content_id: att.content_id,
            is_inline: att.is_inline,
        });
    }

    (records, saved)
}

fn is_safe_attachment_filename(filename: &str, mime_type: &str) -> bool {
    let ext = filename
        .rsplit('.')
        .next()
        .filter(|e| *e != filename)
        .map(str::to_ascii_lowercase);
    if let Some(ref ext) = ext {
        return SAFE_ATTACHMENT_EXTENSIONS.contains(&ext.as_str());
    }
    matches!(
        mime_type.to_ascii_lowercase().as_str(),
        "application/pdf"
            | "text/plain"
            | "text/markdown"
            | "text/csv"
            | "image/png"
            | "image/jpeg"
            | "image/webp"
            | "application/vnd.openxmlformats-officedocument.wordprocessingml.document"
            | "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"
            | "application/vnd.openxmlformats-officedocument.presentationml.presentation"
    )
}

#[derive(Default)]
struct MimeCollector {
    html_parts: Vec<String>,
    plain_parts: Vec<String>,
    attachments: Vec<RawAttachment>,
}

impl MimeCollector {
    fn first_nonempty_html(&self) -> Option<String> {
        let joined: String = self
            .html_parts
            .iter()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n<hr/>\n");
        (!joined.trim().is_empty()).then_some(joined)
    }

    fn first_nonempty_plain(&self) -> Option<String> {
        let joined: String = self
            .plain_parts
            .iter()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("\n\n");
        (!joined.trim().is_empty()).then_some(joined)
    }
}

struct RawAttachment {
    filename: String,
    mime_type: String,
    bytes: Vec<u8>,
    content_id: Option<String>,
    is_inline: bool,
}

fn walk_mime_entity(
    headers: &BTreeMap<String, String>,
    body: &[u8],
    depth: usize,
    collector: &mut MimeCollector,
) {
    if depth >= MAX_MIME_DEPTH {
        return;
    }
    let ct_raw = headers
        .get("content-type")
        .map(String::as_str)
        .unwrap_or("text/plain; charset=utf-8");
    let (media_type, ct_params) = parse_header_params(ct_raw);
    let media_lower = media_type.to_ascii_lowercase();

    if media_lower.starts_with("multipart/") {
        if let Some(boundary) = ct_params.get("boundary") {
            let parts = split_multipart(body, boundary);
            if media_lower == "multipart/alternative" {
                let mut alt_collector = MimeCollector::default();
                for part in parts {
                    let (ph, pb) = split_header_body(part);
                    let p_headers = parse_headers(ph);
                    walk_mime_entity(&p_headers, pb, depth + 1, &mut alt_collector);
                }
                if let Some(html) = alt_collector.first_nonempty_html() {
                    collector.html_parts.push(html);
                } else if let Some(plain) = alt_collector.first_nonempty_plain() {
                    collector.plain_parts.push(plain);
                }
                collector.attachments.extend(alt_collector.attachments);
                return;
            }
            for part in parts {
                let (ph, pb) = split_header_body(part);
                let p_headers = parse_headers(ph);
                walk_mime_entity(&p_headers, pb, depth + 1, collector);
            }
            return;
        }
    }

    let cte = headers
        .get("content-transfer-encoding")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let decoded_bytes = decode_transfer_encoding(body, &cte);

    let (disp_kind, disp_params) = headers
        .get("content-disposition")
        .map(|v| parse_header_params(v))
        .unwrap_or_default();
    let disp_lower = disp_kind.to_ascii_lowercase();
    let content_id = headers
        .get("content-id")
        .map(|s| s.trim().trim_matches(['<', '>']).to_owned())
        .filter(|s| !s.is_empty());

    let raw_filename = disp_params
        .get("filename")
        .or_else(|| ct_params.get("name"))
        .cloned();
    let has_attachment_disp = disp_lower == "attachment";
    let is_inline_cid =
        content_id.is_some() && !matches!(media_lower.as_str(), "text/plain" | "text/html");
    let is_text_body = matches!(media_lower.as_str(), "text/plain" | "text/html")
        && !has_attachment_disp
        && raw_filename.is_none();

    if is_text_body {
        let charset = ct_params.get("charset").map(String::as_str);
        let decoded_text = decode_bytes_with_charset(&decoded_bytes, charset);
        if media_lower == "text/html" {
            collector.html_parts.push(decoded_text);
        } else {
            collector.plain_parts.push(decoded_text);
        }
        return;
    }

    if has_attachment_disp
        || raw_filename.is_some()
        || disp_lower == "inline"
        || is_inline_cid
        || !media_lower.starts_with("text/")
    {
        if decoded_bytes.is_empty() && raw_filename.is_none() {
            return;
        }
        let default_name = match media_lower.as_str() {
            "application/pdf" => "attachment.pdf",
            "image/png" => "image.png",
            "image/jpeg" => "image.jpg",
            "image/webp" => "image.webp",
            _ => "attachment.bin",
        };
        let filename = sanitize_attachment_filename(
            raw_filename.as_deref().unwrap_or(default_name),
            default_name,
        );
        let is_inline = disp_lower == "inline" || (!has_attachment_disp && content_id.is_some());
        collector.attachments.push(RawAttachment {
            filename,
            mime_type: media_lower,
            bytes: decoded_bytes,
            content_id,
            is_inline,
        });
    }
}

fn split_header_body(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(pos) = find_subslice(raw, b"\r\n\r\n") {
        return (&raw[..pos], &raw[pos + 4..]);
    }
    if let Some(pos) = find_subslice(raw, b"\n\n") {
        return (&raw[..pos], &raw[pos + 2..]);
    }
    if let Some(pos) = find_subslice(raw, b"\r\n") {
        if pos == 0 {
            return (&[], &raw[2..]);
        }
    }
    (raw, &[])
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_headers(head_bytes: &[u8]) -> BTreeMap<String, String> {
    let text = String::from_utf8_lossy(head_bytes).replace("\r\n", "\n");
    let mut raw_lines: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(last) = raw_lines.last_mut() {
                last.push(' ');
                last.push_str(line.trim_start());
                continue;
            }
        }
        raw_lines.push(line.to_owned());
    }

    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for line in raw_lines {
        let Some((name, val)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim().to_ascii_lowercase();
        let val_trimmed = val.trim();
        if key.is_empty() {
            continue;
        }
        map.entry(key)
            .and_modify(|existing| {
                existing.push_str(", ");
                existing.push_str(val_trimmed);
            })
            .or_insert_with(|| val_trimmed.to_owned());
    }
    map
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let trimmed = boundary.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Vec::new();
    }
    let marker = format!("--{trimmed}");
    let marker_bytes = marker.as_bytes();

    let mut positions = Vec::new();
    let mut idx = 0usize;
    while idx + marker_bytes.len() <= body.len() {
        let at_line_start = idx == 0 || body[idx - 1] == b'\n' || body[idx - 1] == b'\r';
        if at_line_start && body[idx..].starts_with(marker_bytes) {
            positions.push(idx);
            idx += marker_bytes.len();
        } else {
            idx += 1;
        }
    }

    let mut parts = Vec::new();
    for win in positions.windows(2) {
        let start_marker = win[0];
        let end_marker = win[1];
        if body[start_marker + marker_bytes.len()..].starts_with(b"--") {
            break;
        }
        let mut content_start = start_marker + marker_bytes.len();
        if body.get(content_start..content_start + 2) == Some(b"\r\n") {
            content_start += 2;
        } else if body.get(content_start..content_start + 1) == Some(b"\n") {
            content_start += 1;
        } else if let Some(nl) = body[content_start..end_marker]
            .iter()
            .position(|&b| b == b'\n')
        {
            content_start += nl + 1;
        }
        let mut content_end = end_marker;
        if content_end > content_start && body[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        if content_end > content_start && body[content_end - 1] == b'\r' {
            content_end -= 1;
        }
        if content_start <= content_end {
            parts.push(&body[content_start..content_end]);
        }
    }
    parts
}

fn parse_header_params(raw: &str) -> (String, BTreeMap<String, String>) {
    let segments = split_semicolons_respecting_quotes(raw);
    let main = segments
        .first()
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let mut plain_params: BTreeMap<String, String> = BTreeMap::new();
    let mut rfc2231_full: BTreeMap<String, String> = BTreeMap::new();
    let mut rfc2231_cont: BTreeMap<String, Vec<(usize, bool, String)>> = BTreeMap::new();

    for seg in segments.into_iter().skip(1) {
        let Some((k, v)) = seg.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote_header_value(v.trim());
        if let Some(base) = key.strip_suffix('*') {
            if let Some((param_name, idx_str)) = base.rsplit_once('*') {
                if let Ok(idx) = idx_str.parse::<usize>() {
                    rfc2231_cont
                        .entry(param_name.to_owned())
                        .or_default()
                        .push((idx, true, val));
                    continue;
                }
            }
            if let Some(decoded) = decode_rfc2231_ext_value(&val) {
                rfc2231_full.insert(base.to_owned(), decoded);
            }
        } else if let Some((param_name, idx_str)) = key.rsplit_once('*') {
            if let Ok(idx) = idx_str.parse::<usize>() {
                rfc2231_cont
                    .entry(param_name.to_owned())
                    .or_default()
                    .push((idx, false, val));
                continue;
            }
            plain_params.insert(key, decode_rfc2047_text(&val));
        } else {
            plain_params.insert(key, decode_rfc2047_text(&val));
        }
    }

    for (param_name, mut chunks) in rfc2231_cont {
        chunks.sort_by_key(|(idx, _, _)| *idx);
        let first_ext = chunks.first().is_some_and(|(_, ext, _)| *ext);
        if first_ext {
            let mut combined = String::new();
            for (_, _, part) in chunks {
                combined.push_str(&part);
            }
            if let Some(decoded) = decode_rfc2231_ext_value(&combined) {
                rfc2231_full.insert(param_name, decoded);
            }
        } else {
            let mut combined = String::new();
            for (_, _, part) in chunks {
                combined.push_str(&decode_rfc2047_text(&part));
            }
            plain_params.insert(param_name, combined);
        }
    }

    for (k, v) in rfc2231_full {
        plain_params.insert(k, v);
    }

    (main, plain_params)
}

fn split_semicolons_respecting_quotes(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ';' if !in_quotes => {
                parts.push(&raw[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    parts.push(&raw[start..]);
    parts
}

fn unquote_header_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(inner) = trimmed.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else {
                out.push(c);
            }
        }
        return out;
    }
    trimmed.to_owned()
}

fn decode_rfc2231_ext_value(raw: &str) -> Option<String> {
    let (charset, rest) = raw.split_once('\'')?;
    let (_lang, encoded) = rest.split_once('\'')?;
    let bytes = percent_decode_bytes(encoded);
    Some(decode_bytes_with_charset(&bytes, Some(charset)))
}

fn percent_decode_bytes(raw: &str) -> Vec<u8> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Decode RFC 2047 `=?charset?B/Q?encoded?=` tokens while folding inter-word whitespace.
#[must_use]
pub fn decode_rfc2047_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0usize;
    let mut prev_was_encoded = false;

    while let Some(rel_start) = raw[idx..].find("=?") {
        let gap = &raw[idx..idx + rel_start];
        if !(prev_was_encoded && gap.chars().all(char::is_whitespace)) {
            out.push_str(gap);
        }
        let token_start = idx + rel_start;
        if let Some((decoded, token_end)) = try_decode_rfc2047_token(&raw[token_start..]) {
            out.push_str(&decoded);
            idx = token_start + token_end;
            prev_was_encoded = true;
        } else {
            out.push_str("=?");
            idx = token_start + 2;
            prev_was_encoded = false;
        }
    }
    out.push_str(&raw[idx..]);
    out
}

fn try_decode_rfc2047_token(slice: &str) -> Option<(String, usize)> {
    let after_prefix = slice.strip_prefix("=?")?;
    let q1 = after_prefix.find('?')?;
    let charset_raw = &after_prefix[..q1];
    let charset = charset_raw.split('*').next().unwrap_or(charset_raw);
    let after_q1 = &after_prefix[q1 + 1..];
    let q2 = after_q1.find('?')?;
    let encoding_flag = after_q1[..q2].trim().to_ascii_uppercase();
    let after_q2 = &after_q1[q2 + 1..];
    let end_rel = after_q2.find("?=")?;
    let encoded_payload = &after_q2[..end_rel];

    let bytes = match encoding_flag.as_str() {
        "B" => {
            let cleaned: Vec<u8> = encoded_payload
                .bytes()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            STANDARD.decode(&cleaned).ok()?
        }
        "Q" => decode_q_encoding(encoded_payload),
        _ => return None,
    };
    let text = decode_bytes_with_charset(&bytes, Some(charset));
    let total_consumed = 2 + q1 + 1 + q2 + 1 + end_rel + 2;
    Some((text, total_consumed))
}

fn decode_q_encoding(input: &str) -> Vec<u8> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'_' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'=' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    out
}

fn decode_transfer_encoding(body: &[u8], cte: &str) -> Vec<u8> {
    match cte {
        "base64" => {
            let cleaned: Vec<u8> = body
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            STANDARD.decode(&cleaned).unwrap_or_else(|_| body.to_vec())
        }
        "quoted-printable" => decode_quoted_printable(body),
        _ => body.to_vec(),
    }
}

fn decode_quoted_printable(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        if input[i] == b'=' {
            if i + 2 < input.len() && input[i + 1] == b'\r' && input[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < input.len() && input[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < input.len() {
                if let (Some(hi), Some(lo)) = (hex_val(input[i + 1]), hex_val(input[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(input[i]);
        i += 1;
    }
    out
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn decode_bytes_with_charset(bytes: &[u8], charset: Option<&str>) -> String {
    if let Some(raw_label) = charset.map(str::trim).filter(|s| !s.is_empty()) {
        let label = raw_label.trim_matches('"');
        if label.eq_ignore_ascii_case("gb2312") {
            let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
            return cow.into_owned();
        }
        if let Some(enc) = Encoding::for_label(label.as_bytes()) {
            let (cow, _, _) = enc.decode(bytes);
            return cow.into_owned();
        }
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::UTF_8.decode(bytes);
            cow.into_owned()
        }
    }
}

fn parse_address_list(raw: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' if in_quotes => escaped = true,
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => {
                let piece = collapse_spaces(&decode_rfc2047_text(&raw[start..idx]));
                if !piece.is_empty() {
                    items.push(piece);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = collapse_spaces(&decode_rfc2047_text(&raw[start..]));
    if !tail.is_empty() {
        items.push(tail);
    }
    items
}

fn parse_email_date(raw: &str) -> Option<DateTime<Utc>> {
    let mut cleaned = String::with_capacity(raw.len());
    let mut paren_depth = 0u32;
    for ch in raw.chars() {
        match ch {
            '(' => paren_depth = paren_depth.saturating_add(1),
            ')' => paren_depth = paren_depth.saturating_sub(1),
            _ if paren_depth == 0 => cleaned.push(ch),
            _ => {}
        }
    }
    let trimmed = cleaned.trim();
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    parse_feed_datetime(trimmed)
}

fn normalize_message_id(raw: &str) -> Option<String> {
    let candidate = raw
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_matches(['<', '>', ',', ';'])
        .trim()
        .to_ascii_lowercase();
    (!candidate.is_empty()).then_some(candidate)
}

fn detect_auto_submitted(headers: &BTreeMap<String, String>) -> bool {
    if let Some(val) = headers.get("auto-submitted") {
        let lower = val.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "no" {
            return true;
        }
    }
    if headers.get("return-path").is_some_and(|v| v.trim() == "<>") {
        return true;
    }
    if headers
        .get("x-autoreply")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("yes"))
    {
        return true;
    }
    if headers.get("precedence").is_some_and(|v| {
        matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "auto_reply" | "auto-reply"
        )
    }) {
        return true;
    }
    false
}

/// Collapse trailing quoted reply chains (`On ... wrote:`, `-----Original Message-----`, long `>` blocks)
/// so semantic search and digests focus on the new message content.
#[must_use]
pub fn fold_email_quotes(body: &str) -> String {
    let normalized = body.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    if lines.len() <= 4 {
        return normalized.trim().to_owned();
    }

    let mut cut_at: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let is_forward_marker = trimmed.contains("-----Original Message-----")
            || trimmed.contains("-------- 原始邮件 --------")
            || trimmed.contains("--- 原始邮件 ---")
            || trimmed.starts_with("Begin forwarded message:");
        let is_reply_intro = idx > 0
            && ((trimmed.starts_with("On ") && trimmed.ends_with("wrote:"))
                || (trimmed.starts_with("在 ") && trimmed.ends_with("写道："))
                || (trimmed.starts_with("在") && trimmed.contains("写道：")));

        if is_forward_marker || is_reply_intro {
            let remaining_non_empty = lines[idx + 1..]
                .iter()
                .filter(|l| !l.trim().is_empty())
                .count();
            if remaining_non_empty >= 2 {
                cut_at = Some(idx);
                break;
            }
        }
    }

    if cut_at.is_none() {
        let mut trailing_quote_start = lines.len();
        let mut quoted_lines = 0usize;
        for (idx, line) in lines.iter().enumerate().rev() {
            let t = line.trim_start();
            if t.is_empty() {
                continue;
            }
            if t.starts_with('>') {
                trailing_quote_start = idx;
                quoted_lines += 1;
            } else {
                break;
            }
        }
        if quoted_lines > 4 && trailing_quote_start > 0 {
            cut_at = Some(trailing_quote_start);
        }
    }

    match cut_at {
        Some(idx) => {
            let head = lines[..idx].join("\n");
            let trimmed_head = head.trim_end();
            if trimmed_head.is_empty() {
                normalized.trim().to_owned()
            } else {
                format!("{trimmed_head}\n\n[Quoted thread folded]")
            }
        }
        None => normalized.trim().to_owned(),
    }
}

fn sanitize_attachment_filename(raw: &str, fallback: &str) -> String {
    let decoded = decode_rfc2047_text(raw);
    let last_segment = decoded
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(&decoded);
    let cleaned: String = last_segment
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        .collect::<String>()
        .replace("..", ".");
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.chars().take(160).collect()
    }
}

fn collapse_spaces(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn derive_summary(markdown: &str) -> Option<String> {
    let text = markdown.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        return None;
    }
    let truncated: String = text.chars().take(280).collect();
    if text.chars().count() > 280 {
        Some(format!("{truncated}..."))
    } else {
        Some(truncated)
    }
}
