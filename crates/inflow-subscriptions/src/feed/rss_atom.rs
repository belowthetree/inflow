//! RSS 2.0, RSS 1.0 (RDF), and Atom 1.0 feed parser with charset detection,
//! safe HTML sanitization, and namespace support (`content:encoded`, `dc:creator`,
//! `dc:date`).

use chrono::{DateTime, NaiveDate, NaiveDateTime, TimeZone, Utc};
use encoding_rs::Encoding;
use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde_json::{json, Value};

use crate::connector::{FeedContentMode, FetchedEntry};
use crate::sanitize::{clean_plain_text, html_to_safe_markdown};
use crate::url::{
    content_hash_sha256, normalize_canonical_url, normalize_external_key, resolve_relative_url,
};

/// Result of parsing an RSS, Atom, or JSON Feed document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedFeed {
    pub kind: SubscriptionKind,
    pub title: String,
    pub site_url: Option<String>,
    pub entries: Vec<FetchedEntry>,
}

/// Decode raw HTTP feed bytes into UTF-8 text using BOM, HTTP `Content-Type`
/// `charset`, XML `<?xml encoding="..."?>` declaration, UTF-8 strict validation,
/// and `GB18030` fallback for legacy Simplified Chinese feeds.
pub fn decode_feed_bytes(bytes: &[u8], http_content_type: &str) -> Result<String> {
    if bytes.len() > limits::MAX_FEED_BYTES {
        return Err(IwError::validation(
            "feed",
            format!(
                "feed payload exceeds maximum {} bytes",
                limits::MAX_FEED_BYTES
            ),
        ));
    }
    if bytes.is_empty() {
        return Err(IwError::validation("feed", "feed payload is empty"));
    }

    if let Some((enc, bom_len)) = Encoding::for_bom(bytes) {
        let (decoded, _, _) = enc.decode(&bytes[bom_len..]);
        return Ok(decoded.into_owned());
    }

    if let Some(enc) =
        charset_from_content_type(http_content_type).or_else(|| charset_from_xml_prolog(bytes))
    {
        let (decoded, _, _) = enc.decode(bytes);
        return Ok(decoded.into_owned());
    }

    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return Ok(utf8.to_owned());
    }

    let (gbk, _, had_errors) = encoding_rs::GB18030.decode(bytes);
    if !had_errors {
        return Ok(gbk.into_owned());
    }

    Ok(String::from_utf8_lossy(bytes).into_owned())
}

fn charset_from_content_type(content_type: &str) -> Option<&'static Encoding> {
    for part in content_type.split(';').skip(1) {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=') {
            if name.trim().eq_ignore_ascii_case("charset") {
                let label = val.trim().trim_matches(|c| c == '"' || c == '\'');
                if let Some(enc) = Encoding::for_label(label.as_bytes()) {
                    return Some(enc);
                }
            }
        }
    }
    None
}

fn charset_from_xml_prolog(bytes: &[u8]) -> Option<&'static Encoding> {
    let head = &bytes[..bytes.len().min(512)];
    let ascii = String::from_utf8_lossy(head);
    let trimmed = ascii.trim_start();
    let prolog = trimmed.strip_prefix("<?xml")?.split("?>").next()?;
    let lower = prolog.to_ascii_lowercase();
    let idx = lower.find("encoding")?;
    let after = prolog[idx + "encoding".len()..].trim_start();
    let after_eq = after.strip_prefix('=')?.trim_start();
    let quote = after_eq
        .chars()
        .next()
        .filter(|c| *c == '"' || *c == '\'')?;
    let rest = &after_eq[quote.len_utf8()..];
    let label = rest.split(quote).next()?;
    Encoding::for_label(label.trim().as_bytes())
}

/// Parse common feed date formats (RFC 3339, RFC 2822, and common ISO dates).
#[must_use]
pub fn parse_feed_datetime(raw: &str) -> Option<DateTime<Utc>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(trimmed) {
        return Some(dt.with_timezone(&Utc));
    }

    // Fallback for RSS feeds that emit inaccurate weekday names (e.g. "Wed, 02 Apr 2026 ...")
    // or space-separated timestamps.
    if let Some((_, rest)) = trimmed.split_once(',') {
        let rest_trimmed = rest.trim();
        for fmt in ["%d %b %Y %H:%M:%S %z", "%d %b %Y %H:%M %z"] {
            if let Ok(dt) = DateTime::parse_from_str(rest_trimmed, fmt) {
                return Some(dt.with_timezone(&Utc));
            }
        }
        for tz_suffix in [" GMT", " UTC", " UT", " Z"] {
            if let Some(without_tz) = rest_trimmed.strip_suffix(tz_suffix) {
                for fmt in ["%d %b %Y %H:%M:%S", "%d %b %Y %H:%M"] {
                    if let Ok(naive) = NaiveDateTime::parse_from_str(without_tz.trim(), fmt) {
                        return Some(Utc.from_utc_datetime(&naive));
                    }
                }
            }
        }
    }

    // Handle timezone-less or space-separated timestamps (`YYYY-MM-DD HH:MM:SS` etc.).
    let normalized = trimmed.strip_suffix(" UTC").unwrap_or(trimmed).trim();
    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%a, %d %b %Y %H:%M:%S",
        "%d %b %Y %H:%M:%S",
    ] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(normalized, fmt) {
            return Some(Utc.from_utc_datetime(&naive));
        }
    }

    if let Ok(date) = NaiveDate::parse_from_str(normalized, "%Y-%m-%d") {
        let naive = date.and_hms_opt(0, 0, 0)?;
        return Some(Utc.from_utc_datetime(&naive));
    }

    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FeedFormat {
    Rss,
    Atom,
}

#[derive(Debug, Default)]
struct RawEntry {
    guid: Option<String>,
    title: String,
    link: Option<String>,
    summary_raw: Option<String>,
    summary_is_plain: bool,
    content_raw: Option<String>,
    content_is_plain: bool,
    author: Option<String>,
    published_raw: Option<String>,
    updated_raw: Option<String>,
    tags: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureKind {
    FeedTitle,
    FeedLink,
    EntryTitle,
    EntryId,
    EntryLink,
    EntrySummary,
    EntryContent,
    EntryAuthor,
    EntryPublished,
    EntryUpdated,
    EntryCategory,
}

struct CaptureState {
    kind: CaptureKind,
    target_depth: usize,
    raw_xhtml: bool,
    is_plain: bool,
    buf: String,
}

/// Parse RSS 2.0, RSS 1.0 (RDF), or Atom 1.0 XML bytes into a normalized [`ParsedFeed`].
pub fn parse_rss_or_atom(
    bytes: &[u8],
    http_content_type: &str,
    base_feed_url: &str,
    content_mode: FeedContentMode,
) -> Result<ParsedFeed> {
    let xml = decode_feed_bytes(bytes, http_content_type)?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(false);

    let mut format: Option<FeedFormat> = None;
    let mut feed_title = String::new();
    let mut feed_site_url: Option<String> = None;
    let mut stack: Vec<String> = Vec::new();
    let mut current_entry: Option<RawEntry> = None;
    let mut raw_entries: Vec<RawEntry> = Vec::new();
    let mut capture: Option<CaptureState> = None;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref elem)) => {
                let local = elem.name().local_name();
                let local_str = local.as_ref();
                let prefix = elem.name().prefix().map(|p| p.as_ref().to_owned());

                if stack.is_empty() {
                    format = match local_str.to_ascii_lowercase().as_str() {
                        "feed" => Some(FeedFormat::Atom),
                        "rss" | "rdf" => Some(FeedFormat::Rss),
                        other => {
                            return Err(IwError::validation(
                                "feed",
                                format!("unsupported XML root element <{other}>"),
                            ));
                        }
                    };
                }

                // If we are inside an XHTML content/summary block, serialize inner tags verbatim
                // so html_to_safe_markdown receives structured HTML rather than flattened text.
                if let Some(ref mut cap) = capture {
                    if cap.raw_xhtml {
                        append_start_tag(&mut cap.buf, elem, false);
                    }
                    stack.push(local_str.to_owned());
                    continue;
                }

                let parent = stack.last().cloned();
                let parent_ref = parent.as_deref();
                let fmt = format.unwrap_or(FeedFormat::Rss);
                stack.push(local_str.to_owned());
                let new_depth = stack.len();

                if is_entry_tag(fmt, local_str, parent_ref) {
                    current_entry = Some(RawEntry::default());
                    continue;
                }

                if let Some(ref mut entry) = current_entry {
                    if fmt == FeedFormat::Atom && local_str == "link" {
                        maybe_pick_atom_link(&mut entry.link, elem, base_feed_url);
                    } else if fmt == FeedFormat::Atom && local_str == "category" {
                        if let Some(term) =
                            attr_value(elem, "term").or_else(|| attr_value(elem, "label"))
                        {
                            push_unique_tag(&mut entry.tags, &term);
                        }
                    } else if let Some((kind, raw_xhtml, is_plain)) =
                        match_entry_field(fmt, parent_ref, prefix.as_deref(), local_str, elem)
                    {
                        capture = Some(CaptureState {
                            kind,
                            target_depth: new_depth,
                            raw_xhtml,
                            is_plain,
                            buf: String::new(),
                        });
                    }
                } else if matches!(
                    (fmt, parent_ref),
                    (FeedFormat::Atom, Some("feed")) | (FeedFormat::Rss, Some("channel"))
                ) {
                    match local_str {
                        "title" if feed_title.is_empty() => {
                            capture = Some(CaptureState {
                                kind: CaptureKind::FeedTitle,
                                target_depth: new_depth,
                                raw_xhtml: false,
                                is_plain: true,
                                buf: String::new(),
                            });
                        }
                        "link" => {
                            if fmt == FeedFormat::Atom {
                                maybe_pick_atom_link(&mut feed_site_url, elem, base_feed_url);
                            } else if feed_site_url.is_none() {
                                capture = Some(CaptureState {
                                    kind: CaptureKind::FeedLink,
                                    target_depth: new_depth,
                                    raw_xhtml: false,
                                    is_plain: true,
                                    buf: String::new(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(ref elem)) => {
                let local = elem.name().local_name();
                let local_str = local.as_ref();

                if let Some(ref mut cap) = capture {
                    if cap.raw_xhtml {
                        append_start_tag(&mut cap.buf, elem, true);
                    }
                    continue;
                }

                let parent = stack.last().map(String::as_str);
                let fmt = format.unwrap_or(FeedFormat::Rss);

                if let Some(ref mut entry) = current_entry {
                    if fmt == FeedFormat::Atom && local_str == "link" {
                        maybe_pick_atom_link(&mut entry.link, elem, base_feed_url);
                    } else if fmt == FeedFormat::Atom && local_str == "category" {
                        if let Some(term) =
                            attr_value(elem, "term").or_else(|| attr_value(elem, "label"))
                        {
                            push_unique_tag(&mut entry.tags, &term);
                        }
                    }
                } else if fmt == FeedFormat::Atom && parent == Some("feed") && local_str == "link" {
                    maybe_pick_atom_link(&mut feed_site_url, elem, base_feed_url);
                }
            }
            Ok(Event::Text(ref text)) => {
                if let Some(ref mut cap) = capture {
                    cap.buf.push_str(&text.xml10_content());
                }
            }
            Ok(Event::CData(ref cdata)) => {
                if let Some(ref mut cap) = capture {
                    cap.buf.push_str(&cdata.xml10_content());
                }
            }
            Ok(Event::GeneralRef(ref reference)) => {
                if let Some(ref mut cap) = capture {
                    let name = reference.xml10_content();
                    if cap.raw_xhtml {
                        cap.buf.push('&');
                        cap.buf.push_str(&name);
                        cap.buf.push(';');
                    } else {
                        push_xml_reference(&mut cap.buf, &name);
                    }
                }
            }
            Ok(Event::End(ref elem)) => {
                let local = elem.name().local_name();
                let local_str = local.as_ref();
                let closing_depth = stack.len();

                let finished_capture = match capture.as_ref() {
                    Some(cap) if cap.target_depth == closing_depth => capture.take(),
                    Some(_) => {
                        if let Some(ref mut cap) = capture {
                            if cap.raw_xhtml {
                                cap.buf.push_str("</");
                                cap.buf.push_str(local_str);
                                cap.buf.push('>');
                            }
                        }
                        None
                    }
                    None => None,
                };

                if let Some(cap) = finished_capture {
                    apply_capture(
                        cap,
                        &mut feed_title,
                        &mut feed_site_url,
                        current_entry.as_mut(),
                        base_feed_url,
                    );
                }

                let popped = stack.pop();
                let fmt = format.unwrap_or(FeedFormat::Rss);
                let parent_after_pop = stack.last().map(String::as_str);

                if current_entry.is_some()
                    && popped.as_deref() == Some(entry_tag_name(fmt))
                    && is_entry_tag(fmt, local_str, parent_after_pop)
                {
                    if let Some(entry) = current_entry.take() {
                        raw_entries.push(entry);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(IwError::validation(
                    "feed",
                    format!("malformed feed XML: {e}"),
                ));
            }
            _ => {}
        }
    }

    let fmt =
        format.ok_or_else(|| IwError::validation("feed", "feed XML contained no root element"))?;
    let kind = match fmt {
        FeedFormat::Rss | FeedFormat::Atom => SubscriptionKind::RssAtom,
    };

    let normalized_feed_title = clean_title_text(&feed_title, base_feed_url);
    let entries = raw_entries
        .into_iter()
        .map(|raw| finalize_entry(raw, kind, base_feed_url, content_mode))
        .collect();

    Ok(ParsedFeed {
        kind,
        title: normalized_feed_title,
        site_url: feed_site_url,
        entries,
    })
}

fn entry_tag_name(fmt: FeedFormat) -> &'static str {
    match fmt {
        FeedFormat::Rss => "item",
        FeedFormat::Atom => "entry",
    }
}

fn is_entry_tag(fmt: FeedFormat, local: &str, parent: Option<&str>) -> bool {
    match fmt {
        FeedFormat::Rss => local == "item" && matches!(parent, Some("channel" | "RDF" | "rdf")),
        FeedFormat::Atom => local == "entry" && parent == Some("feed"),
    }
}

fn match_entry_field(
    fmt: FeedFormat,
    parent: Option<&str>,
    prefix: Option<&str>,
    local: &str,
    elem: &BytesStart<'_>,
) -> Option<(CaptureKind, bool, bool)> {
    match fmt {
        FeedFormat::Rss => {
            if parent != Some("item") {
                return None;
            }
            match (prefix, local) {
                (_, "title") => Some((CaptureKind::EntryTitle, false, true)),
                (_, "guid") => Some((CaptureKind::EntryId, false, true)),
                (_, "link") => Some((CaptureKind::EntryLink, false, true)),
                (Some("content"), "encoded") => Some((CaptureKind::EntryContent, false, false)),
                (_, "description") => Some((CaptureKind::EntrySummary, false, false)),
                (Some("dc"), "creator") | (_, "author") => {
                    Some((CaptureKind::EntryAuthor, false, true))
                }
                (Some("dc"), "date") | (_, "pubDate") => {
                    Some((CaptureKind::EntryPublished, false, true))
                }
                (_, "category") => Some((CaptureKind::EntryCategory, false, true)),
                _ => None,
            }
        }
        FeedFormat::Atom => match (parent, local) {
            (Some("entry"), "title") => Some((CaptureKind::EntryTitle, false, false)),
            (Some("entry"), "id") => Some((CaptureKind::EntryId, false, true)),
            (Some("entry"), "summary") => {
                let ty = attr_value(elem, "type").unwrap_or_default();
                let is_xhtml = ty.eq_ignore_ascii_case("xhtml");
                let is_plain = ty.eq_ignore_ascii_case("text");
                Some((CaptureKind::EntrySummary, is_xhtml, is_plain))
            }
            (Some("entry"), "content") => {
                let ty = attr_value(elem, "type").unwrap_or_default();
                let is_xhtml = ty.eq_ignore_ascii_case("xhtml");
                let is_plain = ty.eq_ignore_ascii_case("text");
                Some((CaptureKind::EntryContent, is_xhtml, is_plain))
            }
            (Some("author"), "name") => Some((CaptureKind::EntryAuthor, false, true)),
            (Some("entry"), "published") => Some((CaptureKind::EntryPublished, false, true)),
            (Some("entry"), "updated") => Some((CaptureKind::EntryUpdated, false, true)),
            (Some("entry"), "category") => Some((CaptureKind::EntryCategory, false, true)),
            _ => None,
        },
    }
}

fn apply_capture(
    cap: CaptureState,
    feed_title: &mut String,
    feed_site_url: &mut Option<String>,
    entry: Option<&mut RawEntry>,
    base_feed_url: &str,
) {
    let trimmed = cap.buf.trim();
    match cap.kind {
        CaptureKind::FeedTitle => {
            if feed_title.is_empty() && !trimmed.is_empty() {
                *feed_title = trimmed.to_owned();
            }
        }
        CaptureKind::FeedLink => {
            if feed_site_url.is_none() && !trimmed.is_empty() {
                *feed_site_url = resolve_relative_url(base_feed_url, trimmed);
            }
        }
        CaptureKind::EntryTitle => {
            if let Some(entry) = entry {
                if entry.title.is_empty() && !trimmed.is_empty() {
                    entry.title = trimmed.to_owned();
                }
            }
        }
        CaptureKind::EntryId => {
            if let Some(entry) = entry {
                if entry.guid.is_none() && !trimmed.is_empty() {
                    entry.guid = Some(trimmed.to_owned());
                }
            }
        }
        CaptureKind::EntryLink => {
            if let Some(entry) = entry {
                if entry.link.is_none() && !trimmed.is_empty() {
                    entry.link = resolve_relative_url(base_feed_url, trimmed);
                }
            }
        }
        CaptureKind::EntrySummary => {
            if let Some(entry) = entry {
                if entry.summary_raw.is_none() && !trimmed.is_empty() {
                    entry.summary_raw = Some(trimmed.to_owned());
                    entry.summary_is_plain = cap.is_plain;
                }
            }
        }
        CaptureKind::EntryContent => {
            if let Some(entry) = entry {
                if entry.content_raw.is_none() && !trimmed.is_empty() {
                    entry.content_raw = Some(trimmed.to_owned());
                    entry.content_is_plain = cap.is_plain;
                }
            }
        }
        CaptureKind::EntryAuthor => {
            if let Some(entry) = entry {
                if entry.author.is_none() && !trimmed.is_empty() {
                    entry.author = Some(trimmed.to_owned());
                }
            }
        }
        CaptureKind::EntryPublished => {
            if let Some(entry) = entry {
                if entry.published_raw.is_none() && !trimmed.is_empty() {
                    entry.published_raw = Some(trimmed.to_owned());
                }
            }
        }
        CaptureKind::EntryUpdated => {
            if let Some(entry) = entry {
                if entry.updated_raw.is_none() && !trimmed.is_empty() {
                    entry.updated_raw = Some(trimmed.to_owned());
                }
            }
        }
        CaptureKind::EntryCategory => {
            if let Some(entry) = entry {
                push_unique_tag(&mut entry.tags, trimmed);
            }
        }
    }
}

fn finalize_entry(
    raw: RawEntry,
    kind: SubscriptionKind,
    base_feed_url: &str,
    content_mode: FeedContentMode,
) -> FetchedEntry {
    let canonical_url = raw
        .link
        .as_deref()
        .and_then(|u| normalize_canonical_url(u).ok())
        .or(raw.link.clone());

    let published_at = raw
        .published_raw
        .as_deref()
        .and_then(parse_feed_datetime)
        .or_else(|| raw.updated_raw.as_deref().and_then(parse_feed_datetime));

    let link_base = raw.link.as_deref().or(Some(base_feed_url));

    let render_block = |text: &str, is_plain: bool| -> String {
        if is_plain {
            clean_plain_text(text)
        } else {
            html_to_safe_markdown(text, link_base)
        }
    };

    let content_md = raw
        .content_raw
        .as_deref()
        .map(|s| render_block(s, raw.content_is_plain))
        .filter(|s| !s.is_empty());
    let summary_md = raw
        .summary_raw
        .as_deref()
        .map(|s| render_block(s, raw.summary_is_plain))
        .filter(|s| !s.is_empty());

    let fallback_title = clean_title_text(
        &raw.title,
        canonical_url.as_deref().unwrap_or(base_feed_url),
    );

    let (body_markdown, summary) = match (content_md, summary_md) {
        (Some(body), Some(sum)) => (body, Some(clamp_summary(&sum))),
        (Some(body), None) => {
            let sum = clamp_summary(&body);
            (body, (!sum.is_empty()).then_some(sum))
        }
        (None, Some(sum)) => (sum.clone(), Some(clamp_summary(&sum))),
        (None, None) => {
            let fallback_body = match canonical_url.as_deref() {
                Some(url) => format!("[{fallback_title}]({url})"),
                None => fallback_title.clone(),
            };
            (fallback_body, None)
        }
    };

    let external_raw = raw
        .guid
        .filter(|s| !s.is_empty())
        .or_else(|| canonical_url.clone())
        .unwrap_or_else(|| {
            let ts = published_at.map(|t| t.timestamp()).unwrap_or(0);
            format!(
                "hash:{}",
                content_hash_sha256(&format!("{fallback_title}\n{ts}"))
            )
        });
    let external_id = normalize_external_key(&external_raw);

    let needs_full_fetch = content_mode == FeedContentMode::FullArticle && canonical_url.is_some();

    let content_hash = content_hash_sha256(&format!(
        "{fallback_title}\n{body_markdown}\n{}",
        canonical_url.as_deref().unwrap_or("")
    ));

    let author = raw
        .author
        .as_deref()
        .map(clean_plain_text)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(128).collect::<String>());

    let mut metadata = JsonMap::new();
    metadata.insert(
        "feedKind".to_owned(),
        Value::String(kind.as_str().to_owned()),
    );
    metadata.insert("externalId".to_owned(), Value::String(external_id.clone()));
    if let Some(ref pub_at) = published_at {
        metadata.insert("publishedAt".to_owned(), Value::String(pub_at.to_rfc3339()));
    }
    if let Some(ref a) = author {
        metadata.insert("author".to_owned(), Value::String(a.clone()));
    }
    if !raw.tags.is_empty() {
        metadata.insert("tags".to_owned(), json!(raw.tags));
    }

    FetchedEntry {
        external_id,
        content_hash,
        title: fallback_title,
        body_markdown,
        summary,
        canonical_url,
        published_at,
        author,
        item_type: ItemType::Webpage,
        needs_full_fetch,
        metadata,
        attachments: Vec::new(),
    }
}

pub(crate) fn clean_title_text(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let stripped = if trimmed.contains('<') && trimmed.contains('>') {
        let frag = scraper::Html::parse_fragment(trimmed);
        frag.root_element().text().collect::<Vec<_>>().join(" ")
    } else {
        trimmed.to_owned()
    };
    let single_line = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
    let chosen = if single_line.is_empty() {
        fallback
    } else {
        single_line.as_str()
    };
    chosen
        .chars()
        .take(limits::MAX_TITLE_LENGTH)
        .collect::<String>()
}

pub(crate) fn clamp_summary(text: &str) -> String {
    let single = text.split_whitespace().collect::<Vec<_>>().join(" ");
    single.chars().take(400).collect()
}

pub(crate) fn push_unique_tag(tags: &mut Vec<String>, raw: &str) {
    let cleaned = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() || cleaned.chars().count() > 64 || tags.len() >= 16 {
        return;
    }
    if !tags
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&cleaned))
    {
        tags.push(cleaned);
    }
}

fn maybe_pick_atom_link(slot: &mut Option<String>, elem: &BytesStart<'_>, base_url: &str) {
    let rel = attr_value(elem, "rel").unwrap_or_else(|| "alternate".to_owned());
    let is_alternate = rel
        .split_whitespace()
        .any(|token| token.eq_ignore_ascii_case("alternate"));
    if !is_alternate {
        return;
    }
    if slot.is_some() {
        return;
    }
    if let Some(href) = attr_value(elem, "href") {
        *slot = resolve_relative_url(base_url, &href);
    }
}

fn attr_value(elem: &BytesStart<'_>, name: &str) -> Option<String> {
    for attr in elem.attributes().flatten() {
        if attr.key.local_name().as_ref().eq_ignore_ascii_case(name) {
            let val = quick_xml::escape::unescape(attr.value.as_ref()).ok()?;
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

fn append_start_tag(out: &mut String, elem: &BytesStart<'_>, empty: bool) {
    out.push('<');
    out.push_str(elem.name().local_name().as_ref());
    for attr in elem.attributes().flatten() {
        let local_key = attr.key.local_name();
        let key = local_key.as_ref();
        if key.eq_ignore_ascii_case("xmlns") || key.starts_with("xmlns:") {
            continue;
        }
        if let Ok(val) = quick_xml::escape::unescape(attr.value.as_ref()) {
            out.push(' ');
            out.push_str(key);
            out.push_str("=\"");
            for ch in val.chars() {
                match ch {
                    '&' => out.push_str("&amp;"),
                    '<' => out.push_str("&lt;"),
                    '>' => out.push_str("&gt;"),
                    '"' => out.push_str("&quot;"),
                    _ => out.push(ch),
                }
            }
            out.push('"');
        }
    }
    if empty {
        out.push_str(" />");
    } else {
        out.push('>');
    }
}

pub(crate) fn push_xml_reference(out: &mut String, name: &str) {
    match name {
        "amp" => out.push('&'),
        "lt" => out.push('<'),
        "gt" => out.push('>'),
        "quot" => out.push('"'),
        "apos" => out.push('\''),
        _ => {
            let code = name
                .strip_prefix("#x")
                .or_else(|| name.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| {
                    name.strip_prefix('#')
                        .and_then(|dec| dec.parse::<u32>().ok())
                });
            match code.and_then(char::from_u32) {
                Some(ch) => out.push(ch),
                None => {
                    out.push('&');
                    out.push_str(name);
                    out.push(';');
                }
            }
        }
    }
}
