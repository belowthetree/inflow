//! OPML 1.0 / 2.0 import parser and export renderer with byte and feed-count limits.

use std::collections::{BTreeMap, HashSet};

use inflow_domain::limits;
use inflow_domain::{IwError, Result};
use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use serde::{Deserialize, Serialize};

use crate::feed::rss_atom::decode_feed_bytes;
use crate::url::{normalize_canonical_url, normalize_http_url_trimmed};

/// One feed subscription entry parsed from an imported OPML document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpmlOutlineEntry {
    pub title: String,
    pub feed_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_url: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
}

/// One local feed subscription prepared for OPML export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpmlExportEntry {
    pub name: String,
    pub feed_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

enum OutlineFrame {
    Group(Option<String>),
    Feed,
}

/// Parse an OPML document (`<= MAX_OPML_BYTES`), deduplicating normalized feed URLs
/// and rejecting files exceeding `MAX_OPML_FEEDS`.
pub fn parse_opml(bytes: &[u8]) -> Result<Vec<OpmlOutlineEntry>> {
    if bytes.is_empty() {
        return Err(IwError::validation("opml", "OPML content is empty"));
    }
    if bytes.len() > limits::MAX_OPML_BYTES {
        return Err(IwError::validation(
            "opml",
            format!(
                "OPML exceeds maximum size of {} bytes",
                limits::MAX_OPML_BYTES
            ),
        ));
    }

    let xml = decode_feed_bytes(bytes, "application/xml")?;
    let mut reader = Reader::from_str(&xml);
    reader.config_mut().trim_text(true);

    let mut stack: Vec<OutlineFrame> = Vec::new();
    let mut entries: Vec<OpmlOutlineEntry> = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref elem)) => {
                if elem
                    .name()
                    .local_name()
                    .as_ref()
                    .eq_ignore_ascii_case("outline")
                {
                    if let Some(entry) = try_parse_feed_outline(elem, &stack)? {
                        push_deduped(&mut entries, &mut seen_urls, entry)?;
                        stack.push(OutlineFrame::Feed);
                    } else {
                        let group_name = outline_title_or_text(elem);
                        stack.push(OutlineFrame::Group(group_name));
                    }
                }
            }
            Ok(Event::Empty(ref elem)) => {
                if elem
                    .name()
                    .local_name()
                    .as_ref()
                    .eq_ignore_ascii_case("outline")
                {
                    if let Some(entry) = try_parse_feed_outline(elem, &stack)? {
                        push_deduped(&mut entries, &mut seen_urls, entry)?;
                    }
                }
            }
            Ok(Event::End(ref elem)) => {
                if elem
                    .name()
                    .local_name()
                    .as_ref()
                    .eq_ignore_ascii_case("outline")
                {
                    stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(IwError::validation(
                    "opml",
                    format!("malformed OPML XML: {e}"),
                ));
            }
            _ => {}
        }
    }

    Ok(entries)
}

fn try_parse_feed_outline(
    elem: &BytesStart<'_>,
    stack: &[OutlineFrame],
) -> Result<Option<OpmlOutlineEntry>> {
    let Some(xml_url_raw) = attr_ci(elem, "xmlUrl") else {
        return Ok(None);
    };
    let Ok(feed_url) = normalize_http_url_trimmed(&xml_url_raw) else {
        // Ignore outlines with non-HTTP(S) schemes safely instead of failing a whole import.
        return Ok(None);
    };

    let site_url = attr_ci(elem, "htmlUrl")
        .as_deref()
        .and_then(|u| normalize_http_url_trimmed(u).ok());

    let title = outline_title_or_text(elem)
        .unwrap_or_else(|| feed_url.clone())
        .chars()
        .take(limits::MAX_TITLE_LENGTH)
        .collect();

    let mut tags: Vec<String> = Vec::new();
    for frame in stack {
        if let OutlineFrame::Group(Some(group_name)) = frame {
            if !tags.iter().any(|t| t.eq_ignore_ascii_case(group_name)) {
                tags.push(group_name.clone());
            }
        }
    }

    Ok(Some(OpmlOutlineEntry {
        title,
        feed_url,
        site_url,
        tags,
    }))
}

fn push_deduped(
    entries: &mut Vec<OpmlOutlineEntry>,
    seen_urls: &mut HashSet<String>,
    entry: OpmlOutlineEntry,
) -> Result<()> {
    let canonical =
        normalize_canonical_url(&entry.feed_url).unwrap_or_else(|_| entry.feed_url.clone());
    if !seen_urls.insert(canonical) {
        return Ok(());
    }
    if entries.len() >= limits::MAX_OPML_FEEDS {
        return Err(IwError::validation(
            "opml",
            format!(
                "OPML contains more than {} unique feeds",
                limits::MAX_OPML_FEEDS
            ),
        ));
    }
    entries.push(entry);
    Ok(())
}

fn outline_title_or_text(elem: &BytesStart<'_>) -> Option<String> {
    attr_ci(elem, "title")
        .or_else(|| attr_ci(elem, "text"))
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(64).collect())
}

fn attr_ci(elem: &BytesStart<'_>, target: &str) -> Option<String> {
    for attr in elem.attributes().flatten() {
        if attr.key.local_name().as_ref().eq_ignore_ascii_case(target) {
            let val = quick_xml::escape::unescape(attr.value.as_ref()).ok()?;
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Render an OPML 2.0 XML document grouping entries that carry a folder `group`.
#[must_use]
pub fn render_opml(entries: &[OpmlExportEntry]) -> String {
    let mut ungrouped: Vec<&OpmlExportEntry> = Vec::new();
    let mut grouped: BTreeMap<&str, Vec<&OpmlExportEntry>> = BTreeMap::new();

    for entry in entries {
        match entry
            .group
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(group) => grouped.entry(group).or_default().push(entry),
            None => ungrouped.push(entry),
        }
    }

    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<opml version=\"2.0\">\n  <head>\n    <title>inflow Subscriptions</title>\n  </head>\n  <body>\n",
    );

    for entry in ungrouped {
        push_feed_outline(&mut out, entry, "    ");
    }
    for (group, group_entries) in grouped {
        let g = escape_xml_attr(group);
        out.push_str(&format!("    <outline text=\"{g}\" title=\"{g}\">\n"));
        for entry in group_entries {
            push_feed_outline(&mut out, entry, "      ");
        }
        out.push_str("    </outline>\n");
    }

    out.push_str("  </body>\n</opml>\n");
    out
}

fn push_feed_outline(out: &mut String, entry: &OpmlExportEntry, indent: &str) {
    let title = escape_xml_attr(&entry.name);
    let xml_url = escape_xml_attr(&entry.feed_url);
    out.push_str(&format!(
        "{indent}<outline type=\"rss\" text=\"{title}\" title=\"{title}\" xmlUrl=\"{xml_url}\""
    ));
    if let Some(site) = entry
        .site_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.push_str(&format!(" htmlUrl=\"{}\"", escape_xml_attr(site)));
    }
    out.push_str(" />\n");
}

fn escape_xml_attr(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' | '\n' => out.push(' '),
            other => out.push(other),
        }
    }
    out
}
