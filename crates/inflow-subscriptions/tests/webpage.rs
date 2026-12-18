use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::{ErrorCode, Result};
use inflow_subscriptions::{
    extract_monitored_page, FetchBatchOutcome, FetchNetworkPolicy, HttpFetchOutcome,
    HttpFetchRequest, SubscriptionConnector, SubscriptionCredential, SubscriptionHttpTransport,
    SyncCursor, SyncFetchOptions, WebPageChangeMode, WebPageConnector, WebPageSubscriptionConfig,
};
use serde_json::json;

struct SeqTransport {
    responses: Mutex<VecDeque<HttpFetchOutcome>>,
    requests: Mutex<Vec<HttpFetchRequest>>,
}

impl SeqTransport {
    fn new(responses: Vec<HttpFetchOutcome>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<HttpFetchRequest> {
        self.requests.lock().expect("lock").clone()
    }
}

impl SubscriptionHttpTransport for SeqTransport {
    fn fetch(&self, req: HttpFetchRequest) -> Result<HttpFetchOutcome> {
        self.requests.lock().expect("lock").push(req);
        Ok(self
            .responses
            .lock()
            .expect("lock")
            .pop_front()
            .unwrap_or(HttpFetchOutcome::NotModified))
    }
}

#[test]
fn webpage_config_validation_checks_url_and_css_selectors() {
    let invalid_sel = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/changelog",
        "cssSelector": "div >",
    }))
    .expect_err("invalid css selector must fail");
    assert_eq!(invalid_sel.code(), ErrorCode::ValidationError);

    let invalid_exclude = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/changelog",
        "excludeSelectors": [".nav", "[=]"],
    }))
    .expect_err("invalid exclude selector must fail");
    assert_eq!(invalid_exclude.code(), ErrorCode::ValidationError);

    let valid = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/changelog",
        "cssSelector": "  main .release  ",
        "excludeSelectors": [" .banner ", "", ".banner", "footer"],
        "minChangeChars": 25
    }))
    .expect("valid webpage config");
    assert_eq!(valid.css_selector.as_deref(), Some("main .release"));
    assert_eq!(valid.exclude_selectors, vec![".banner", "footer"]);
    assert_eq!(valid.min_change_chars, 25);
}

#[test]
fn extract_monitored_page_applies_include_exclude_selectors_and_dedups_nested_roots() {
    let html = br#"
        <html>
          <head><title>Release Notes | Example</title></head>
          <body>
            <nav><a href="/home">Top Navigation</a></nav>
            <main>
              <section class="release">
                <h2>v2.0.0 Highlights</h2>
                <div class="ad-banner">Buy our mug!</div>
                <p>Added deterministic webpage change detection with <a href="/docs">docs</a>.</p>
                <div class="release"><p>Nested release block should appear once.</p></div>
              </section>
            </main>
          </body>
        </html>
    "#;
    let cfg = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/releases?utm_source=test",
        "cssSelector": ".release",
        "excludeSelectors": [".ad-banner"],
    }))
    .expect("config");

    let extracted = extract_monitored_page(
        html,
        "text/html; charset=utf-8",
        "https://example.com/releases?utm_source=test",
        &cfg,
    )
    .expect("extract");
    assert_eq!(extracted.title, "Release Notes | Example");
    assert_eq!(extracted.canonical_url, "https://example.com/releases");
    assert_eq!(extracted.matched_element_count, 1);
    assert!(extracted.markdown.contains("## v2.0.0 Highlights"));
    assert!(extracted
        .markdown
        .contains("[docs](https://example.com/docs)"));
    assert!(!extracted.markdown.contains("Buy our mug"));
    assert!(!extracted.markdown.contains("Top Navigation"));
    assert_eq!(
        extracted
            .markdown
            .matches("Nested release block should appear once.")
            .count(),
        1
    );
}

#[test]
fn extract_monitored_page_rejects_missing_selector_and_binary_payloads() {
    let html = b"<html><body><main><p>Hello world page content</p></main></body></html>";
    let cfg = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/page",
        "cssSelector": ".does-not-exist",
    }))
    .expect("config");
    let err = extract_monitored_page(html, "text/html", "https://example.com/page", &cfg)
        .expect_err("unmatched selector fails");
    assert_eq!(err.code(), ErrorCode::SubscriptionSyncError);

    let default_cfg = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/file.pdf",
    }))
    .expect("config");
    let bin_err = extract_monitored_page(
        b"%PDF-1.7",
        "application/pdf",
        "https://example.com/file.pdf",
        &default_cfg,
    )
    .expect_err("binary pdf rejected");
    assert_eq!(bin_err.code(), ErrorCode::SubscriptionSyncError);
}

#[test]
fn webpage_connector_lifecycle_baseline_304_noise_filter_and_meaningful_diff() {
    let v1_html = br#"<html><head><title>API Status</title></head><body><main id="status">
        <h1>Service Status</h1>
        <p>All API systems are operational across every region right now.</p>
        <p>Maintenance window: none scheduled this week.</p>
    </main></body></html>"#
        .to_vec();

    // Small whitespace/typo tweak well under `minChangeChars = 20` should not trigger an update.
    let minor_tweak_html = br#"<html><head><title>API Status</title></head><body><main id="status">
        <h1>Service Status</h1>
        <p>All API systems are operational across every region right now!</p>
        <p>Maintenance window: none scheduled this week.</p>
    </main></body></html>"#
        .to_vec();

    // Substantial update well above `minChangeChars = 20`.
    let v2_html = br#"<html><head><title>API Status</title></head><body><main id="status">
        <h1>Service Status</h1>
        <p>All API systems are operational across every region right now.</p>
        <p>Incident resolved: elevated search latency in EU-West lasted 12 minutes and recovered cleanly.</p>
    </main></body></html>"#
        .to_vec();

    let transport = Arc::new(SeqTransport::new(vec![
        HttpFetchOutcome::Ok {
            final_url: "https://status.example.com/".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html; charset=utf-8".to_owned(),
            etag: Some("\"v1\"".to_owned()),
            last_modified: Some("Mon, 01 Jan 2026 00:00:00 GMT".to_owned()),
            body: v1_html.clone(),
        },
        HttpFetchOutcome::Ok {
            final_url: "https://status.example.com/".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: Some("\"v1b\"".to_owned()),
            last_modified: None,
            body: minor_tweak_html,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://status.example.com/".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: Some("\"v2\"".to_owned()),
            last_modified: Some("Tue, 02 Jan 2026 00:00:00 GMT".to_owned()),
            body: v2_html,
        },
        HttpFetchOutcome::NotModified,
    ]));

    let connector =
        WebPageConnector::new(Arc::clone(&transport) as Arc<dyn SubscriptionHttpTransport>);
    let config_val = json!({
        "url": "https://status.example.com/",
        "cssSelector": "#status",
        "changeMode": "update_in_place",
        "includeDiff": true,
        "minChangeChars": 20,
    });
    let cred = SubscriptionCredential::HttpBearer {
        header_name: None,
        token: "secret-page-token".to_owned(),
    };

    // 1. Initial sync -> baseline item
    let out1 = connector
        .fetch_incremental(
            &config_val,
            &SyncCursor::default(),
            Some(&cred),
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 20,
                max_batch_bytes: None,
            },
        )
        .expect("initial sync");
    let FetchBatchOutcome::Entries {
        entries: entries1,
        candidate_cursor: cursor1,
        ..
    } = out1
    else {
        panic!("expected baseline entries");
    };
    assert_eq!(entries1.len(), 1);
    assert_eq!(entries1[0].item_type, ItemType::Webpage);
    assert!(!entries1[0].needs_full_fetch);
    assert!(entries1[0]
        .external_id
        .starts_with("webpage:https://status.example.com/#sel:"));
    assert_eq!(
        entries1[0].metadata["webpageMonitor"]["isBaseline"],
        json!(true)
    );
    let baseline_hash = cursor1.as_webpage().last_content_hash.clone();

    // 2. Minor noise tweak -> 0 entries emitted AND baseline hash must NOT drift!
    let out2 = connector
        .fetch_incremental(
            &config_val,
            &cursor1,
            Some(&cred),
            &SyncFetchOptions::default(),
        )
        .expect("minor tweak sync");
    let FetchBatchOutcome::Entries {
        entries: entries2,
        candidate_cursor: cursor2,
        ..
    } = out2
    else {
        panic!("expected entries outcome with empty vec");
    };
    assert!(entries2.is_empty());
    assert_eq!(cursor2.as_webpage().etag.as_deref(), Some("\"v1b\""));
    assert_eq!(
        cursor2.as_webpage().last_content_hash,
        baseline_hash,
        "noise filter must preserve baseline hash to prevent silent drift"
    );

    // 3. Meaningful change -> emits updated entry with Change Summary diff block
    let out3 = connector
        .fetch_incremental(
            &config_val,
            &cursor2,
            Some(&cred),
            &SyncFetchOptions::default(),
        )
        .expect("meaningful change sync");
    let FetchBatchOutcome::Entries {
        entries: entries3,
        candidate_cursor: cursor3,
        ..
    } = out3
    else {
        panic!("expected updated entry");
    };
    assert_eq!(entries3.len(), 1);
    assert_eq!(entries3[0].external_id, entries1[0].external_id);
    assert!(entries3[0]
        .body_markdown
        .contains("### Change Summary (+1 / -1 lines)"));
    assert!(entries3[0].body_markdown.contains("```diff"));
    assert!(entries3[0].body_markdown.contains("+ Incident resolved:"));
    assert!(entries3[0].body_markdown.contains("- Maintenance window:"));
    assert_eq!(
        entries3[0].metadata["webpageMonitor"]["changeSequence"],
        json!(2)
    );
    assert_eq!(
        entries3[0].metadata["webpageMonitor"]["isBaseline"],
        json!(false)
    );

    // 4. Conditional HTTP 304 NotModified
    let out4 = connector
        .fetch_incremental(
            &config_val,
            &cursor3,
            Some(&cred),
            &SyncFetchOptions::default(),
        )
        .expect("304 sync");
    assert_eq!(out4, FetchBatchOutcome::NotModified);

    let reqs = transport.recorded();
    assert_eq!(reqs.len(), 4);
    assert_eq!(reqs[0].network_policy, FetchNetworkPolicy::PublicOnly);
    assert!(reqs[0].auth_header.is_some());
    assert_eq!(reqs[1].if_none_match.as_deref(), Some("\"v1\""));
    assert_eq!(reqs[2].if_none_match.as_deref(), Some("\"v1b\""));
    assert_eq!(reqs[3].if_none_match.as_deref(), Some("\"v2\""));
    assert_eq!(
        reqs[3].if_modified_since.as_deref(),
        Some("Tue, 02 Jan 2026 00:00:00 GMT")
    );
}

#[test]
fn webpage_snapshot_per_change_emits_distinct_keys_and_probe_reports_elements() {
    let html_v1 = b"<html><body><div class='note'>Version 1</div><div class='note'>Item B</div></body></html>".to_vec();
    let html_v2 = b"<html><body><div class='note'>Version 2 with substantial release details added</div><div class='note'>Item B</div></body></html>".to_vec();
    let transport = Arc::new(SeqTransport::new(vec![
        HttpFetchOutcome::Ok {
            final_url: "https://example.com/notes".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html_v1.clone(),
        },
        HttpFetchOutcome::Ok {
            final_url: "https://example.com/notes".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html_v1,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://example.com/notes".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html_v2,
        },
    ]));
    let connector = WebPageConnector::new(transport);
    assert_eq!(connector.kind(), SubscriptionKind::WebPage);

    let cfg = json!({
        "url": "https://example.com/notes",
        "cssSelector": ".note",
        "changeMode": "snapshot_per_change",
        "minChangeChars": 10
    });

    let probe = connector.test_connection(&cfg, None).expect("probe");
    assert!(probe.ok);
    assert_eq!(probe.resolved_kind, SubscriptionKind::WebPage);
    assert_eq!(probe.sample_count, 2);

    let FetchBatchOutcome::Entries {
        entries: e1,
        candidate_cursor: c1,
        ..
    } = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions::default(),
        )
        .expect("v1")
    else {
        panic!("expected v1");
    };
    let FetchBatchOutcome::Entries { entries: e2, .. } = connector
        .fetch_incremental(&cfg, &c1, None, &SyncFetchOptions::default())
        .expect("v2")
    else {
        panic!("expected v2");
    };
    assert_ne!(e1[0].external_id, e2[0].external_id);
    assert!(e1[0].external_id.contains("#v1:"));
    assert!(e2[0].external_id.contains("#v2:"));
    assert!(e2[0].title.ends_with("(#2)"));
    assert_eq!(
        WebPageChangeMode::default(),
        WebPageChangeMode::UpdateInPlace
    );
}

#[test]
fn exclude_selectors_filter_list_items_and_pre_children_without_false_change() {
    let html_v1 = br#"<html><head><title>Changelog</title></head><body><main id="notes">
        <ol>
          <li>First real fix shipped</li>
          <li class="ads">Buy Widget Pro 50% off!</li>
          <li><span class="promo-item">Sponsored link</span>Second real fix shipped</li>
          <li class="promo-item">Another ad row</li>
          <li>Third real fix shipped</li>
        </ol>
        <pre>echo hello<span class="copy-btn">Copy</span></pre>
    </main></body></html>"#
        .to_vec();

    let html_v2_only_excluded_changed =
        br#"<html><head><title>Changelog</title></head><body><main id="notes">
        <ol>
          <li>First real fix shipped</li>
          <li class="ads">BRAND NEW FLASH SALE 90% OFF TODAY ONLY!</li>
          <li><span class="promo-item">Different sponsor</span>Second real fix shipped</li>
          <li class="promo-item">Changed promo</li>
          <li>Third real fix shipped</li>
        </ol>
        <pre>echo hello<span class="copy-btn">Copied!</span></pre>
    </main></body></html>"#
            .to_vec();

    let cfg = WebPageSubscriptionConfig::from_value(&json!({
        "url": "https://example.com/changelog",
        "cssSelector": "#notes",
        "excludeSelectors": ["li.ads", ".promo-item", ".copy-btn"],
        "minChangeChars": 1,
    }))
    .expect("cfg");

    let extracted = extract_monitored_page(
        &html_v1,
        "text/html; charset=utf-8",
        "https://example.com/changelog",
        &cfg,
    )
    .expect("extract");
    assert!(extracted.markdown.contains("1. First real fix shipped"));
    assert!(extracted.markdown.contains("2. Second real fix shipped"));
    assert!(extracted.markdown.contains("3. Third real fix shipped"));
    assert!(!extracted.markdown.contains("Buy Widget Pro"));
    assert!(!extracted.markdown.contains("Sponsored link"));
    assert!(!extracted.markdown.contains("Another ad row"));
    assert!(extracted.markdown.contains("```\necho hello\n```"));
    assert!(!extracted.markdown.contains("Copy"));

    let transport = Arc::new(SeqTransport::new(vec![
        HttpFetchOutcome::Ok {
            final_url: "https://example.com/changelog".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html_v1,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://example.com/changelog".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: html_v2_only_excluded_changed,
        },
    ]));
    let connector = WebPageConnector::new(transport);
    let cfg_val = json!({
        "url": "https://example.com/changelog",
        "cssSelector": "#notes",
        "excludeSelectors": ["li.ads", ".promo-item", ".copy-btn"],
        "minChangeChars": 1,
    });
    let FetchBatchOutcome::Entries {
        entries: e1,
        candidate_cursor: c1,
        ..
    } = connector
        .fetch_incremental(
            &cfg_val,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions::default(),
        )
        .expect("v1")
    else {
        panic!("expected v1");
    };
    assert_eq!(e1.len(), 1);

    let FetchBatchOutcome::Entries { entries: e2, .. } = connector
        .fetch_incremental(&cfg_val, &c1, None, &SyncFetchOptions::default())
        .expect("v2")
    else {
        panic!("expected entries");
    };
    assert!(
        e2.is_empty(),
        "mutating only excluded list/code elements must not emit change"
    );
}

#[test]
fn long_webpage_diff_keeps_consistent_windows_and_detects_middle_and_tail_changes() {
    fn build_doc_html(lines: &[String]) -> Vec<u8> {
        let mut html = String::from("<html><head><title>Long Spec</title></head><body><main>");
        for line in lines {
            html.push_str("<p>");
            html.push_str(line);
            html.push_str("</p>\n");
        }
        html.push_str("</main></body></html>");
        html.into_bytes()
    }

    // 1,000 lines * ~70 chars ~= 70,000 chars (> MAX_WEBPAGE_SNAPSHOT_CHARS = 64,000).
    let base_lines: Vec<String> = (0..1000)
        .map(|i| {
            format!("Section {i:04}: deterministic filler paragraph content for long page testing.")
        })
        .collect();
    let v1_html = build_doc_html(&base_lines);

    // 1. 1-char replacement in head -> below minChangeChars=20
    let mut head_replace = base_lines.clone();
    head_replace[1] = head_replace[1].replacen("content", "Content", 1);
    let head_replace_html = build_doc_html(&head_replace);

    // 2. 1-char insertion in head -> shifts offsets past 64k, still must be suppressed!
    let mut head_insert = base_lines.clone();
    head_insert[1].push('!');
    let head_insert_html = build_doc_html(&head_insert);

    // 3. 1-char tweak near bottom (past 64,000 chars) -> suppressed under minChangeChars=20!
    let mut tail_noise = base_lines.clone();
    tail_noise[998].push('!');
    let tail_noise_html = build_doc_html(&tail_noise);

    // 4. Substantial addition at the bottom (past 64,000 chars) -> detected cleanly (`addedLines == 1`).
    let mut tail_added = base_lines.clone();
    tail_added.push(
        "Section 1000: Important new breaking API notice appended past 64k chars.".to_owned(),
    );
    let tail_added_html = build_doc_html(&tail_added);

    let cfg_70k = json!({
        "url": "https://spec.example.com/long",
        "changeMode": "update_in_place",
        "includeDiff": true,
        "minChangeChars": 20,
    });
    let transport = Arc::new(SeqTransport::new(vec![
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/long".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: v1_html,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/long".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: head_replace_html,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/long".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: head_insert_html,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/long".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: tail_noise_html,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/long".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: tail_added_html,
        },
    ]));
    let connector = WebPageConnector::new(transport);

    let FetchBatchOutcome::Entries {
        entries: b_init,
        candidate_cursor: c1,
        ..
    } = connector
        .fetch_incremental(
            &cfg_70k,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions::default(),
        )
        .expect("baseline 70k")
    else {
        panic!("expected baseline");
    };
    assert_eq!(b_init.len(), 1);
    assert!(c1.as_webpage().last_tail_snapshot_text.is_some());

    for label in ["head_replace", "head_insert", "tail_noise"] {
        let FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            ..
        } = connector
            .fetch_incremental(&cfg_70k, &c1, None, &SyncFetchOptions::default())
            .expect(label)
        else {
            panic!("expected entries outcome for {label}");
        };
        assert!(
            entries.is_empty(),
            "tiny edit `{label}` on >64k webpage must stay below minChangeChars=20"
        );
        assert_eq!(
            candidate_cursor.as_webpage().last_content_hash,
            c1.as_webpage().last_content_hash
        );
    }

    let FetchBatchOutcome::Entries {
        entries: e_added, ..
    } = connector
        .fetch_incremental(&cfg_70k, &c1, None, &SyncFetchOptions::default())
        .expect("tail_added")
    else {
        panic!("expected added entry");
    };
    assert_eq!(e_added.len(), 1);
    assert_eq!(
        e_added[0].metadata["webpageMonitor"]["isBaseline"],
        json!(false)
    );
    assert_eq!(
        e_added[0].metadata["webpageMonitor"]["addedLines"],
        json!(1)
    );
    assert_eq!(
        e_added[0].metadata["webpageMonitor"]["removedLines"],
        json!(0)
    );
    assert!(e_added[0]
        .body_markdown
        .contains("+ Section 1000: Important new breaking API notice appended past 64k chars."));

    // Very long page (>90,000 chars): middle-gap edit outside 64k head and 16k tail windows
    // must still be reliably detected by full-content SHA-256 baseline.
    let big_lines: Vec<String> = (0..1350)
        .map(|i| {
            format!(
                "Paragraph {i:04}: extensive archive entry spanning over ninety thousand chars."
            )
        })
        .collect();
    let big_v1 = build_doc_html(&big_lines);
    let mut big_v2_lines = big_lines;
    // Paragraph 950 lies strictly in the middle (~68,000 chars), beyond 64k head and before ~78k tail.
    big_v2_lines[950] =
        "Paragraph 0950: MIDDLE GAP CRITICAL CHANGE DETECTED VIA FULL HASH.".to_owned();
    let big_v2 = build_doc_html(&big_v2_lines);

    let cfg_90k = json!({
        "url": "https://spec.example.com/huge",
        "changeMode": "snapshot_per_change",
        "minChangeChars": 20,
    });
    let transport_huge = Arc::new(SeqTransport::new(vec![
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/huge".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: big_v1,
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/huge".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: big_v2.clone(),
        },
        HttpFetchOutcome::Ok {
            final_url: "https://spec.example.com/huge".to_owned(),
            permanent_redirect_url: None,
            content_type: "text/html".to_owned(),
            etag: None,
            last_modified: None,
            body: big_v2,
        },
    ]));
    let connector_huge = WebPageConnector::new(transport_huge);
    let FetchBatchOutcome::Entries {
        candidate_cursor: hc1,
        ..
    } = connector_huge
        .fetch_incremental(
            &cfg_90k,
            &SyncCursor::default(),
            None,
            &SyncFetchOptions::default(),
        )
        .expect("huge v1")
    else {
        panic!("expected huge v1");
    };
    let FetchBatchOutcome::Entries {
        entries: huge_mid_entries,
        candidate_cursor: hc2,
        ..
    } = connector_huge
        .fetch_incremental(&cfg_90k, &hc1, None, &SyncFetchOptions::default())
        .expect("huge middle change")
    else {
        panic!("expected huge v2");
    };
    assert_eq!(huge_mid_entries.len(), 1);
    assert_eq!(
        huge_mid_entries[0].metadata["webpageMonitor"]["isBaseline"],
        json!(false)
    );
    assert!(huge_mid_entries[0].title.ends_with("(#2)"));

    let FetchBatchOutcome::Entries {
        entries: huge_noop, ..
    } = connector_huge
        .fetch_incremental(&cfg_90k, &hc2, None, &SyncFetchOptions::default())
        .expect("huge unchanged follow-up")
    else {
        panic!("expected unchanged follow-up");
    };
    assert!(huge_noop.is_empty());
}
