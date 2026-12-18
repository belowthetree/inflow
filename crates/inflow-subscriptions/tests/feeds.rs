use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::Utc;
use inflow_domain::enums::SubscriptionKind;
use inflow_domain::limits;
use inflow_domain::Result;
use inflow_subscriptions::{
    discover_feeds, html_to_safe_markdown, normalize_canonical_url, parse_feed_datetime,
    parse_feed_payload, parse_opml, partition_pending_entries,
    partition_pending_entries_with_updates, render_opml, resolve_relative_url, FeedConnector,
    FeedContentMode, FeedCursor, FetchBatchOutcome, FetchNetworkPolicy, FetchedEntry,
    HttpFetchOutcome, HttpFetchRequest, OpmlExportEntry, SeenEntryState, SubscriptionConnector,
    SubscriptionCredential, SubscriptionFilterRules, SubscriptionHttpTransport, SyncCursor,
    SyncFetchOptions,
};
use serde_json::json;

struct MockTransport {
    responses: HashMap<String, HttpFetchOutcome>,
    requests: Mutex<Vec<HttpFetchRequest>>,
}

impl MockTransport {
    fn new(responses: HashMap<String, HttpFetchOutcome>) -> Self {
        Self {
            responses,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<HttpFetchRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl SubscriptionHttpTransport for MockTransport {
    fn fetch(&self, req: HttpFetchRequest) -> Result<HttpFetchOutcome> {
        let url = req.url.clone();
        self.requests.lock().expect("lock").push(req);
        Ok(self
            .responses
            .get(&url)
            .cloned()
            .unwrap_or(HttpFetchOutcome::Gone))
    }
}

#[test]
fn canonical_url_and_relative_resolution() {
    assert_eq!(
        normalize_canonical_url("https://EXAMPLE.com:443/posts/one/?utm_source=rss&b=2&a=1#sec")
            .unwrap(),
        "https://example.com/posts/one?a=1&b=2"
    );
    assert_eq!(
        normalize_canonical_url("http://blog.example.com:80/").unwrap(),
        "http://blog.example.com/"
    );
    assert_eq!(
        resolve_relative_url("https://blog.example.com/posts/index.html", "../feed.xml").as_deref(),
        Some("https://blog.example.com/feed.xml")
    );
    assert!(resolve_relative_url("https://blog.example.com/", "javascript:alert(1)").is_none());
}

#[test]
fn html_sanitizer_strips_unsafe_elements_and_tracking_pixels() {
    let raw = r#"
        <h2>Hello <em>World</em></h2>
        <script>alert('xss')</script>
        <iframe src="https://evil.test"></iframe>
        <p onclick="steal()">Visit <a href="/docs/start">Docs</a> or <a href="javascript:void(0)">bad</a>.</p>
        <img src="https://tracker.example/pixel.gif" width="1" height="1" alt="" />
        <img src="https://cdn.example/cover.png" width="600" height="400" alt="Cover" />
        <p style="display:none">Hidden spam</p>
        <ul><li>First item</li><li>Second item</li></ul>
    "#;
    let md = html_to_safe_markdown(raw, Some("https://example.com/blog/"));
    assert!(md.contains("## Hello *World*"), "md={md}");
    assert!(
        md.contains("[Docs](https://example.com/docs/start)"),
        "md={md}"
    );
    assert!(
        md.contains("![Cover](https://cdn.example/cover.png)"),
        "md={md}"
    );
    assert!(!md.contains("alert("), "md={md}");
    assert!(!md.contains("evil.test"), "md={md}");
    assert!(!md.contains("javascript:"), "md={md}");
    assert!(!md.contains("pixel.gif"), "md={md}");
    assert!(!md.contains("Hidden spam"), "md={md}");
    assert!(
        md.contains("- First item") && md.contains("- Second item"),
        "md={md}"
    );
}

#[test]
fn rss2_with_nested_image_and_gbk_charset_parses_cleanly() {
    let utf8_xml = r#"<?xml version="1.0" encoding="GB18030"?>
<rss version="2.0" xmlns:content="http://purl.org/rss/1.0/modules/content/" xmlns:dc="http://purl.org/dc/elements/1.1/">
  <channel>
    <title>中文技术周刊 &amp; 笔记</title>
    <link>https://weekly.example.cn</link>
    <image><title>Should Not Overwrite Channel Title</title><url>https://weekly.example.cn/logo.png</url></image>
    <item>
      <guid>post-1</guid>
      <title>第一期：系统设计</title>
      <link>https://weekly.example.cn/p/1?utm_medium=rss</link>
      <dc:creator>张工</dc:creator>
      <pubDate>Wed, 01 Apr 2026 08:00:00 +0000</pubDate>
      <category>Architecture</category>
      <description><![CDATA[<p>简要摘要 &amp; 介绍</p>]]></description>
      <content:encoded><![CDATA[<p>正文内容包含<a href="/ref">参考链接</a>。</p>]]></content:encoded>
    </item>
  </channel>
</rss>"#;
    let (gb_bytes, _, _) = encoding_rs::GB18030.encode(utf8_xml);
    let parsed = parse_feed_payload(
        &gb_bytes,
        "application/rss+xml",
        "https://weekly.example.cn/rss.xml",
        FeedContentMode::FullArticle,
    )
    .expect("parse GB18030 RSS");

    assert_eq!(parsed.kind, SubscriptionKind::RssAtom);
    assert_eq!(parsed.title, "中文技术周刊 & 笔记");
    assert_eq!(parsed.entries.len(), 1);
    let entry = &parsed.entries[0];
    assert_eq!(entry.external_id, "post-1");
    assert_eq!(entry.title, "第一期：系统设计");
    assert_eq!(
        entry.canonical_url.as_deref(),
        Some("https://weekly.example.cn/p/1")
    );
    assert_eq!(entry.author.as_deref(), Some("张工"));
    assert!(entry.needs_full_fetch);
    assert!(entry
        .body_markdown
        .contains("[参考链接](https://weekly.example.cn/ref)"));
    assert!(entry.summary.as_deref().unwrap_or("").contains("简要摘要"));
    assert!(entry.published_at.is_some());
}

#[test]
fn rss1_rdf_atom_and_json_feed_all_parse() {
    let rdf = br#"<?xml version="1.0" encoding="utf-8"?>
    <rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#" xmlns="http://purl.org/rss/1.0/">
      <channel><title>RDF Feed</title><link>https://rdf.example</link></channel>
      <item>
        <title>RDF Item</title>
        <link>https://rdf.example/1</link>
        <description>Body here</description>
      </item>
    </rdf:RDF>"#;
    let parsed_rdf = parse_feed_payload(
        rdf,
        "application/xml",
        "https://rdf.example/rss",
        FeedContentMode::FeedContent,
    )
    .expect("parse RDF");
    assert_eq!(parsed_rdf.kind, SubscriptionKind::RssAtom);
    assert_eq!(parsed_rdf.entries.len(), 1);
    assert_eq!(parsed_rdf.entries[0].title, "RDF Item");

    let atom = br#"<?xml version="1.0" encoding="utf-8"?>
    <feed xmlns="http://www.w3.org/2005/Atom">
      <title>Atom Blog</title>
      <link rel="self" href="https://atom.example/feed.xml" />
      <link rel="alternate" href="https://atom.example/" />
      <entry>
        <id>urn:uuid:atom-1</id>
        <title>Atom Entry</title>
        <link rel="alternate" href="/posts/atom-1" />
        <updated>2026-04-02T10:00:00Z</updated>
        <author><name>Alice</name></author>
        <category term="rust" />
        <content type="xhtml"><div xmlns="http://www.w3.org/1999/xhtml"><p>XHTML <strong>Body</strong></p></div></content>
      </entry>
    </feed>"#;
    let parsed_atom = parse_feed_payload(
        atom,
        "application/atom+xml",
        "https://atom.example/feed.xml",
        FeedContentMode::FeedContent,
    )
    .expect("parse Atom");
    assert_eq!(parsed_atom.kind, SubscriptionKind::RssAtom);
    assert_eq!(parsed_atom.title, "Atom Blog");
    assert_eq!(
        parsed_atom.site_url.as_deref(),
        Some("https://atom.example/")
    );
    assert_eq!(parsed_atom.entries[0].external_id, "urn:uuid:atom-1");
    assert_eq!(
        parsed_atom.entries[0].canonical_url.as_deref(),
        Some("https://atom.example/posts/atom-1")
    );
    assert!(parsed_atom.entries[0]
        .body_markdown
        .contains("XHTML **Body**"));

    let jf = br#"{
      "version": "https://jsonfeed.org/version/1.1",
      "title": "JSON Updates",
      "home_page_url": "https://jf.example/",
      "items": [{
        "id": "jf-1",
        "url": "https://jf.example/hello",
        "title": "Hello JSON Feed",
        "content_text": "Plain content body",
        "date_published": "2026-04-03T12:00:00+08:00",
        "authors": [{"name": "Bob"}],
        "tags": ["news"]
      }]
    }"#;
    let parsed_jf = parse_feed_payload(
        jf,
        "application/feed+json",
        "https://jf.example/feed.json",
        FeedContentMode::FeedContent,
    )
    .expect("parse JSON Feed");
    assert_eq!(parsed_jf.kind, SubscriptionKind::JsonFeed);
    assert_eq!(parsed_jf.entries[0].author.as_deref(), Some("Bob"));
    assert_eq!(parsed_jf.entries[0].body_markdown, "Plain content body");
}

#[test]
fn discovery_strips_auth_for_cross_origin_candidate_links() {
    let html = br#"<html><head>
        <link rel="alternate" type="application/atom+xml" href="https://cdn-other.example/atom.xml" />
        <link rel="alternate" type="application/rss+xml" href="/local-rss.xml" />
    </head><body>Blog</body></html>"#;
    let rss = br#"<rss version="2.0"><channel><title>Discovered</title><item><title>T1</title><link>https://site.example/1</link></item></channel></rss>"#;

    let mut responses = HashMap::new();
    responses.insert(
        "https://site.example/".to_owned(),
        HttpFetchOutcome::Ok {
            final_url: "https://site.example/".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html.to_vec(),
        },
    );
    responses.insert(
        "https://cdn-other.example/atom.xml".to_owned(),
        HttpFetchOutcome::Gone,
    );
    responses.insert(
        "https://site.example/local-rss.xml".to_owned(),
        HttpFetchOutcome::Ok {
            final_url: "https://site.example/local-rss.xml".to_owned(),
            permanent_redirect_url: None,
            content_type: "application/rss+xml".to_owned(),
            etag: None,
            last_modified: None,
            body: rss.to_vec(),
        },
    );

    let transport = MockTransport::new(responses);
    let cred = SubscriptionCredential::HttpBearer {
        header_name: None,
        token: "secret-tok".to_owned(),
    };
    let found = discover_feeds(
        &transport,
        "https://site.example/",
        FetchNetworkPolicy::PublicOnly,
        Some(&cred),
    )
    .expect("discover");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].feed_url, "https://site.example/local-rss.xml");

    let reqs = transport.recorded();
    let cross_origin_req = reqs
        .iter()
        .find(|r| r.url == "https://cdn-other.example/atom.xml")
        .expect("cross-origin request recorded");
    assert!(cross_origin_req.auth_header.is_none());
    let same_origin_req = reqs
        .iter()
        .find(|r| r.url == "https://site.example/local-rss.xml")
        .expect("same-origin request recorded");
    assert!(same_origin_req.auth_header.is_some());
}

#[test]
fn partition_drains_large_backlog_oldest_first_without_starvation() {
    let weekdays = ["Wed", "Thu", "Fri", "Sat", "Sun"];
    let entries: Vec<_> = (1..=5)
        .map(|i| {
            let wd = weekdays[i - 1];
            let mut parsed = parse_feed_payload(
                format!(
                    r#"<rss version="2.0"><channel><title>F</title><item><guid>id-{i}</guid><title>Post {i}</title><pubDate>{wd}, 0{i} Apr 2026 00:00:00 +0000</pubDate></item></channel></rss>"#
                ).as_bytes(),
                "application/xml",
                "https://feed.example/rss",
                FeedContentMode::FeedContent,
            ).unwrap();
            parsed.entries.pop().unwrap()
        })
        .collect();

    // Reverse feed order (newest first in XML, e.g. id-5..id-1)
    let reversed: Vec<_> = entries.into_iter().rev().collect();
    let mut seen: HashSet<String> = HashSet::new();

    // Pass 1 incremental (cap 2): should process id-1, id-2 and signal has_more = true.
    let p1 = partition_pending_entries(reversed.clone(), &seen, false, 2);
    let ids1: Vec<_> = p1
        .to_process
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    assert_eq!(ids1, vec!["id-1", "id-2"]);
    assert!(p1.has_more);
    for id in ids1 {
        seen.insert(id.to_owned());
    }

    // Pass 2 incremental (cap 2): should advance to id-3, id-4, still has_more = true.
    let p2 = partition_pending_entries(reversed.clone(), &seen, false, 2);
    let ids2: Vec<_> = p2
        .to_process
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    assert_eq!(ids2, vec!["id-3", "id-4"]);
    assert!(p2.has_more);
    for id in ids2 {
        seen.insert(id.to_owned());
    }

    // Pass 3 incremental (cap 2): finishes id-5, has_more = false.
    let p3 = partition_pending_entries(reversed.clone(), &seen, false, 2);
    let ids3: Vec<_> = p3
        .to_process
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    assert_eq!(ids3, vec!["id-5"]);
    assert!(!p3.has_more);

    // Initial sync with cap 2: takes newest 2 (id-5, id-4), skips id-3, id-2, id-1, has_more = false.
    let init = partition_pending_entries(reversed, &HashSet::new(), true, 2);
    let init_ids: Vec<_> = init
        .to_process
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    let skipped_ids: Vec<_> = init
        .skipped_initial
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    assert_eq!(init_ids, vec!["id-5", "id-4"]);
    assert_eq!(skipped_ids.len(), 3);
    assert!(!init.has_more);
}

#[test]
fn partition_pending_entries_with_updates_tracks_content_hash_changes() {
    let mk = |id: &str, hash: &str, ts: i64| FetchedEntry {
        external_id: id.to_owned(),
        canonical_url: None,
        title: format!("Title {id}"),
        body_markdown: format!("Body {hash}"),
        summary: None,
        author: None,
        published_at: Some(chrono::DateTime::from_timestamp(ts, 0).unwrap()),
        item_type: inflow_domain::enums::ItemType::Webpage,
        content_hash: hash.to_owned(),
        needs_full_fetch: false,
        metadata: serde_json::Map::new(),
        attachments: Vec::new(),
    };

    let entries = vec![
        mk("unchanged", "h1", 1_700_000_000),
        mk("updated", "h2-new", 1_700_000_050),
        mk("skip-even-if-changed", "h3-new", 1_700_000_080),
        mk("brand-new", "h4", 1_700_000_100),
    ];
    let mut seen = HashMap::new();
    seen.insert(
        "unchanged".to_owned(),
        SeenEntryState::UpdateIfChanged("h1".to_owned()),
    );
    seen.insert(
        "updated".to_owned(),
        SeenEntryState::UpdateIfChanged("h2-old".to_owned()),
    );
    seen.insert("skip-even-if-changed".to_owned(), SeenEntryState::Skip);

    let p = partition_pending_entries_with_updates(entries, &seen, false, 10);
    let ids: Vec<_> = p
        .to_process
        .iter()
        .map(|e| e.external_id.as_str())
        .collect();
    assert_eq!(ids, vec!["updated", "brand-new"]);
    assert!(!p.has_more);
}

#[test]
fn opml_roundtrip_dedup_groups_and_limits() {
    let xml = render_opml(&[
        OpmlExportEntry {
            name: "Ungrouped & Direct".to_owned(),
            feed_url: "https://a.example/feed.xml".to_owned(),
            site_url: Some("https://a.example".to_owned()),
            group: None,
        },
        OpmlExportEntry {
            name: "Rust Blog".to_owned(),
            feed_url: "https://rust.example/atom.xml".to_owned(),
            site_url: None,
            group: Some("Tech".to_owned()),
        },
        OpmlExportEntry {
            name: "Duplicate Rust Blog".to_owned(),
            feed_url: "https://RUST.example:443/atom.xml?utm_source=x".to_owned(),
            site_url: None,
            group: Some("Tech".to_owned()),
        },
    ]);
    let parsed = parse_opml(xml.as_bytes()).expect("parse rendered OPML");
    assert_eq!(parsed.len(), 2);
    assert_eq!(parsed[0].title, "Ungrouped & Direct");
    assert!(parsed[0].tags.is_empty());
    assert_eq!(parsed[1].title, "Rust Blog");
    assert_eq!(parsed[1].tags, vec!["Tech".to_owned()]);

    let oversized = vec![b' '; limits::MAX_OPML_BYTES + 1];
    assert!(parse_opml(&oversized).is_err());
}

#[test]
fn connector_handles_status_variants_and_redacts_debug() {
    let cred = SubscriptionCredential::HttpBasic {
        username: "alice".to_owned(),
        password: "super-secret-password".to_owned(),
    };
    let dbg = format!("{cred:?}");
    assert!(!dbg.contains("super-secret-password"));
    assert!(!dbg.contains("alice"));

    let mut responses = HashMap::new();
    responses.insert(
        "https://a.example/304".to_owned(),
        HttpFetchOutcome::NotModified,
    );
    responses.insert("https://a.example/410".to_owned(), HttpFetchOutcome::Gone);
    responses.insert(
        "https://a.example/429".to_owned(),
        HttpFetchOutcome::RateLimited {
            retry_after_sec: Some(120),
        },
    );
    responses.insert(
        "https://a.example/401".to_owned(),
        HttpFetchOutcome::AuthFailed { status: 401 },
    );

    let connector = FeedConnector::new(Arc::new(MockTransport::new(responses)));

    assert!(matches!(
        connector
            .fetch_incremental(
                &json!({ "url": "https://a.example/304" }),
                &SyncCursor::from_feed(&FeedCursor::default()),
                None,
                &SyncFetchOptions::default()
            )
            .unwrap(),
        FetchBatchOutcome::NotModified
    ));
    assert!(matches!(
        connector
            .fetch_incremental(
                &json!({ "url": "https://a.example/410" }),
                &SyncCursor::default(),
                None,
                &SyncFetchOptions::default()
            )
            .unwrap(),
        FetchBatchOutcome::Gone
    ));
    assert!(matches!(
        connector
            .fetch_incremental(
                &json!({ "url": "https://a.example/429" }),
                &SyncCursor::default(),
                None,
                &SyncFetchOptions::default()
            )
            .unwrap(),
        FetchBatchOutcome::RateLimited {
            retry_after_sec: Some(120)
        }
    ));
    assert!(matches!(
        connector
            .fetch_incremental(
                &json!({ "url": "https://a.example/401" }),
                &SyncCursor::default(),
                None,
                &SyncFetchOptions::default()
            )
            .unwrap(),
        FetchBatchOutcome::AuthFailed { status: 401 }
    ));

    let mut filters = SubscriptionFilterRules {
        include_keywords: vec!["Rust".to_owned(), "rust".to_owned()],
        exclude_keywords: vec!["sponsored".to_owned()],
        ..Default::default()
    };
    filters.normalize_and_validate().unwrap();
    assert_eq!(filters.include_keywords.len(), 1);
    assert!(filters.matches_entry("Learning Rust", "Details", None));
    assert!(!filters.matches_entry("Learning Rust (Sponsored)", "Details", None));
    assert!(!filters.matches_entry("Learning Go", "Details", None));
    assert!(
        parse_feed_datetime("2026-04-01").unwrap() <= Utc::now() + chrono::Duration::days(3650)
    );
    // Verify weekday-mismatched RFC 2822 still parses cleanly.
    let mismatched =
        parse_feed_datetime("Wed, 02 Apr 2026 00:00:00 +0000").expect("weekday mismatch fallback");
    assert_eq!(mismatched.format("%Y-%m-%d").to_string(), "2026-04-02");
    let mismatched_gmt =
        parse_feed_datetime("Wed, 02 Apr 2026 08:30:00 GMT").expect("GMT fallback");
    assert_eq!(mismatched_gmt.format("%H:%M:%S").to_string(), "08:30:00");
}
