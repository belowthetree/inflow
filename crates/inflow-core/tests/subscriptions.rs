//! Live HTTP(S) end-to-end tests for external subscriptions:
//! RSS 2.0 / Atom 1.0 / JSON Feed 1.1 ingest, conditional caching & redirects,
//! SSRF & metadata isolation, `full_article` worker upgrade & fallback,
//! backlog drain without cursor advancement, soft-delete & L2 dedup ownership,
//! and OPML / power-aware scheduler gating.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::Duration;

use inflow_core::dto::{
    CaptureUrlInput, CreateSubscriptionDigestInput, CreateSubscriptionInput,
    DeleteSubscriptionDigestInput, DeleteSubscriptionInput, DiscoverFeedsInput, ImportOpmlInput,
    ListSubscriptionDigestRunsInput, ListSubscriptionRunsInput, RunSubscriptionDigestInput,
    SubscriptionAutoPipelineMode, SubscriptionCredentialInput, SubscriptionDigestCadence,
    SubscriptionDigestGenerationMode, SubscriptionDigestRunStatus, SubscriptionDigestScopeKind,
    SubscriptionEmailAttachmentPolicy, SubscriptionEmailConfigDto, SubscriptionFeedConfigDto,
    SubscriptionFeedContentMode, SubscriptionFilterRulesDto, SubscriptionImapSecurity,
    SubscriptionKind, SubscriptionLocalMaildirConfigDto, SubscriptionRunStatus,
    SubscriptionSettings, SubscriptionStatus, SubscriptionWebPageChangeMode,
    SubscriptionWebPageConfigDto, TestSubscriptionInput, UpdateSubscriptionDigestInput,
    UpdateSubscriptionInput,
};
use inflow_core::webpage::ReqwestWebpageTransport;
use inflow_core::{
    AiOutputLanguage, ChatProvider, ChatReply, IwCore, PowerEvent, PowerListenerHandle,
    PowerMonitor, PowerState,
};
use inflow_domain::enums::{CloudPolicy, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel};
use inflow_domain::ErrorCode;
use inflow_testkit::TempDataDir;

#[derive(Clone, Debug)]
struct CapturedRequest {
    path: String,
    headers: HashMap<String, String>,
}

struct SubTestServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl SubTestServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&CapturedRequest) -> (u16, Vec<(&'static str, String)>, Vec<u8>)
            + Send
            + Sync
            + 'static,
    {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind test HTTP server");
        listener
            .set_nonblocking(true)
            .expect("non-blocking test listener");
        let addr = listener.local_addr().expect("listener addr");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handler = Arc::new(handler);

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = Arc::clone(&handler);
                        thread::spawn(move || {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                            let mut buf = [0u8; 4096];
                            let mut received = Vec::new();
                            let mut header_end_pos = None;
                            while let Ok(n) = stream.read(&mut buf) {
                                if n == 0 {
                                    break;
                                }
                                received.extend_from_slice(&buf[..n]);
                                if let Some(pos) =
                                    received.windows(4).position(|w| w == b"\r\n\r\n")
                                {
                                    header_end_pos = Some(pos);
                                    break;
                                }
                                if received.len() >= 65_536 {
                                    break;
                                }
                            }
                            let h_end = header_end_pos.unwrap_or(received.len());
                            let head_str = String::from_utf8_lossy(&received[..h_end]);
                            let mut lines = head_str.lines();
                            let req_line = lines.next().unwrap_or("");
                            let mut parts = req_line.split_whitespace();
                            let _method = parts.next().unwrap_or("GET");
                            let path = parts.next().unwrap_or("/").to_owned();
                            let mut headers = HashMap::new();
                            for line in lines {
                                if let Some((k, v)) = line.split_once(':') {
                                    headers
                                        .insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                                }
                            }
                            let req = CapturedRequest { path, headers };
                            let (status, resp_headers, body) = handler(&req);
                            let reason = match status {
                                200 => "OK",
                                301 => "Moved Permanently",
                                302 => "Found",
                                304 => "Not Modified",
                                308 => "Permanent Redirect",
                                401 => "Unauthorized",
                                403 => "Forbidden",
                                404 => "Not Found",
                                410 => "Gone",
                                429 => "Too Many Requests",
                                500 => "Internal Server Error",
                                _ => "Status",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                body.len()
                            );
                            for (name, value) in resp_headers {
                                head.push_str(&format!("{name}: {value}\r\n"));
                            }
                            head.push_str("\r\n");
                            let _ = stream.write_all(head.as_bytes());
                            let _ = stream.write_all(&body);
                            let _ = stream.flush();
                        });
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }
}

impl Drop for SubTestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn default_feed_cfg(url: String, allow_private: bool) -> SubscriptionFeedConfigDto {
    SubscriptionFeedConfigDto {
        url,
        content_mode: SubscriptionFeedContentMode::FeedContent,
        allow_private_network: allow_private,
        filters: SubscriptionFilterRulesDto::default(),
        initial_max_items: 20,
        follow_item_updates: false,
    }
}

fn open_test_core() -> (TempDataDir, IwCore) {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open IwCore");
    (dir, core)
}

#[test]
fn rss_atom_and_json_feed_ingest_search_and_cloud_defaults() {
    let rss_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel>
      <title>Engineering RSS</title>
      <item>
        <guid>rss-1</guid>
        <title>Distributed Consensus Notes</title>
        <link>__BASE__/posts/consensus</link>
        <description><![CDATA[<p>Raft quorum safety and log compaction details.</p>]]></description>
        <pubDate>Wed, 01 Apr 2026 09:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;
    let atom_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <feed xmlns="http://www.w3.org/2005/Atom">
      <title>Systems Atom</title>
      <entry>
        <id>atom-1</id>
        <title>Storage Engine B-Trees</title>
        <link rel="alternate" href="__BASE__/posts/btrees" />
        <updated>2026-04-02T10:00:00Z</updated>
        <content type="html">&lt;p&gt;Page splits and write-ahead recovery checkpoints.&lt;/p&gt;</content>
      </entry>
    </feed>"#;
    let json_feed = r#"{
      "version": "https://jsonfeed.org/version/1.1",
      "title": "Compiler JSON",
      "items": [{
        "id": "jf-1",
        "url": "__BASE__/posts/llvm-ir",
        "title": "SSA Form Explained",
        "content_text": "Dominance frontiers and phi node placement.",
        "date_published": "2026-04-03T11:00:00Z"
      }]
    }"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/rss.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss_xml.replace("__BASE__", &base).into_bytes(),
            ),
            "/atom.xml" => (
                200,
                vec![("Content-Type", "application/atom+xml".to_owned())],
                atom_xml.replace("__BASE__", &base).into_bytes(),
            ),
            "/feed.json" => (
                200,
                vec![("Content-Type", "application/feed+json".to_owned())],
                json_feed.replace("__BASE__", &base).into_bytes(),
            ),
            _ => (404, Vec::new(), b"not found".to_vec()),
        }
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let (_dir, core) = open_test_core();

    // private + cloud_allowed must be rejected upfront.
    let err = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Bad Privacy".to_owned(),
            config: Some(default_feed_cfg(server.url("/rss.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .expect_err("private + cloud_allowed must be rejected");
    assert_eq!(err.code(), ErrorCode::ValidationError);

    let sub_rss = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Engineering Digest".to_owned(),
            config: Some(default_feed_cfg(server.url("/rss.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: vec!["distributed".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .expect("create RSS subscription");
    assert_eq!(sub_rss.security_level, SecurityLevel::Normal);
    assert_eq!(sub_rss.cloud_policy, CloudPolicy::CloudAllowed);

    let sub_atom = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Systems Atom".to_owned(),
            config: Some(default_feed_cfg(server.url("/atom.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .expect("create Atom subscription");
    assert_eq!(sub_atom.security_level, SecurityLevel::Private);
    assert_eq!(sub_atom.cloud_policy, CloudPolicy::LocalOnly);

    let sub_jf = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::JsonFeed,
            name: "Compiler JSON".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed.json"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .expect("create JSON Feed subscription");

    let all_res = core.sync_all_subscriptions().expect("sync all");
    assert_eq!(all_res.total_ingested, 3);
    assert_eq!(all_res.failed_count, 0);

    // Search via FTS and verify source attribution and tags.
    let hits = core.search("compaction", 10).expect("search ingested RSS");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].title, "Distributed Consensus Notes");
    assert_eq!(hits[0].source.label, "Engineering Digest");
    assert_eq!(
        hits[0].source.label_kind.as_deref(),
        Some("subscription_feed")
    );
    assert!(hits[0].tags.iter().any(|t| t == "distributed"));

    assert_eq!(core.search("checkpoints", 10).unwrap().len(), 1);
    assert_eq!(core.search("phi node", 10).unwrap().len(), 1);

    let listed = core.list_subscriptions().expect("list subscriptions");
    assert_eq!(listed.len(), 3);
    assert!(listed.iter().all(|s| s.ingested_count == 1));
    let _ = sub_jf;
}

#[test]
fn http_protocol_304_301_429_410_401_and_cross_origin_auth_stripping() {
    let seen_port_a_auth = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_port_b_auth = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let auth_a_ref = Arc::clone(&seen_port_a_auth);
    let auth_b_ref = Arc::clone(&seen_port_b_auth);

    let target_feed = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Target</title>
      <item><guid>xo-1</guid><title>Cross Origin Item</title><link>http://127.0.0.1/ok</link></item>
    </channel></rss>"#;
    let target_bytes = target_feed.as_bytes().to_vec();
    let target_bytes_b = target_bytes.clone();

    let server_b = SubTestServer::start(move |req| {
        auth_b_ref
            .lock()
            .unwrap()
            .push(req.headers.get("authorization").cloned());
        match req.path.as_str() {
            "/secret-feed.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                target_bytes_b.clone(),
            ),
            _ => (404, Vec::new(), Vec::new()),
        }
    });

    let server_b_url = server_b.url("/secret-feed.xml");
    let server_a = SubTestServer::start(move |req| {
        let auth = req.headers.get("authorization").cloned();
        let inm = req.headers.get("if-none-match").cloned();
        match req.path.as_str() {
            "/etag" => {
                if inm.as_deref() == Some("\"v1\"") {
                    (304, Vec::new(), Vec::new())
                } else {
                    (
                        200,
                        vec![
                            ("Content-Type", "application/rss+xml".to_owned()),
                            ("ETag", "\"v1\"".to_owned()),
                        ],
                        br#"<rss version="2.0"><channel><title>ETag Feed</title><item><guid>e1</guid><title>One</title></item></channel></rss>"#.to_vec(),
                    )
                }
            }
            "/perm-old" => (
                301,
                vec![("Location", "/perm-new".to_owned())],
                Vec::new(),
            ),
            "/perm-new" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                br#"<rss version="2.0"><channel><title>Moved Feed</title><item><guid>m1</guid><title>Moved</title></item></channel></rss>"#.to_vec(),
            ),
            "/rate-limited" => (
                429,
                vec![("Retry-After", "120".to_owned())],
                Vec::new(),
            ),
            "/gone" => (410, Vec::new(), Vec::new()),
            "/auth-fail" => (401, Vec::new(), Vec::new()),
            "/cross-redirect" => {
                auth_a_ref.lock().unwrap().push(auth);
                (302, vec![("Location", server_b_url.clone())], Vec::new())
            }
            "/cross-perm-301" => {
                auth_a_ref.lock().unwrap().push(auth);
                (301, vec![("Location", server_b_url.clone())], Vec::new())
            }
            "/cross-perm-308" => {
                auth_a_ref.lock().unwrap().push(auth);
                (308, vec![("Location", server_b_url.clone())], Vec::new())
            }
            _ => (404, Vec::new(), Vec::new()),
        }
    });

    let (_dir, core) = open_test_core();

    // 1. ETag -> 304 Not Modified
    let sub_etag = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "ETag Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/etag"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let r1 = core.sync_subscription_now(&sub_etag.id).unwrap();
    assert_eq!(r1.run.ingested_count, 1);
    let r2 = core.sync_subscription_now(&sub_etag.id).unwrap();
    assert_eq!(r2.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(r2.run.fetched_count, 0);

    // 2. 301 permanent redirect rewrites persisted config.url
    let sub_301 = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Moved Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/perm-old"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let r301 = core.sync_subscription_now(&sub_301.id).unwrap();
    assert_eq!(
        r301.subscription.config.as_ref().unwrap().url,
        server_a.url("/perm-new")
    );

    // 3. 429 sets backoff_until + Failed
    let sub_429 = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "RL Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/rate-limited"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let r429 = core.sync_subscription_now(&sub_429.id).unwrap();
    assert_eq!(r429.run.status, SubscriptionRunStatus::Failed);
    assert!(r429.subscription.backoff_until.is_some());

    // 4. 410 -> Gone
    let sub_410 = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Gone Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/gone"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let r410 = core.sync_subscription_now(&sub_410.id).unwrap();
    assert_eq!(r410.subscription.status, SubscriptionStatus::Gone);

    // 5. 401 -> AuthRequired (does NOT leak credential in DTO or logs)
    let sub_401 = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Auth Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/auth-fail"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::HttpBearer {
                header_name: None,
                token: "super-secret-bearer".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    assert!(sub_401.credential_configured);
    let r401 = core.sync_subscription_now(&sub_401.id).unwrap();
    assert_eq!(r401.subscription.status, SubscriptionStatus::AuthRequired);

    // 6. Cross-origin redirect strips Authorization header
    let sub_xo = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "CrossOrigin Sub".to_owned(),
            config: Some(default_feed_cfg(server_a.url("/cross-redirect"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::HttpBearer {
                header_name: None,
                token: "origin-secret-token".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let rxo = core.sync_subscription_now(&sub_xo.id).unwrap();
    assert_eq!(rxo.run.ingested_count, 1);
    assert_eq!(
        seen_port_a_auth.lock().unwrap().as_slice(),
        &[Some("Bearer origin-secret-token".to_owned())]
    );
    assert_eq!(seen_port_b_auth.lock().unwrap().as_slice(), &[None]);

    // 7. Cross-origin 301 & 308 MUST NOT persist target URL or replay credentials on later syncs
    for path in ["/cross-perm-301", "/cross-perm-308"] {
        seen_port_a_auth.lock().unwrap().clear();
        seen_port_b_auth.lock().unwrap().clear();
        let start_url = server_a.url(path);
        let sub_xperm = core
            .create_subscription(CreateSubscriptionInput {
                kind: SubscriptionKind::RssAtom,
                name: format!("CrossPerm {path}"),
                config: Some(default_feed_cfg(start_url.clone(), true)),
                email_config: None,
                web_page_config: None,
                local_maildir_config: None,
                credential: Some(SubscriptionCredentialInput::HttpBearer {
                    header_name: None,
                    token: "cross-perm-secret".to_owned(),
                }),
                poll_interval_sec: None,
                security_level: None,
                cloud_policy: None,
                default_category: None,
                default_tags: Vec::new(),
                auto_pipeline_mode: None,
                max_items_per_sync: None,
                enabled: None,
                sync_immediately: None,
            })
            .unwrap();
        let first = core.sync_subscription_now(&sub_xperm.id).unwrap();
        assert_eq!(first.run.status, SubscriptionRunStatus::Succeeded);
        assert_eq!(first.run.fetched_count, 1);
        assert_eq!(
            first.subscription.config.as_ref().unwrap().url,
            start_url,
            "cross-origin permanent redirect must NOT overwrite configured URL ({path})"
        );
        let second = core.sync_subscription_now(&sub_xperm.id).unwrap();
        assert_eq!(second.subscription.config.as_ref().unwrap().url, start_url);
        assert_eq!(
            seen_port_a_auth.lock().unwrap().as_slice(),
            &[
                Some("Bearer cross-perm-secret".to_owned()),
                Some("Bearer cross-perm-secret".to_owned())
            ]
        );
        assert_eq!(
            seen_port_b_auth.lock().unwrap().as_slice(),
            &[None, None],
            "target host must NEVER receive stored credentials across syncs ({path})"
        );
    }

    let runs = core
        .list_subscription_runs(ListSubscriptionRunsInput {
            subscription_id: sub_etag.id,
            limit: None,
            offset: None,
        })
        .unwrap();
    assert_eq!(runs.len(), 2);
}

#[test]
fn ssrf_public_only_vs_allow_private_no_metadata_and_redirect_blocking() {
    let server = SubTestServer::start(|req| match req.path.as_str() {
        "/rss.xml" => (
            200,
            vec![("Content-Type", "application/rss+xml".to_owned())],
            br#"<rss version="2.0"><channel><title>Local</title></channel></rss>"#.to_vec(),
        ),
        "/redirect-to-imds" => (
            302,
            vec![(
                "Location",
                "http://169.254.169.254/latest/meta-data/".to_owned(),
            )],
            Vec::new(),
        ),
        _ => (404, Vec::new(), Vec::new()),
    });

    let (_dir, core) = open_test_core();

    // PublicOnly blocks loopback discovery & connection probes
    let err_pub = core
        .discover_feeds(DiscoverFeedsInput {
            url: server.url("/rss.xml"),
            allow_private_network: false,
            credential: None,
        })
        .expect_err("PublicOnly must block loopback");
    assert_eq!(err_pub.code(), ErrorCode::SecurityViolation);

    // AllowPrivateNoMetadata allows loopback
    let ok_priv = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            config: Some(default_feed_cfg(server.url("/rss.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
        })
        .expect("AllowPrivateNoMetadata permits loopback server");
    assert!(ok_priv.ok);

    // AllowPrivateNoMetadata MUST still reject metadata, link-local, CGNAT, and reserved hosts
    for blocked in [
        "http://169.254.169.254/latest/meta-data/",
        "http://100.100.100.200/latest/meta-data/",
        "http://0.0.0.0/rss.xml",
        "http://[fe80::1]/rss.xml",
        "http://[fd00:ec2::254]/latest/meta-data/",
        "http://metadata.google.internal/computeMetadata/v1/",
    ] {
        let err = core
            .test_subscription_connection(TestSubscriptionInput {
                kind: SubscriptionKind::RssAtom,
                config: Some(default_feed_cfg(blocked.to_owned(), true)),
                email_config: None,
                web_page_config: None,
                local_maildir_config: None,
                credential: None,
            })
            .expect_err("AllowPrivateNoMetadata must reject metadata target");
        assert_eq!(err.code(), ErrorCode::SecurityViolation, "{blocked}");
    }

    // Even when starting on an allowed loopback URL, redirecting to IMDS is blocked
    let redir_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "IMDS Redirect".to_owned(),
            config: Some(default_feed_cfg(server.url("/redirect-to-imds"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let res = core.sync_subscription_now(&redir_sub.id).unwrap();
    assert_eq!(res.run.status, SubscriptionRunStatus::Failed);
    assert_eq!(
        res.run.error_code.as_deref(),
        Some(ErrorCode::SecurityViolation.as_str())
    );
}

#[test]
fn full_article_success_upgrades_to_r2_and_failure_retains_r1_summary() {
    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/full-feed.xml" => {
                let xml = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
                    <rss version="2.0"><channel><title>Full Mode Feed</title>
                      <item>
                        <guid>full-ok</guid>
                        <title>Article Success</title>
                        <link>{base}/page-ok</link>
                        <description>Short feed teaser for success case.</description>
                        <pubDate>Wed, 01 Apr 2026 08:00:00 +0000</pubDate>
                      </item>
                      <item>
                        <guid>full-fail</guid>
                        <title>Article Fallback</title>
                        <link>{base}/page-missing</link>
                        <description>Feed summary alpha retained on 404 failure.</description>
                        <pubDate>Thu, 02 Apr 2026 08:00:00 +0000</pubDate>
                      </item>
                    </channel></rss>"#
                );
                (
                    200,
                    vec![("Content-Type", "application/rss+xml".to_owned())],
                    xml.into_bytes(),
                )
            }
            "/page-ok" => (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                br#"<!doctype html><html><head><title>Article Success</title></head><body><article><h1>Full Extracted Heading</h1><p>This comprehensive full-article paragraph proves revision 2 extraction worked end to end.</p></article></body></html>"#.to_vec(),
            ),
            _ => (404, Vec::new(), b"not found".to_vec()),
        }
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let mut cfg = default_feed_cfg(server.url("/full-feed.xml"), true);
    cfg.content_mode = SubscriptionFeedContentMode::FullArticle;

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Full Mode Journal".to_owned(),
            config: Some(cfg),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();

    let sync_res = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(sync_res.run.ingested_count, 2);
    assert_eq!(sync_res.enqueued_jobs, 2);

    // Process FetchWebpage -> EmbedDocument -> ProcessPipeline for both entries.
    let jobs = core.process_jobs(20).expect("run worker jobs");
    let ok_hits = core.search("comprehensive full-article", 5).unwrap();
    assert_eq!(ok_hits.len(), 1);
    let ok_item = core.get_item(&ok_hits[0].id).unwrap().unwrap();
    assert_eq!(ok_item.revision, 2);
    assert!(jobs.iter().any(|j| {
        j.item_id().map(|id| id.to_string()) == Some(ok_item.id.clone())
            && j.job_type() == JobType::FetchWebpage
            && j.status() == JobStatus::Succeeded
    }));
    assert!(jobs.iter().any(|j| {
        j.item_id().map(|id| id.to_string()) == Some(ok_item.id.clone())
            && j.job_type() == JobType::EmbedDocument
            && j.status() == JobStatus::Succeeded
    }));

    // Failure case retains revision 1 feed summary AND runs derived jobs on r1.
    let fallback_hits = core.search("Feed summary alpha retained", 5).unwrap();
    assert_eq!(fallback_hits.len(), 1);
    let fb_item = core.get_item(&fallback_hits[0].id).unwrap().unwrap();
    assert_eq!(fb_item.revision, 1);
    assert!(fb_item.content.contains("Feed summary alpha retained"));
    assert!(jobs.iter().any(|j| {
        j.item_id().map(|id| id.to_string()) == Some(fb_item.id.clone())
            && j.job_type() == JobType::FetchWebpage
            && j.status() == JobStatus::Failed
    }));
    assert!(jobs.iter().any(|j| {
        j.item_id().map(|id| id.to_string()) == Some(fb_item.id.clone())
            && j.job_type() == JobType::EmbedDocument
            && j.status() == JobStatus::Succeeded
    }));
    assert!(jobs.iter().any(|j| {
        j.item_id().map(|id| id.to_string()) == Some(fb_item.id.clone())
            && j.job_type() == JobType::ProcessPipeline
            && j.status() == JobStatus::Succeeded
    }));
}

#[test]
fn large_backlog_drains_oldest_first_without_advancing_etag_until_finished() {
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_ref = Arc::clone(&phase);

    let build_xml = |count: usize| -> Vec<u8> {
        let weekdays = ["Wed", "Thu", "Fri", "Sat", "Sun", "Mon", "Tue"];
        let mut items = String::new();
        // Publish newest-first like typical feeds
        for idx in (1..=count).rev() {
            let wd = weekdays[idx - 1];
            items.push_str(&format!(
                "<item><guid>bg-{idx}</guid><title>Backlog Item {idx}</title><link>https://backlog.example/{idx}</link><description>Entry {idx}</description><pubDate>{wd}, 0{idx} Apr 2026 08:00:00 +0000</pubDate></item>"
            ));
        }
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?><rss version="2.0"><channel><title>Backlog Feed</title>{items}</channel></rss>"#
        )
        .into_bytes()
    };

    let server = SubTestServer::start(move |req| {
        let p = phase_ref.load(Ordering::SeqCst);
        let inm = req.headers.get("if-none-match").cloned();
        if p == 1 {
            (
                200,
                vec![
                    ("Content-Type", "application/rss+xml".to_owned()),
                    ("ETag", "\"seed\"".to_owned()),
                ],
                build_xml(1),
            )
        } else {
            if inm.as_deref() == Some("\"v2\"") {
                return (304, Vec::new(), Vec::new());
            }
            (
                200,
                vec![
                    ("Content-Type", "application/rss+xml".to_owned()),
                    ("ETag", "\"v2\"".to_owned()),
                ],
                build_xml(6),
            )
        }
    });

    let (_dir, core) = open_test_core();
    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Backlog Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/rss.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: Some(2),
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();

    // Seed initial sync (bg-1)
    let r_seed = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(r_seed.run.ingested_count, 1);

    // 5 unseen entries (bg-2..bg-6) with max_items_per_sync = 2 -> 3 passes
    phase.store(2, Ordering::SeqCst);

    let pass1 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(pass1.run.status, SubscriptionRunStatus::Partial);
    assert_eq!(pass1.run.ingested_count, 2);

    let pass2 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(pass2.run.status, SubscriptionRunStatus::Partial);
    assert_eq!(pass2.run.ingested_count, 2);

    let pass3 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(pass3.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(pass3.run.ingested_count, 1);

    // Only AFTER backlog drains does client send ETag "v2" and observe 304.
    let pass4 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(pass4.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(pass4.run.fetched_count, 0);
    assert_eq!(pass4.subscription.ingested_count, 6);
}

#[test]
fn soft_delete_non_resurrection_cross_sub_dedup_and_ownership_deletion() {
    let server = SubTestServer::start(|req| {
        match req.path.as_str() {
        "/feed-a.xml" => (
            200,
            vec![("Content-Type", "application/rss+xml".to_owned())],
            br#"<rss version="2.0"><channel><title>Feed A</title>
                <item><guid>a-shared</guid><title>Shared URL Post</title><link>https://shared.example/post-1?utm_source=a</link><description>Shared body</description></item>
                <item><guid>a-only</guid><title>Exclusive From A</title><link>https://only-a.example/item</link><description>Only A body</description></item>
            </channel></rss>"#.to_vec(),
        ),
        "/feed-b.xml" => (
            200,
            vec![("Content-Type", "application/rss+xml".to_owned())],
            br#"<rss version="2.0"><channel><title>Feed B</title>
                <item><guid>b-shared</guid><title>Shared URL Post Reblog</title><link>https://shared.example/post-1?fbclid=xyz</link><description>Shared body b</description></item>
                <item><guid>b-manual-shared</guid><title>Manual Capture Overlap</title><link>https://manual.example/bookmark</link><description>Overlap</description></item>
                <item><guid>b-only</guid><title>Exclusive From B</title><link>https://only-b.example/item</link><description>Only B body</description></item>
            </channel></rss>"#.to_vec(),
        ),
        _ => (404, Vec::new(), Vec::new()),
    }
    });

    let (_dir, core) = open_test_core();

    // User manually captures https://manual.example/bookmark first
    let manual = core
        .capture_url(CaptureUrlInput {
            url: "https://manual.example/bookmark".to_owned(),
            title: Some("Manual Bookmark".to_owned()),
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
            enqueue_fetch: false,
        })
        .unwrap();

    let sub_a = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Feed A".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed-a.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let res_a = core.sync_subscription_now(&sub_a.id).unwrap();
    assert_eq!(res_a.run.ingested_count, 2);

    // Sync B: two items share canonical URLs with Feed A and Manual Bookmark -> deduped; 1 exclusive created.
    let sub_b = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Feed B".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed-b.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();
    let res_b = core.sync_subscription_now(&sub_b.id).unwrap();
    assert_eq!(res_b.run.deduped_count, 2);
    assert_eq!(res_b.run.ingested_count, 1);

    // Delete Feed A's exclusive item via desktop_delete_item -> future sync does NOT resurrect it
    let only_a_id = core.search("Exclusive From A", 5).unwrap()[0].id.clone();
    core.desktop_delete_item(&only_a_id).unwrap();
    assert!(core.get_item(&only_a_id).unwrap().is_none());

    let res_a_again = core.sync_subscription_now(&sub_a.id).unwrap();
    assert_eq!(res_a_again.run.ingested_count, 0);
    assert!(core.get_item(&only_a_id).unwrap().is_none());

    // Delete Feed B with delete_ingested_items = true -> deletes ONLY b-only, retains shared + manual!
    let shared_a_id = core.search("Shared URL Post", 5).unwrap()[0].id.clone();
    let del_b = core
        .delete_subscription(DeleteSubscriptionInput {
            id: sub_b.id,
            delete_ingested_items: true,
        })
        .unwrap();
    assert_eq!(del_b.deleted_exclusive_items, 1);
    assert_eq!(del_b.retained_shared_items, 2);

    assert!(core.get_item(&shared_a_id).unwrap().is_some());
    assert!(core.get_item(&manual.item.id).unwrap().is_some());
    assert!(core.search("Exclusive From B", 5).unwrap().is_empty());
}

struct MockPowerMonitor {
    state: Mutex<PowerState>,
    sender: Mutex<Option<mpsc::Sender<PowerEvent>>>,
}

impl MockPowerMonitor {
    fn new(initial: PowerState) -> Self {
        Self {
            state: Mutex::new(initial),
            sender: Mutex::new(None),
        }
    }

    fn set_state(&self, next: PowerState) {
        *self.state.lock().unwrap() = next;
        if let Some(tx) = self.sender.lock().unwrap().as_ref() {
            let _ = tx.send(PowerEvent::StatusChanged(next));
        }
    }
}

impl PowerMonitor for MockPowerMonitor {
    fn current_state(&self) -> PowerState {
        *self.state.lock().unwrap()
    }

    fn subscribe(&self, sender: mpsc::Sender<PowerEvent>) -> Option<PowerListenerHandle> {
        *self.sender.lock().unwrap() = Some(sender);
        Some(PowerListenerHandle::new(|| {}))
    }
}

#[test]
fn opml_roundtrip_and_scheduler_power_gating() {
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_ref = Arc::clone(&hits);
    let server = SubTestServer::start(move |req| {
        if req.path == "/power.xml" {
            hits_ref.fetch_add(1, Ordering::SeqCst);
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                br#"<rss version="2.0"><channel><title>Power Feed</title><item><guid>p1</guid><title>Power Entry</title></item></channel></rss>"#.to_vec(),
            );
        }
        (404, Vec::new(), Vec::new())
    });

    let dir = TempDataDir::new();
    let monitor = Arc::new(MockPowerMonitor::new(PowerState {
        on_ac: false,
        battery_percent: Some(25),
        energy_saver: true,
    }));
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_power_monitor(Arc::clone(&monitor) as Arc<dyn PowerMonitor>);

    // Verify OPML import & duplicate skipping + export
    let opml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
        <opml version="2.0"><body>
          <outline text="Tech">
            <outline text="Power Feed" xmlUrl="{}" />
            <outline text="Second Feed" xmlUrl="{}" />
          </outline>
        </body></opml>"#,
        server.url("/power.xml"),
        server.url("/second.xml"),
    );
    let imp1 = core
        .import_opml(ImportOpmlInput {
            opml_xml: opml.clone(),
            allow_private_network: true,
            default_content_mode: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            auto_pipeline_mode: None,
        })
        .unwrap();
    assert_eq!(imp1.created_count, 2);
    assert_eq!(imp1.skipped_duplicate_count, 0);

    let imp2 = core
        .import_opml(ImportOpmlInput {
            opml_xml: opml,
            allow_private_network: true,
            default_content_mode: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            auto_pipeline_mode: None,
        })
        .unwrap();
    assert_eq!(imp2.created_count, 0);
    assert_eq!(imp2.skipped_duplicate_count, 2);

    let exported = core.export_opml().unwrap();
    assert_eq!(exported.exported_count, 2);
    assert!(exported.opml_xml.contains(&server.url("/power.xml")));

    // Remove second.xml so only /power.xml remains before starting scheduler
    core.delete_subscription(DeleteSubscriptionInput {
        id: imp1.created_ids[1].clone(),
        delete_ingested_items: false,
    })
    .unwrap();

    core.update_subscription_settings(SubscriptionSettings {
        pause_on_energy_saver: true,
        ..SubscriptionSettings::default()
    })
    .unwrap();

    core.start_worker()
        .expect("start worker + SubscriptionService");
    thread::sleep(Duration::from_millis(120));

    let rt_paused = core.get_subscription_runtime_status().unwrap();
    assert!(rt_paused.running);
    assert!(rt_paused.paused_by_power);
    assert_eq!(
        rt_paused.power_pause_reason.as_deref(),
        Some("energy_saver")
    );
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "scheduler must stay paused under energy_saver"
    );

    // Explicit manual sync still runs cleanly despite energy saver
    let manual = core.sync_subscription_now(&imp1.created_ids[0]).unwrap();
    assert_eq!(manual.run.ingested_count, 1);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // Update subscription pause state / resume AC -> verify power pause clears
    monitor.set_state(PowerState {
        on_ac: true,
        battery_percent: Some(100),
        energy_saver: false,
    });
    core.update_subscription(UpdateSubscriptionInput {
        id: imp1.created_ids[0].clone(),
        poll_interval_sec: Some(300),
        ..Default::default()
    })
    .unwrap();
    thread::sleep(Duration::from_millis(120));
    let rt_resumed = core.get_subscription_runtime_status().unwrap();
    assert!(!rt_resumed.paused_by_power);

    core.stop_worker().expect("stop worker");
}

#[test]
fn concurrent_sync_serializes_without_missing_run_or_duplicates() {
    let feed_hits = Arc::new(AtomicUsize::new(0));
    let feed_hits_ref = Arc::clone(&feed_hits);
    let server = SubTestServer::start(move |req| {
        if req.path == "/slow.xml" {
            let hit = feed_hits_ref.fetch_add(1, Ordering::SeqCst);
            if hit == 0 {
                thread::sleep(Duration::from_millis(250));
            }
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                br#"<rss version="2.0"><channel><title>Concurrent Feed</title><item><guid>c1</guid><title>Shared Item</title><link>https://example.com/c1</link><description>Body</description></item></channel></rss>"#.to_vec(),
            );
        }
        (404, Vec::new(), Vec::new())
    });

    let dir = TempDataDir::new();
    let core_a = Arc::new(IwCore::open(Some(dir.path())).expect("open core_a"));
    let core_b = Arc::new(IwCore::open(Some(dir.path())).expect("open core_b"));

    let sub = core_a
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Concurrent Sub".to_owned(),
            config: Some(default_feed_cfg(server.url("/slow.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    let sub_id_a = sub.id.clone();
    let sub_id_b = sub.id.clone();
    let handle_a = thread::spawn(move || core_a.sync_subscription_now(&sub_id_a));
    thread::sleep(Duration::from_millis(50));
    let handle_b = thread::spawn(move || core_b.sync_subscription_now(&sub_id_b));

    let res_a = handle_a.join().expect("thread a").expect("sync a ok");
    let res_b = handle_b.join().expect("thread b").expect("sync b ok");
    assert_eq!(res_a.run.ingested_count + res_b.run.ingested_count, 1);

    let inspect_core = IwCore::open(Some(dir.path())).expect("reopen core");
    let runs = inspect_core
        .list_subscription_runs(ListSubscriptionRunsInput {
            subscription_id: sub.id,
            limit: None,
            offset: None,
        })
        .unwrap();
    assert_eq!(runs.len(), 2);
    assert!(
        runs.iter()
            .all(|r| r.status == SubscriptionRunStatus::Succeeded),
        "no run may remain in running state or fail: {runs:?}"
    );
}

#[test]
fn error_status_subscriptions_remain_eligible_for_sync_all_and_scheduled_retry() {
    let healthy = Arc::new(AtomicBool::new(false));
    let healthy_ref = Arc::clone(&healthy);
    let hits = Arc::new(AtomicUsize::new(0));
    let hits_ref = Arc::clone(&hits);

    let server = SubTestServer::start(move |req| {
        if req.path == "/flaky.xml" {
            hits_ref.fetch_add(1, Ordering::SeqCst);
            if healthy_ref.load(Ordering::SeqCst) {
                return (
                    200,
                    vec![("Content-Type", "application/rss+xml".to_owned())],
                    br#"<rss version="2.0"><channel><title>Recovered</title><item><guid>rec-1</guid><title>Back Online</title><link>https://example.com/rec-1</link><description>Recovered body</description></item></channel></rss>"#.to_vec(),
                );
            }
            return (500, Vec::new(), b"upstream 500".to_vec());
        }
        (404, Vec::new(), Vec::new())
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open core");
    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Flaky Sub".to_owned(),
            config: Some(default_feed_cfg(server.url("/flaky.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: Some(300),
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    // Five consecutive 500s transition status -> Error with exponential backoff.
    for expected_failures in 1..=5_u32 {
        let res = core.sync_subscription_now(&sub.id).unwrap();
        assert_eq!(res.run.status, SubscriptionRunStatus::Failed);
        assert_eq!(res.subscription.consecutive_failures, expected_failures);
    }
    let subs_after_5 = core.list_subscriptions().unwrap();
    assert_eq!(subs_after_5[0].status, SubscriptionStatus::Error);
    assert!(subs_after_5[0].backoff_until.is_some());

    // `sync_all_subscriptions` MUST still include the enabled Error subscription.
    let all_err = core.sync_all_subscriptions().unwrap();
    assert_eq!(all_err.results.len(), 1);
    assert_eq!(all_err.failed_count, 1);
    assert_eq!(all_err.results[0].subscription.consecutive_failures, 6);
    assert_eq!(hits.load(Ordering::SeqCst), 6);

    // Put subscription due for scheduled backoff retry and recover upstream -> background
    // `SubscriptionService` must automatically poll it and restore Active.
    healthy.store(true, Ordering::SeqCst);
    let past = chrono::Utc::now() - chrono::Duration::seconds(10);
    let raw_db = inflow_storage::db::Db::open(dir.path().join("infoworld.db")).unwrap();
    raw_db
        .write(|tx| {
            inflow_storage::subscriptions::update_subscription_sync_state(
                tx,
                &inflow_storage::subscriptions::SubscriptionSyncStatePatch {
                    id: sub.id.clone(),
                    status: SubscriptionStatus::Error,
                    config_json: None,
                    cursor_json: "{}".to_owned(),
                    last_synced_at: None,
                    next_sync_at: Some(past),
                    consecutive_failures: 6,
                    backoff_until: Some(past),
                    last_error_code: Some("subscription_sync_error".to_owned()),
                    last_error_message: Some("upstream 500".to_owned()),
                    updated_at: past,
                },
            )?;
            Ok(())
        })
        .unwrap();
    drop(raw_db);

    let monitor = Arc::new(MockPowerMonitor::new(PowerState {
        on_ac: true,
        battery_percent: Some(100),
        energy_saver: false,
    }));
    let core_bg = IwCore::open(Some(dir.path()))
        .expect("reopen with monitor")
        .with_power_monitor(monitor);
    core_bg.start_worker().expect("start worker");

    let mut recovered = false;
    for _ in 0..40 {
        let list = core_bg.list_subscriptions().unwrap();
        if list[0].status == SubscriptionStatus::Active && list[0].ingested_count == 1 {
            recovered = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    core_bg.stop_worker().expect("stop worker");
    assert!(
        recovered,
        "background scheduler must auto-retry expired Error subscriptions and restore Active"
    );
}

#[test]
fn follow_item_updates_creates_revisions_only_when_enabled_and_preserves_shared_and_deleted() {
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_ref = Arc::clone(&phase);

    let server = SubTestServer::start(move |req| {
        if req.path == "/updates.xml" {
            let ver = phase_ref.load(Ordering::SeqCst);
            let (title, body) = match ver {
                1 => ("Guide v1", "First version of the guide."),
                2 => (
                    "Guide v2",
                    "Updated second version with expanded benchmarks.",
                ),
                _ => ("Guide v3", "Third version edited after user deletion."),
            };
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
                <rss version="2.0"><channel><title>Update Feed</title>
                  <item>
                    <guid>shared-guid</guid>
                    <title>{title}</title>
                    <link>http://127.0.0.1/shared-post</link>
                    <description>{body}</description>
                  </item>
                </channel></rss>"#
            );
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                xml.into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });

    let (_dir, core) = open_test_core();

    // Sub 1 has follow_item_updates = true and owns `shared-guid`.
    let mut cfg_follow = default_feed_cfg(server.url("/updates.xml"), true);
    cfg_follow.follow_item_updates = true;
    let sub_follow = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Follow Sub".to_owned(),
            config: Some(cfg_follow),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: vec!["follow".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();

    // Sub 2 points at the same canonical URL with follow_item_updates = false (and will link_existing).
    let sub_fixed = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Static Sub".to_owned(),
            config: Some(default_feed_cfg(server.url("/updates.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: None,
            sync_immediately: None,
        })
        .unwrap();

    // Sync v1 -> sub_follow creates item at r1; sub_fixed links_existing.
    let s1 = core.sync_subscription_now(&sub_follow.id).unwrap();
    assert_eq!(s1.run.ingested_count, 1);
    let f1 = core.sync_subscription_now(&sub_fixed.id).unwrap();
    assert_eq!(f1.run.deduped_count, 1);

    let items_v1 = core.search("First version", 5).unwrap();
    assert_eq!(items_v1.len(), 1);
    let item_id = items_v1[0].id.clone();

    // Flip upstream feed to v2
    phase.store(2, Ordering::SeqCst);

    // sub_fixed (follow_item_updates = false) ignores the change
    let f2 = core.sync_subscription_now(&sub_fixed.id).unwrap();
    assert_eq!(f2.run.ingested_count, 0);
    let still_r1 = core.get_item(&item_id).unwrap().unwrap();
    assert_eq!(still_r1.revision, 1);

    // sub_follow (follow_item_updates = true) advances r1 -> r2 with updated body & title
    let s2 = core.sync_subscription_now(&sub_follow.id).unwrap();
    assert_eq!(s2.run.ingested_count, 1);
    let r2_item = core.get_item(&item_id).unwrap().unwrap();
    assert_eq!(r2_item.revision, 2);
    assert_eq!(r2_item.title, "Guide v2");
    assert!(r2_item.content.contains("Updated second version"));
    let detail_r2 = core.get_item_detail(&item_id).unwrap();
    assert_eq!(detail_r2["revisions"].as_array().unwrap().len(), 2);

    // Syncing again with unchanged v2 content must be a no-op (stays r2)
    let s3 = core.sync_subscription_now(&sub_follow.id).unwrap();
    assert_eq!(s3.run.ingested_count, 0);
    assert_eq!(core.get_item(&item_id).unwrap().unwrap().revision, 2);

    // Even if sub_fixed turns on follow_item_updates, `linked_existing` never overwrites items it didn't create.
    core.update_subscription(UpdateSubscriptionInput {
        id: sub_fixed.id.clone(),
        config: Some({
            let mut c = default_feed_cfg(server.url("/updates.xml"), true);
            c.follow_item_updates = true;
            c
        }),
        ..Default::default()
    })
    .unwrap();
    let f3 = core.sync_subscription_now(&sub_fixed.id).unwrap();
    assert_eq!(f3.run.ingested_count, 0);
    assert_eq!(core.get_item(&item_id).unwrap().unwrap().revision, 2);

    // Soft-delete item and change upstream content -> follow_item_updates must NEVER resurrect it.
    core.desktop_delete_item(&item_id).unwrap();
    phase.store(3, Ordering::SeqCst);
    let s4 = core.sync_subscription_now(&sub_follow.id).unwrap();
    assert_eq!(s4.run.ingested_count, 0);
    assert!(core.get_item(&item_id).unwrap().is_none());
}

#[test]
fn library_mutated_hook_fires_only_when_items_are_ingested_manually_or_in_background() {
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_ref = Arc::clone(&phase);

    let server = SubTestServer::start(move |req| {
        if req.path == "/hook.xml" {
            let ver = phase_ref.load(Ordering::SeqCst);
            let item_xml = if ver == 1 {
                r#"<item><guid>h1</guid><title>Hook One</title><link>http://127.0.0.1/h1</link><description>One</description></item>"#
            } else {
                r#"<item><guid>h1</guid><title>Hook One</title><link>http://127.0.0.1/h1</link><description>One</description></item>
                   <item><guid>h2</guid><title>Hook Two</title><link>http://127.0.0.1/h2</link><description>Two</description></item>"#
            };
            let xml = format!(
                r#"<?xml version="1.0" encoding="utf-8"?>
                <rss version="2.0"><channel><title>Hook Feed</title>{item_xml}</channel></rss>"#
            );
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                xml.into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });

    let hook_hits = Arc::new(AtomicUsize::new(0));
    let hook_hits_ref = Arc::clone(&hook_hits);

    let dir = TempDataDir::new();
    let monitor = Arc::new(MockPowerMonitor::new(PowerState {
        on_ac: true,
        battery_percent: Some(100),
        energy_saver: false,
    }));
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_power_monitor(monitor);
    core.set_library_mutated_hook(Arc::new(move || {
        hook_hits_ref.fetch_add(1, Ordering::SeqCst);
    }));

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Hook Sub".to_owned(),
            config: Some(default_feed_cfg(server.url("/hook.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: Some(300),
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    // Creating alone must NOT fire library mutated hook.
    assert_eq!(hook_hits.load(Ordering::SeqCst), 0);

    // Manual sync ingesting 1 item MUST fire hook once.
    let s1 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s1.run.ingested_count, 1);
    assert_eq!(hook_hits.load(Ordering::SeqCst), 1);

    // Unchanged repeat sync (ingested_count == 0) must NOT fire hook.
    let s2 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s2.run.ingested_count, 0);
    assert_eq!(hook_hits.load(Ordering::SeqCst), 1);

    // Make subscription due and add a new item upstream, then start background worker.
    phase.store(2, Ordering::SeqCst);
    let past = chrono::Utc::now() - chrono::Duration::seconds(10);
    let raw_db = inflow_storage::db::Db::open(dir.path().join("infoworld.db")).unwrap();
    raw_db
        .write(|tx| {
            inflow_storage::subscriptions::update_subscription_sync_state(
                tx,
                &inflow_storage::subscriptions::SubscriptionSyncStatePatch {
                    id: sub.id.clone(),
                    status: SubscriptionStatus::Active,
                    config_json: None,
                    cursor_json: "{}".to_owned(),
                    last_synced_at: Some(past),
                    next_sync_at: Some(past),
                    consecutive_failures: 0,
                    backoff_until: None,
                    last_error_code: None,
                    last_error_message: None,
                    updated_at: past,
                },
            )?;
            Ok(())
        })
        .unwrap();
    drop(raw_db);

    core.start_worker().expect("start worker");
    let mut fired_bg = false;
    for _ in 0..40 {
        if hook_hits.load(Ordering::SeqCst) >= 2 {
            fired_bg = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    core.stop_worker().expect("stop worker");
    assert!(
        fired_bg,
        "background SubscriptionService must invoke library_mutated_hook when new items are ingested"
    );
}

#[derive(Clone)]
struct CoreMockEmail {
    uid: u32,
    internal_date: &'static str,
    raw: Vec<u8>,
}

#[derive(Clone)]
struct CoreMockMailbox {
    uid_validity: u32,
    messages: Vec<CoreMockEmail>,
}

struct CoreMockImapServer {
    port: u16,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<std::collections::BTreeMap<String, CoreMockMailbox>>>,
    expected_user: Arc<Mutex<String>>,
    expected_pass: Arc<Mutex<String>>,
    commands: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CoreMockImapServer {
    fn start(
        expected_user: &'static str,
        initial_pass: &str,
        initial_boxes: std::collections::BTreeMap<String, CoreMockMailbox>,
    ) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind mock IMAP");
        listener.set_nonblocking(true).expect("nonblocking IMAP");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let state = Arc::new(Mutex::new(initial_boxes));
        let state_bg = Arc::clone(&state);
        let expected_user = Arc::new(Mutex::new(expected_user.to_owned()));
        let user_bg = Arc::clone(&expected_user);
        let expected_pass = Arc::new(Mutex::new(initial_pass.to_owned()));
        let pass_bg = Arc::clone(&expected_pass);
        let commands = Arc::new(Mutex::new(Vec::new()));
        let cmds_bg = Arc::clone(&commands);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let s_ref = Arc::clone(&state_bg);
                        let u_ref = Arc::clone(&user_bg);
                        let p_ref = Arc::clone(&pass_bg);
                        let c_ref = Arc::clone(&cmds_bg);
                        thread::spawn(move || {
                            serve_core_mock_imap(stream, &u_ref, &p_ref, &s_ref, &c_ref);
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            stop,
            state,
            expected_user,
            expected_pass,
            commands,
            handle: Some(handle),
        }
    }
}

impl Drop for CoreMockImapServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn serve_core_mock_imap(
    stream: std::net::TcpStream,
    expected_user: &Mutex<String>,
    expected_pass: &Mutex<String>,
    boxes: &Mutex<std::collections::BTreeMap<String, CoreMockMailbox>>,
    commands: &Mutex<Vec<String>>,
) {
    use std::io::{BufRead, BufReader};
    let mut writer = stream.try_clone().expect("clone");
    let mut reader = BufReader::new(stream);
    let _ = writer.write_all(b"* OK [CAPABILITY IMAP4rev1 ID] Mock Core IMAP Ready\r\n");
    let _ = writer.flush();

    let mut authed = false;
    let mut active_box: Option<String> = None;

    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        commands.lock().unwrap().push(trimmed.to_owned());
        let Some((tag, rest)) = trimmed.split_once(' ') else {
            continue;
        };
        let upper = rest.to_ascii_uppercase();
        if upper == "LOGOUT" {
            let _ = writer.write_all(format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes());
            let _ = writer.flush();
            break;
        }
        if upper.starts_with("LOGIN ") {
            let parts = parse_quoted_imap_tokens(&rest[6..]);
            let want_user = expected_user.lock().unwrap().clone();
            let want_pass = expected_pass.lock().unwrap().clone();
            if parts.len() >= 2 && parts[0] == want_user && parts[1] == want_pass {
                authed = true;
                let _ = writer.write_all(format!("{tag} OK LOGIN\r\n").as_bytes());
            } else {
                let _ = writer.write_all(format!("{tag} NO [AUTHENTICATIONFAILED]\r\n").as_bytes());
            }
            let _ = writer.flush();
            continue;
        }
        if !authed {
            let _ = writer.write_all(format!("{tag} NO Authenticate first\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("ID ") {
            let _ = writer.write_all(format!("* ID NIL\r\n{tag} OK ID\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("LIST ") {
            let guard = boxes.lock().unwrap();
            for k in guard.keys() {
                let _ = writer.write_all(format!("* LIST () \"/\" \"{k}\"\r\n").as_bytes());
            }
            let _ = writer.write_all(format!("{tag} OK LIST\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("EXAMINE ") {
            let parts = parse_quoted_imap_tokens(&rest[8..]);
            let name = parts.first().cloned().unwrap_or_default();
            let guard = boxes.lock().unwrap();
            if let Some(mb) = guard.get(&name) {
                active_box = Some(name);
                let uid_next = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0) + 1;
                let resp = format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY {}]\r\n* OK [UIDNEXT {}]\r\n{tag} OK EXAMINE\r\n",
                    mb.messages.len(),
                    mb.uid_validity,
                    uid_next
                );
                let _ = writer.write_all(resp.as_bytes());
            } else {
                let _ = writer.write_all(format!("{tag} NO missing\r\n").as_bytes());
            }
            let _ = writer.flush();
            continue;
        }
        if let Some(crit) = upper.strip_prefix("UID SEARCH ") {
            let Some(ref box_name) = active_box else {
                let _ = writer.write_all(format!("{tag} BAD\r\n").as_bytes());
                let _ = writer.flush();
                continue;
            };
            let guard = boxes.lock().unwrap();
            let mb = guard.get(box_name).unwrap();
            let mut uid_bounds: Option<(u32, Option<u32>)> = None;
            let mut tokens = crit.split_whitespace().peekable();
            while let Some(tok) = tokens.next() {
                if tok == "UID" {
                    if let Some(spec) = tokens.next() {
                        if let Some((lo_s, hi_s)) = spec.split_once(':') {
                            let lo = lo_s.parse::<u32>().unwrap_or(1);
                            let hi = if hi_s == "*" {
                                None
                            } else {
                                hi_s.parse::<u32>().ok()
                            };
                            uid_bounds = Some((lo, hi));
                        }
                    }
                }
            }
            let mut matched: Vec<u32> = mb
                .messages
                .iter()
                .filter(|m| match uid_bounds {
                    Some((lo, Some(hi))) => m.uid >= lo && m.uid <= hi,
                    Some((lo, None)) => m.uid >= lo,
                    None => true,
                })
                .map(|m| m.uid)
                .collect();
            if matches!(uid_bounds, Some((_, None))) && matched.is_empty() {
                if let Some(max_u) = mb.messages.iter().map(|m| m.uid).max() {
                    matched.push(max_u);
                }
            }
            matched.sort_unstable();
            let joined = matched
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let _ =
                writer.write_all(format!("* SEARCH {joined}\r\n{tag} OK SEARCH\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("UID FETCH ") {
            let Some(ref box_name) = active_box else {
                let _ = writer.write_all(format!("{tag} BAD\r\n").as_bytes());
                let _ = writer.flush();
                continue;
            };
            let uid_list_str = rest["UID FETCH ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            let want: Vec<u32> = uid_list_str
                .split(',')
                .filter_map(|s| s.parse().ok())
                .collect();
            let guard = boxes.lock().unwrap();
            let mb = guard.get(box_name).unwrap();
            for (idx, msg) in mb.messages.iter().enumerate() {
                if want.contains(&msg.uid) {
                    let head = format!(
                        "* {} FETCH (UID {} INTERNALDATE \"{}\" BODY[] {{{}}}\r\n",
                        idx + 1,
                        msg.uid,
                        msg.internal_date,
                        msg.raw.len()
                    );
                    let _ = writer.write_all(head.as_bytes());
                    let _ = writer.write_all(&msg.raw);
                    let _ = writer.write_all(b")\r\n");
                }
            }
            let _ = writer.write_all(format!("{tag} OK FETCH\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        let _ = writer.write_all(format!("{tag} BAD unknown\r\n").as_bytes());
        let _ = writer.flush();
    }
}

fn parse_quoted_imap_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = raw.trim().chars().peekable();
    while let Some(&ch) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        if ch == '"' {
            chars.next();
            let mut s = String::new();
            let mut escaped = false;
            for c in chars.by_ref() {
                if escaped {
                    s.push(c);
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    break;
                } else {
                    s.push(c);
                }
            }
            out.push(s);
        } else {
            let mut s = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() {
                    break;
                }
                s.push(c);
                chars.next();
            }
            out.push(s);
        }
    }
    out
}

fn build_plain_email(
    msg_id: &str,
    from: &str,
    subject: &str,
    body: &str,
    extra_headers: &str,
) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: reader@example.com\r\nSubject: {subject}\r\nDate: Fri, 18 Dec 2026 02:00:00 +0000\r\nMessage-ID: <{msg_id}>\r\n{extra_headers}Content-Type: text/plain; charset=utf-8\r\n\r\n{body}"
    )
    .into_bytes()
}

fn build_email_with_attachments(msg_id: &str, from: &str, subject: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: me@example.com\r\nSubject: {subject}\r\nDate: Fri, 18 Dec 2026 03:00:00 +0000\r\nMessage-ID: <{msg_id}>\r\nContent-Type: multipart/mixed; boundary=\"BOUND42\"\r\n\r\n--BOUND42\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>See attached report.</p><img src=\"https://track.example/pixel.png\" width=\"1\" height=\"1\" alt=\"\"/>\r\n--BOUND42\r\nContent-Type: application/pdf\r\nContent-Disposition: attachment; filename=\"report.pdf\"\r\nContent-Transfer-Encoding: base64\r\n\r\nJVBERi0xLjQK\r\n--BOUND42\r\nContent-Type: image/png\r\nContent-Disposition: inline; filename=\"logo.png\"\r\nContent-ID: <logo@example.com>\r\nContent-Transfer-Encoding: base64\r\n\r\niVBORw==\r\n--BOUND42\r\nContent-Type: application/x-msdownload\r\nContent-Disposition: attachment; filename=\"payload.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\nTVqQ\r\n--BOUND42--\r\n"
    )
    .into_bytes()
}

#[test]
fn email_imap_probe_sync_multi_mailbox_backlog_uidvalidity_and_policies() {
    let mut initial_boxes = std::collections::BTreeMap::new();
    initial_boxes.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            uid_validity: 100,
            messages: vec![CoreMockEmail {
                uid: 500,
                internal_date: "18-Dec-2026 01:00:00 +0000",
                raw: build_plain_email(
                    "core-i500@digest.example",
                    "Editor <ed@digest.example>",
                    "Core Inbox 500",
                    "Initial inbox message body.",
                    "",
                ),
            }],
        },
    );
    initial_boxes.insert(
        "Newsletters".to_owned(),
        CoreMockMailbox {
            uid_validity: 200,
            messages: vec![CoreMockEmail {
                uid: 1,
                internal_date: "18-Dec-2026 01:15:00 +0000",
                raw: build_plain_email(
                    "core-n1@digest.example",
                    "News <news@digest.example>",
                    "Core News 1",
                    "Initial newsletter message body.",
                    "",
                ),
            }],
        },
    );
    let cjk_utf7 = inflow_subscriptions::encode_mailbox_name("财经周报");
    initial_boxes.insert(
        cjk_utf7,
        CoreMockMailbox {
            uid_validity: 300,
            messages: Vec::new(),
        },
    );

    let srv = CoreMockImapServer::start("alice@example.com", "app-secret-1", initial_boxes);
    let (_dir, core) = open_test_core();

    let hook_hits = Arc::new(AtomicUsize::new(0));
    let hook_ref = Arc::clone(&hook_hits);
    core.set_library_mutated_hook(Arc::new(move || {
        hook_ref.fetch_add(1, Ordering::SeqCst);
    }));

    let email_cfg = SubscriptionEmailConfigDto {
        host: "127.0.0.1".to_owned(),
        port: srv.port,
        security: SubscriptionImapSecurity::PlaintextLocalOnly,
        mailboxes: vec!["INBOX".to_owned(), "Newsletters".to_owned()],
        allow_private_network: true,
        lookback_days: 7,
        initial_max_items: 10,
        filters: SubscriptionFilterRulesDto {
            blocked_senders: vec!["noisy@spam.example".to_owned()],
            ..Default::default()
        },
        skip_auto_submitted: true,
        attachment_policy: SubscriptionEmailAttachmentPolicy::Ignore,
        save_inline_images: false,
        send_imap_id: true,
        preset_id: Some("custom".to_owned()),
    };

    // Bad password must fail probe cleanly.
    let bad_probe = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            config: None,
            email_config: Some(email_cfg.clone()),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "alice@example.com".to_owned(),
                password: "wrong-password".to_owned(),
            }),
        })
        .expect_err("wrong IMAP password must fail probe");
    assert_eq!(bad_probe.code(), ErrorCode::SubscriptionAuthError);

    let good_cred = SubscriptionCredentialInput::ImapPassword {
        username: "alice@example.com".to_owned(),
        password: "app-secret-1".to_owned(),
    };
    let probe = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            config: None,
            email_config: Some(email_cfg.clone()),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(good_cred.clone()),
        })
        .expect("good probe");
    assert!(probe.ok);
    assert_eq!(probe.resolved_kind, SubscriptionKind::EmailImap);
    assert!(probe.mailboxes.contains(&"INBOX".to_owned()));
    assert!(probe.mailboxes.contains(&"财经周报".to_owned()));

    // Privacy check: Private + CloudAllowed refused; Normal defaults to CloudAllowed.
    let priv_err = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Private Conflict".to_owned(),
            config: None,
            email_config: Some(email_cfg.clone()),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(good_cred.clone()),
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect_err("private + cloud_allowed refused");
    assert_eq!(priv_err.code(), ErrorCode::ValidationError);

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Work Digest".to_owned(),
            config: None,
            email_config: Some(email_cfg),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(good_cred),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: vec!["inbox-digest".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: Some(2),
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create email sub");
    assert_eq!(sub.security_level, SecurityLevel::Normal);
    assert_eq!(sub.cloud_policy, CloudPolicy::CloudAllowed);
    assert!(sub.credential_configured);
    assert!(sub.config.is_none());
    assert!(sub.email_config.is_some());

    // Sync 1 (initial): ingests both INBOX UID 500 & Newsletters UID 1, fires hook.
    let s1 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s1.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s1.run.ingested_count, 2);
    assert_eq!(hook_hits.load(Ordering::SeqCst), 1);

    // Search & verify ItemType::Email + populated `email_meta`.
    let hits = core.search("Initial newsletter", 5).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].primary_type, ItemType::Email);
    let lib_item = core.get_item(&hits[0].id).unwrap().expect("email item");
    assert_eq!(lib_item.primary_type, ItemType::Email);
    let meta = lib_item.email_meta.expect("email_meta hydrated");
    assert_eq!(meta.mailbox.as_deref(), Some("Newsletters"));
    assert_eq!(meta.subscription_name.as_deref(), Some("Work Digest"));
    assert_eq!(meta.from.as_deref(), Some("News <news@digest.example>"));

    // OPML export must skip EmailImap subscriptions cleanly.
    let opml = core.export_opml().unwrap();
    assert_eq!(opml.exported_count, 0);

    // Append 3 new items (1 Auto-Submitted, 1 blocked sender, 1 real backlog).
    {
        let mut g = srv.state.lock().unwrap();
        let inbox = g.get_mut("INBOX").unwrap();
        inbox.messages.push(CoreMockEmail {
            uid: 501,
            internal_date: "18-Dec-2026 02:00:00 +0000",
            raw: build_plain_email(
                "auto-ooo@ex",
                "bot@ex.com",
                "Out of Office",
                "Auto reply text",
                "Auto-Submitted: auto-replied\r\n",
            ),
        });
        inbox.messages.push(CoreMockEmail {
            uid: 502,
            internal_date: "18-Dec-2026 02:10:00 +0000",
            raw: build_plain_email(
                "blocked-1@spam.example",
                "Spammer <noisy@spam.example>",
                "Blocked Offer",
                "Buy now",
                "",
            ),
        });
        let news = g.get_mut("Newsletters").unwrap();
        news.messages.push(CoreMockEmail {
            uid: 2,
            internal_date: "18-Dec-2026 03:00:00 +0000",
            raw: build_plain_email(
                "core-n2@digest.example",
                "News <news@digest.example>",
                "Core News 2",
                "Second newsletter issue.",
                "",
            ),
        });
    }

    let s2 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s2.run.status, SubscriptionRunStatus::Partial);
    assert_eq!(s2.run.filtered_count, 2);
    assert_eq!(s2.run.ingested_count, 0);

    let s3 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s3.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s3.run.ingested_count, 1);

    // Bump UIDVALIDITY on INBOX -> re-sync deduplicates via Message-ID with zero duplicates.
    {
        let mut g = srv.state.lock().unwrap();
        let inbox = g.get_mut("INBOX").unwrap();
        inbox.uid_validity = 900;
        inbox.messages = vec![CoreMockEmail {
            uid: 10,
            internal_date: "18-Dec-2026 04:00:00 +0000",
            raw: build_plain_email(
                "core-i500@digest.example",
                "Editor <ed@digest.example>",
                "Core Inbox 500",
                "Initial inbox message body.",
                "",
            ),
        }];
    }
    let s4 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s4.run.ingested_count, 0);
    assert_eq!(s4.run.deduped_count, 1);

    // Rotate password upstream -> sync transitions subscription -> AuthRequired.
    *srv.expected_pass.lock().unwrap() = "rotated-secret".to_owned();
    let s5 = core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(s5.run.status, SubscriptionRunStatus::Failed);
    assert_eq!(s5.subscription.status, SubscriptionStatus::AuthRequired);

    // Strict read-only protocol check.
    let cmds = srv.commands.lock().unwrap();
    for cmd in cmds.iter() {
        let up = cmd.to_ascii_uppercase();
        assert!(!up.contains(" SELECT "));
        assert!(!up.contains(" STORE "));
        assert!(!up.contains(" DELETE "));
        assert!(!up.contains(" EXPUNGE"));
    }
}

#[test]
fn email_imap_cross_sub_dedup_attachments_and_ssrf_blocking() {
    let (_dir, core) = open_test_core();

    // 1. SSRF: plaintext on non-loopback host rejected; metadata IMDS rejected even with allow_private_network=true.
    let remote_plain = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "imap.example.com".to_owned(),
                port: 143,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "u@example.com".to_owned(),
                password: "pw".to_owned(),
            }),
        })
        .expect_err("plaintext remote host rejected");
    assert_eq!(remote_plain.code(), ErrorCode::SecurityViolation);

    let imds_err = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "169.254.169.254".to_owned(),
                port: 993,
                security: SubscriptionImapSecurity::Tls,
                allow_private_network: true,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "u@example.com".to_owned(),
                password: "pw".to_owned(),
            }),
        })
        .expect_err("IMDS blocked even with allow_private_network");
    assert_eq!(imds_err.code(), ErrorCode::SecurityViolation);

    // 2. Attachment policies (ignore vs save_documents) + cross-sub Message-ID dedup + safe exclusive delete.
    let mut boxes_a = std::collections::BTreeMap::new();
    boxes_a.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            uid_validity: 10,
            messages: vec![CoreMockEmail {
                uid: 1,
                internal_date: "18-Dec-2026 03:00:00 +0000",
                raw: build_email_with_attachments(
                    "shared-att-1@example.com",
                    "billing@example.com",
                    "Shared Invoice Email",
                ),
            }],
        },
    );
    let srv_a = CoreMockImapServer::start("a@example.com", "pw-a", boxes_a);

    let mut boxes_b = std::collections::BTreeMap::new();
    boxes_b.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            uid_validity: 20,
            messages: vec![
                CoreMockEmail {
                    uid: 1,
                    internal_date: "18-Dec-2026 03:00:00 +0000",
                    raw: build_email_with_attachments(
                        "shared-att-1@example.com",
                        "billing@example.com",
                        "Shared Invoice Email",
                    ),
                },
                CoreMockEmail {
                    uid: 2,
                    internal_date: "18-Dec-2026 04:00:00 +0000",
                    raw: build_email_with_attachments(
                        "excl-att-2@example.com",
                        "billing@example.com",
                        "Exclusive Report Email",
                    ),
                },
            ],
        },
    );
    let srv_b = CoreMockImapServer::start("b@example.com", "pw-b", boxes_b);

    // Sub A uses Ignore (default): shared email ingested with attachment manifest only, zero child items.
    let sub_a = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Sub A Ignore".to_owned(),
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "127.0.0.1".to_owned(),
                port: srv_a.port,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                attachment_policy: SubscriptionEmailAttachmentPolicy::Ignore,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "a@example.com".to_owned(),
                password: "pw-a".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let sync_a = core.sync_subscription_now(&sub_a.id).unwrap();
    assert_eq!(sync_a.run.ingested_count, 1);

    // Sub B uses SaveDocuments: shared email deduped (LinkedExisting); exclusive email saves PDF child item!
    let sub_b = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Sub B SaveDocs".to_owned(),
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "127.0.0.1".to_owned(),
                port: srv_b.port,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                attachment_policy: SubscriptionEmailAttachmentPolicy::SaveDocuments,
                save_inline_images: false,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "b@example.com".to_owned(),
                password: "pw-b".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    assert_eq!(sub_b.security_level, SecurityLevel::Private);
    assert_eq!(sub_b.cloud_policy, CloudPolicy::LocalOnly);

    let sync_b = core.sync_subscription_now(&sub_b.id).unwrap();
    assert_eq!(sync_b.run.deduped_count, 1);
    assert_eq!(sync_b.run.ingested_count, 1);
    // Subscription `ingested_count` includes both newly created and linked shared active items.
    assert_eq!(sync_b.subscription.ingested_count, 2);

    let excl_hit = core.search("Exclusive Report Email", 5).unwrap();
    assert_eq!(excl_hit.len(), 1);
    let excl_item = core.get_item(&excl_hit[0].id).unwrap().unwrap();
    let excl_meta = excl_item.email_meta.expect("meta");
    assert_eq!(excl_meta.attachments.len(), 3);
    let pdf_att = &excl_meta.attachments[0];
    assert_eq!(pdf_att.filename, "report.pdf");
    let saved_pdf_id = pdf_att.saved_item_id.clone().expect("saved pdf child id");
    assert_eq!(
        excl_meta.attachments[1].skipped_reason.as_deref(),
        Some("inline_skipped")
    );
    assert_eq!(
        excl_meta.attachments[2].skipped_reason.as_deref(),
        Some("unsupported_type")
    );

    let pdf_item = core
        .get_item(&saved_pdf_id)
        .unwrap()
        .expect("child PDF exists");
    assert_eq!(pdf_item.primary_type, ItemType::Document);
    assert_eq!(pdf_item.security_level, SecurityLevel::Private);
    assert_eq!(pdf_item.cloud_policy, CloudPolicy::LocalOnly);
    assert!(pdf_item.source.location.is_none());

    // Deleting Sub A retains shared email because Sub B links to it!
    let del_a = core
        .delete_subscription(DeleteSubscriptionInput {
            id: sub_a.id,
            delete_ingested_items: true,
        })
        .unwrap();
    assert_eq!(del_a.retained_shared_items, 1);
    assert_eq!(del_a.deleted_exclusive_items, 0);
    assert!(!core.search("Shared Invoice Email", 5).unwrap().is_empty());

    // Deleting Sub B with delete_ingested_items=true deletes exclusive email AND its child PDF!
    let del_b = core
        .delete_subscription(DeleteSubscriptionInput {
            id: sub_b.id,
            delete_ingested_items: true,
        })
        .unwrap();
    assert_eq!(del_b.deleted_exclusive_items, 1);
    assert!(core.get_item(&excl_hit[0].id).unwrap().is_none());
    assert!(core.get_item(&saved_pdf_id).unwrap().is_none());
}

#[test]
fn email_default_poll_interval_is_600_and_changing_server_or_account_resets_cursor() {
    let (_dir, core) = open_test_core();

    // Feed still inherits default_poll_interval_sec = 1800, whereas Email defaults to 600s.
    let feed_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Default Poll Feed".to_owned(),
            config: Some(default_feed_cfg(
                "https://example.com/feed.xml".to_owned(),
                false,
            )),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(false),
            sync_immediately: Some(false),
        })
        .unwrap();
    assert_eq!(feed_sub.poll_interval_sec, 1800);

    let mut boxes_a = std::collections::BTreeMap::new();
    boxes_a.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            uid_validity: 777,
            messages: vec![
                CoreMockEmail {
                    uid: 500,
                    internal_date: "18-Dec-2026 02:00:00 +0000",
                    raw: build_plain_email(
                        "srv-a-500@example.com",
                        "a@example.com",
                        "Server A Email 500",
                        "Body A 500",
                        "",
                    ),
                },
                CoreMockEmail {
                    uid: 501,
                    internal_date: "18-Dec-2026 03:00:00 +0000",
                    raw: build_plain_email(
                        "srv-a-501@example.com",
                        "a@example.com",
                        "Server A Email 501",
                        "Body A 501",
                        "",
                    ),
                },
            ],
        },
    );
    let srv_a = CoreMockImapServer::start("alice@example.com", "pw-1", boxes_a);

    let mut boxes_b = std::collections::BTreeMap::new();
    boxes_b.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            // Identical UIDVALIDITY = 777, but lower UIDs (10..=11 < 501).
            uid_validity: 777,
            messages: vec![
                CoreMockEmail {
                    uid: 10,
                    internal_date: "18-Dec-2026 04:00:00 +0000",
                    raw: build_plain_email(
                        "srv-b-10@example.com",
                        "news@srvb.example",
                        "Server B Lower UID 10",
                        "Body B 10",
                        "",
                    ),
                },
                CoreMockEmail {
                    uid: 11,
                    internal_date: "18-Dec-2026 05:00:00 +0000",
                    raw: build_plain_email(
                        "srv-b-11@example.com",
                        "news@srvb.example",
                        "Server B Lower UID 11",
                        "Body B 11",
                        "",
                    ),
                },
            ],
        },
    );
    let srv_b = CoreMockImapServer::start("alice@example.com", "pw-1", boxes_b);

    let email_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Cursor Reset Test".to_owned(),
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "127.0.0.1".to_owned(),
                port: srv_a.port,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "alice@example.com".to_owned(),
                password: "pw-1".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    assert_eq!(email_sub.poll_interval_sec, 600);

    // Sync Server A -> commits INBOX UIDVALIDITY=777, lastUid=501.
    let s1 = core.sync_subscription_now(&email_sub.id).unwrap();
    assert_eq!(s1.run.ingested_count, 2);
    assert!(s1.subscription.last_synced_at.is_some());

    // Rotating ONLY the password on the SAME host/port/username preserves cursor & last_synced_at.
    *srv_a.expected_pass.lock().unwrap() = "pw-2".to_owned();
    let rotated = core
        .update_subscription(UpdateSubscriptionInput {
            id: email_sub.id.clone(),
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "ALICE@example.com".to_owned(),
                password: "pw-2".to_owned(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(rotated.last_synced_at.is_some());
    srv_a.commands.lock().unwrap().clear();
    let s_after_rotate = core.sync_subscription_now(&email_sub.id).unwrap();
    assert_eq!(s_after_rotate.run.fetched_count, 0);
    assert!(
        !srv_a
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("UID SEARCH SINCE")),
        "preserving cursor after same-account password rotation must use incremental sync, not cold-start SINCE"
    );

    // Switching IMAP port/server to Server B (with IDENTICAL UIDVALIDITY=777 and lower UIDs 10..11)
    // MUST reset cursor_json and last_synced_at so Server B emails are ingested.
    let updated_srv = core
        .update_subscription(UpdateSubscriptionInput {
            id: email_sub.id.clone(),
            email_config: Some(SubscriptionEmailConfigDto {
                host: "127.0.0.1".to_owned(),
                port: srv_b.port,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                ..Default::default()
            }),
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "alice@example.com".to_owned(),
                password: "pw-1".to_owned(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(updated_srv.last_synced_at.is_none());

    let s2 = core.sync_subscription_now(&email_sub.id).unwrap();
    assert_eq!(s2.run.ingested_count, 2);
    assert!(!core.search("Server B Lower UID 10", 5).unwrap().is_empty());
    assert!(!core.search("Server B Lower UID 11", 5).unwrap().is_empty());

    // Switching ONLY login account username on the SAME host/port (Bob on srv_b, UID 5 < 11, UIDVALIDITY 777)
    // ALSO resets cursor_json & last_synced_at cleanly even when emailConfig is omitted.
    *srv_b.expected_user.lock().unwrap() = "bob@example.com".to_owned();
    *srv_b.expected_pass.lock().unwrap() = "pw-bob".to_owned();
    {
        let mut boxes = srv_b.state.lock().unwrap();
        boxes.insert(
            "INBOX".to_owned(),
            CoreMockMailbox {
                uid_validity: 777,
                messages: vec![CoreMockEmail {
                    uid: 5,
                    internal_date: "18-Dec-2026 06:00:00 +0000",
                    raw: build_plain_email(
                        "bob-5@example.com",
                        "bob@example.com",
                        "Bob Lower UID 5",
                        "Body Bob 5",
                        "",
                    ),
                }],
            },
        );
    }
    let updated_acc = core
        .update_subscription(UpdateSubscriptionInput {
            id: email_sub.id.clone(),
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "bob@example.com".to_owned(),
                password: "pw-bob".to_owned(),
            }),
            ..Default::default()
        })
        .unwrap();
    assert!(updated_acc.last_synced_at.is_none());

    let s3 = core.sync_subscription_now(&email_sub.id).unwrap();
    assert_eq!(s3.run.ingested_count, 1);
    assert!(!core.search("Bob Lower UID 5", 5).unwrap().is_empty());
}

// =========================================================================
// Phase 3: AI Periodic Subscription Digest Tests
// =========================================================================

type CapturedChatCalls = Arc<Mutex<Vec<Vec<serde_json::Map<String, serde_json::Value>>>>>;

struct RecordingDigestChatProvider {
    remote: bool,
    calls: CapturedChatCalls,
    reply_text: Mutex<String>,
}

impl RecordingDigestChatProvider {
    fn new(remote: bool, reply_text: &str) -> Self {
        Self {
            remote,
            calls: Arc::new(Mutex::new(Vec::new())),
            reply_text: Mutex::new(reply_text.to_owned()),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }
}

impl ChatProvider for RecordingDigestChatProvider {
    fn provider_id(&self) -> &str {
        if self.remote {
            "mock_remote"
        } else {
            "ollama"
        }
    }

    fn model(&self) -> &str {
        "mock-digest-model"
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn is_remote(&self) -> bool {
        self.remote
    }

    fn available(&self) -> bool {
        true
    }

    fn chat(
        &self,
        messages: &[serde_json::Map<String, serde_json::Value>],
        _tools: Option<&[serde_json::Map<String, serde_json::Value>]>,
    ) -> inflow_core::Result<ChatReply> {
        self.calls.lock().unwrap().push(messages.to_vec());
        Ok(ChatReply {
            text: Some(self.reply_text.lock().unwrap().clone()),
            tool_calls: Vec::new(),
        })
    }
}

#[test]
fn digest_crud_validation_enforces_privacy_scope_and_schedule_bounds() {
    let (_dir, core) = open_test_core();

    // private + cloud_allowed must be refused
    let err = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Invalid Private Cloud".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(9),
            schedule_minute: Some(0),
            schedule_weekday: None,
            tz_offset_minutes: Some(480),
            max_source_items: None,
            skip_when_empty: None,
            custom_prompt: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .expect_err("private + cloud_allowed must fail validation");
    assert_eq!(err.code(), ErrorCode::ValidationError);

    // secret security level must be rejected
    let sec_err = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Secret Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: None,
            custom_prompt: None,
            security_level: Some(SecurityLevel::Secret),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .expect_err("secret must fail");
    assert_eq!(sec_err.code(), ErrorCode::SecretNotSupported);

    // invalid hour, weekday, tz, max_items, and scope checks
    let bad_hour = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Bad Hour".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(24),
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: None,
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap_err();
    assert_eq!(bad_hour.code(), ErrorCode::ValidationError);

    let bad_scope = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Empty Sub Scope".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::Subscriptions,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: None,
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap_err();
    assert_eq!(bad_scope.code(), ErrorCode::ValidationError);

    // Valid private digest omits cloud_policy -> auto-locks to local_only and populates next_run_at
    let created = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Private Research Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Weekly,
            schedule_hour: Some(8),
            schedule_minute: Some(30),
            schedule_weekday: Some(5),
            tz_offset_minutes: Some(480),
            max_source_items: Some(25),
            skip_when_empty: Some(true),
            custom_prompt: Some("Highlight systems papers".to_owned()),
            security_level: Some(SecurityLevel::Private),
            cloud_policy: None,
            output_category: Some("Tech".to_owned()),
            output_tags: vec!["brief".to_owned()],
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();
    assert_eq!(created.security_level, SecurityLevel::Private);
    assert_eq!(created.cloud_policy, CloudPolicy::LocalOnly);
    assert!(created.next_run_at.is_some());

    let updated = core
        .update_subscription_digest(UpdateSubscriptionDigestInput {
            id: created.id.clone(),
            enabled: Some(false),
            ..Default::default()
        })
        .unwrap();
    assert!(!updated.enabled);
    assert!(updated.next_run_at.is_none());
}

#[test]
fn local_extractive_digest_ingests_feed_and_email_with_citations_and_embed_only_job() {
    let rss_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel>
      <title>Digest Feed</title>
      <item>
        <guid>df-1</guid>
        <title>Async Runtime Benchmark</title>
        <link>__BASE__/posts/async-bench</link>
        <description><![CDATA[<p>Work-stealing latency dropped by 18%.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 09:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/feed.xml" {
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss_xml.replace("__BASE__", &base).into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let mut boxes = std::collections::BTreeMap::new();
    boxes.insert(
        "INBOX".to_owned(),
        CoreMockMailbox {
            uid_validity: 31,
            messages: vec![CoreMockEmail {
                uid: 101,
                internal_date: "17-Dec-2026 10:00:00 +0000",
                raw: build_plain_email(
                    "digest-mail-101@example.com",
                    "newsletter@example.com",
                    "Weekly Database Dispatch",
                    "SQLite WAL concurrency patterns for desktop apps.",
                    "",
                ),
            }],
        },
    );
    let imap_srv = CoreMockImapServer::start("reader@example.com", "pw", boxes);

    let (_dir, core) = open_test_core();
    let feed_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Digest Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let email_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::EmailImap,
            name: "Digest Mailbox".to_owned(),
            config: None,
            email_config: Some(SubscriptionEmailConfigDto {
                host: "127.0.0.1".to_owned(),
                port: imap_srv.port,
                security: SubscriptionImapSecurity::PlaintextLocalOnly,
                allow_private_network: true,
                ..Default::default()
            }),
            web_page_config: None,
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "reader@example.com".to_owned(),
                password: "pw".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    assert_eq!(
        core.sync_subscription_now(&feed_sub.id)
            .unwrap()
            .run
            .ingested_count,
        1
    );
    assert_eq!(
        core.sync_subscription_now(&email_sub.id)
            .unwrap()
            .run
            .ingested_count,
        1
    );

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Morning Synthesis".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(9),
            schedule_minute: Some(0),
            schedule_weekday: None,
            tz_offset_minutes: Some(480),
            max_source_items: Some(20),
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: vec!["briefing".to_owned()],
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let run_res = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id.clone(),
            lookback_hours: Some(48),
        })
        .unwrap();
    assert_eq!(run_res.run.status, SubscriptionDigestRunStatus::Succeeded);
    assert_eq!(
        run_res.run.generation_mode,
        SubscriptionDigestGenerationMode::LocalExtractive
    );
    assert_eq!(run_res.run.source_item_count, 2);
    assert_eq!(run_res.run.cited_item_count, 2);
    assert_eq!(run_res.enqueued_jobs, 1);

    let digest_item_id = run_res.digest_item_id.expect("digest item created");
    let item = core
        .get_item(&digest_item_id)
        .unwrap()
        .expect("item exists");
    assert_eq!(item.primary_type, ItemType::Note);
    assert_eq!(item.format, Some(ItemFormat::Markdown));
    assert_eq!(item.security_level, SecurityLevel::Normal);
    assert_eq!(item.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(
        item.source.label_kind.as_deref(),
        Some("subscription_digest")
    );
    assert_eq!(item.source.label, "Morning Synthesis");
    assert_eq!(
        item.source.location, None,
        "internal digest uri stays hidden"
    );

    let meta = item.digest_meta.expect("digest_meta populated");
    assert_eq!(meta.citations.len(), 2);
    assert!(meta.citations.iter().all(|c| c.cited));
    for c in &meta.citations {
        assert!(
            core.get_item(&c.item_id).unwrap().is_some(),
            "citation item_id {} must exist",
            c.item_id
        );
    }

    // Must enqueue ONLY EmbedDocument (never ProcessPipeline)
    let jobs_payload = core.list_jobs(None, Some(&digest_item_id), 20, 0).unwrap();
    let job_rows = jobs_payload["jobs"].as_array().expect("jobs array");
    assert_eq!(job_rows.len(), 1);
    assert_eq!(job_rows[0]["type"], "embed_document");

    // Generated digest is FTS5 searchable
    let search_hits = core.search("Async Runtime Benchmark", 10).unwrap();
    assert!(
        search_hits.iter().any(|h| h.id == digest_item_id),
        "generated digest must be indexed into FTS5"
    );
}

#[test]
fn remote_llm_digest_honors_language_filters_private_items_and_sanitizes_citations() {
    let public_rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Cloud Feed</title>
      <item>
        <guid>c-1</guid>
        <title>Cloud Article One</title>
        <link>__BASE__/posts/one</link>
        <description><![CDATA[<p>Distributed storage insights.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
      <item>
        <guid>c-2</guid>
        <title>Cloud Article Two</title>
        <link>__BASE__/posts/two</link>
        <description><![CDATA[<p>Query planner internals.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 09:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;
    let private_rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Private Feed</title>
      <item>
        <guid>p-1</guid>
        <title>Internal Secrets Note</title>
        <link>__BASE__/posts/secret</link>
        <description><![CDATA[<p>TOP_SECRET_LOCAL_ONLY_PAYLOAD</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 10:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/cloud.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                public_rss.replace("__BASE__", &base).into_bytes(),
            ),
            "/private.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                private_rss.replace("__BASE__", &base).into_bytes(),
            ),
            _ => (404, Vec::new(), Vec::new()),
        }
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let mock_chat = Arc::new(RecordingDigestChatProvider::new(
        true,
        "## Daily Highlights\n\nGreat engineering progress landed in [1], while bogus [99] was hallucinated.\n",
    ));
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .unwrap()
        .with_digest_chat_provider(Arc::clone(&mock_chat) as Arc<dyn ChatProvider>, true);

    core.desktop_apply_language_settings(Some(AiOutputLanguage::En), || Ok(()))
        .unwrap();

    let cloud_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Cloud Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/cloud.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let private_sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Private Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/private.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    core.sync_subscription_now(&cloud_sub.id).unwrap();
    core.sync_subscription_now(&private_sub.id).unwrap();

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Remote LLM Briefing".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(9),
            schedule_minute: Some(0),
            schedule_weekday: None,
            tz_offset_minutes: Some(0),
            max_source_items: Some(20),
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let res = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id.clone(),
            lookback_hours: Some(48),
        })
        .unwrap();

    assert_eq!(mock_chat.call_count(), 1);
    let recorded = mock_chat.calls.lock().unwrap();
    let sys_prompt = recorded[0][0]["content"].as_str().unwrap();
    let usr_prompt = recorded[0][1]["content"].as_str().unwrap();
    assert!(sys_prompt.contains("Always answer") || sys_prompt.contains("English"));
    assert!(usr_prompt.contains("\"untrusted_data\""));
    assert!(
        !usr_prompt.contains("TOP_SECRET_LOCAL_ONLY_PAYLOAD")
            && !sys_prompt.contains("TOP_SECRET_LOCAL_ONLY_PAYLOAD"),
        "local_only/private item content must NEVER reach remote LLM"
    );

    assert_eq!(
        res.run.generation_mode,
        SubscriptionDigestGenerationMode::Llm
    );
    assert_eq!(res.run.source_item_count, 2);
    assert_eq!(res.run.cited_item_count, 1);
    assert_eq!(res.run.excluded_private_count, 1);

    let item = core
        .get_item(res.digest_item_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert!(!item.content.contains("[99]"));
    let meta = item.digest_meta.unwrap();
    assert_eq!(meta.excluded_private_count, 1);
    assert_eq!(meta.citations.len(), 2);
    assert!(meta.citations[0].cited);
    assert!(!meta.citations[1].cited);
}

#[test]
fn local_only_digest_never_calls_remote_llm_and_falls_back_to_extractive() {
    let rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Normal Feed</title>
      <item>
        <guid>n-1</guid>
        <title>Systems Engineering Essay</title>
        <link>__BASE__/posts/sys</link>
        <description><![CDATA[<p>Deterministic tests eliminate flakiness.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/feed.xml" {
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss.replace("__BASE__", &base).into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let remote_llm = Arc::new(RecordingDigestChatProvider::new(
        true,
        "SHOULD NEVER BE CALLED",
    ));
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .unwrap()
        .with_digest_chat_provider(Arc::clone(&remote_llm) as Arc<dyn ChatProvider>, true);

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Normal Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    core.sync_subscription_now(&sub.id).unwrap();

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Local Only Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let res = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id,
            lookback_hours: Some(48),
        })
        .unwrap();
    assert_eq!(remote_llm.call_count(), 0);
    assert_eq!(
        res.run.generation_mode,
        SubscriptionDigestGenerationMode::LocalExtractive
    );
    let item = core
        .get_item(res.digest_item_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(item.cloud_policy, CloudPolicy::LocalOnly);
    assert_eq!(item.digest_meta.unwrap().citations.len(), 1);
}

#[test]
fn local_ollama_llm_can_summarize_private_items_and_inherits_private_local_only() {
    let rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Private Local Feed</title>
      <item>
        <guid>priv-1</guid>
        <title>Confidential Architecture Draft</title>
        <link>__BASE__/posts/arch</link>
        <description><![CDATA[<p>LOCAL_CONFIDENTIAL_CONTENT</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/feed.xml" {
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss.replace("__BASE__", &base).into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let local_ollama = Arc::new(RecordingDigestChatProvider::new(
        false,
        "## Overview\n\nSummarized confidential architecture locally [1].",
    ));
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .unwrap()
        .with_digest_chat_provider(Arc::clone(&local_ollama) as Arc<dyn ChatProvider>, false);

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Private Local Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    core.sync_subscription_now(&sub.id).unwrap();

    // Digest itself starts Normal + CloudAllowed; after summarizing Private + LocalOnly source items locally,
    // the output item automatically tightens to Private + LocalOnly!
    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Mixed Local LLM Brief".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::All,
            scope_subscription_ids: Vec::new(),
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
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
        .unwrap();

    let res = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id,
            lookback_hours: Some(48),
        })
        .unwrap();
    assert_eq!(local_ollama.call_count(), 1);
    assert_eq!(
        res.run.generation_mode,
        SubscriptionDigestGenerationMode::Llm
    );
    assert_eq!(res.run.excluded_private_count, 0);
    let item = core
        .get_item(res.digest_item_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(item.security_level, SecurityLevel::Private);
    assert_eq!(item.cloud_policy, CloudPolicy::LocalOnly);
}

#[test]
fn digest_scope_dedup_skip_empty_and_explicit_lookback_override() {
    let shared_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Shared</title>
      <item>
        <guid>same-url-1</guid>
        <title>Shared Release Announcement</title>
        <link>__BASE__/shared-article</link>
        <description><![CDATA[<p>Shared across both feeds.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;
    let finance_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Finance</title>
      <item>
        <guid>fin-1</guid>
        <title>Quarterly Earnings Report</title>
        <link>__BASE__/earnings</link>
        <description><![CDATA[<p>Revenue guidance updated.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 09:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/feed_a.xml" | "/feed_b.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                shared_xml.replace("__BASE__", &base).into_bytes(),
            ),
            "/finance.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                finance_xml.replace("__BASE__", &base).into_bytes(),
            ),
            _ => (404, Vec::new(), Vec::new()),
        }
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let (_dir, core) = open_test_core();
    let sub_a = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Tech Feed A".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed_a.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Tech".to_owned()),
            default_tags: vec!["rust".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let sub_b = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Tech Feed B".to_owned(),
            config: Some(default_feed_cfg(server.url("/feed_b.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Tech".to_owned()),
            default_tags: vec!["systems".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let sub_fin = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Finance Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/finance.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Finance".to_owned()),
            default_tags: vec!["markets".to_owned()],
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    core.sync_subscription_now(&sub_a.id).unwrap();
    core.sync_subscription_now(&sub_b.id).unwrap();
    core.sync_subscription_now(&sub_fin.id).unwrap();

    // Category scope ("tech") includes sub_a + sub_b, dedups shared item to 1, excludes finance
    let tech_digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Tech Category Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::Category,
            scope_subscription_ids: Vec::new(),
            scope_value: Some("tech".to_owned()),
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let r1 = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: tech_digest.id.clone(),
            lookback_hours: None,
        })
        .unwrap();
    assert_eq!(r1.run.status, SubscriptionDigestRunStatus::Succeeded);
    assert_eq!(r1.run.source_item_count, 1);
    let first_item_id = r1.digest_item_id.clone().unwrap();

    // Immediate incremental run has 0 new items since last_window_end_at -> SkippedEmpty, preserves last_digest_item_id
    let r2 = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: tech_digest.id.clone(),
            lookback_hours: None,
        })
        .unwrap();
    assert_eq!(r2.run.status, SubscriptionDigestRunStatus::SkippedEmpty);
    assert!(r2.digest_item_id.is_none());
    assert_eq!(
        r2.digest.last_digest_item_id.as_deref(),
        Some(first_item_id.as_str())
    );

    // Explicit lookback_hours re-includes window and creates a second digest item
    let r3 = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: tech_digest.id.clone(),
            lookback_hours: Some(24),
        })
        .unwrap();
    assert_eq!(r3.run.status, SubscriptionDigestRunStatus::Succeeded);
    assert_eq!(r3.run.source_item_count, 1);
    assert_ne!(r3.digest_item_id, Some(first_item_id));

    let runs = core
        .list_subscription_digest_runs(ListSubscriptionDigestRunsInput {
            digest_id: tech_digest.id,
            limit: Some(10),
            offset: None,
        })
        .unwrap();
    assert_eq!(runs.len(), 3);
}

#[test]
fn delete_subscription_digest_only_deletes_generated_items_never_sources() {
    let rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Source Keep</title>
      <item>
        <guid>keep-1</guid>
        <title>Important Original Article</title>
        <link>__BASE__/posts/orig</link>
        <description><![CDATA[<p>Must never be deleted when digest is deleted.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/keep.xml" {
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss.replace("__BASE__", &base).into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let (_dir, core) = open_test_core();
    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Source Keep".to_owned(),
            config: Some(default_feed_cfg(server.url("/keep.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    core.sync_subscription_now(&sub.id).unwrap();
    let orig_id = core.search("Important Original Article", 5).unwrap()[0]
        .id
        .clone();

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Disposable Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::Subscriptions,
            scope_subscription_ids: vec![sub.id.clone()],
            scope_value: None,
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: None,
            schedule_minute: None,
            schedule_weekday: None,
            tz_offset_minutes: None,
            max_source_items: None,
            skip_when_empty: Some(false),
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let d1 = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id.clone(),
            lookback_hours: Some(24),
        })
        .unwrap()
        .digest_item_id
        .unwrap();
    let d2 = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id.clone(),
            lookback_hours: Some(24),
        })
        .unwrap()
        .digest_item_id
        .unwrap();

    let del = core
        .delete_subscription_digest(DeleteSubscriptionDigestInput {
            id: digest.id.clone(),
            delete_generated_items: true,
        })
        .unwrap();
    assert_eq!(del.deleted_digest_items, 2);
    assert!(core.get_item(&d1).unwrap().is_none());
    assert!(core.get_item(&d2).unwrap().is_none());
    assert!(
        core.get_item(&orig_id).unwrap().is_some(),
        "original subscribed item must remain intact"
    );
}

#[test]
fn background_scheduler_fires_due_digest_and_emits_library_mutated_hook() {
    let rss = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Scheduled Digest Feed</title>
      <item>
        <guid>sd-1</guid>
        <title>Background Scheduler Story</title>
        <link>__BASE__/posts/bg</link>
        <description><![CDATA[<p>Triggered automatically when due.</p>]]></description>
        <pubDate>Thu, 17 Dec 2026 08:00:00 +0000</pubDate>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/sched.xml" {
            return (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss.replace("__BASE__", &base).into_bytes(),
            );
        }
        (404, Vec::new(), Vec::new())
    });
    *addr_slot.lock().unwrap() = Some(format!("http://{}", server.addr));

    let hook_hits = Arc::new(AtomicUsize::new(0));
    let hook_hits_ref = Arc::clone(&hook_hits);

    let dir = TempDataDir::new();
    let monitor = Arc::new(MockPowerMonitor::new(PowerState {
        on_ac: true,
        battery_percent: Some(100),
        energy_saver: false,
    }));
    let core = IwCore::open(Some(dir.path()))
        .unwrap()
        .with_power_monitor(monitor);
    core.set_library_mutated_hook(Arc::new(move || {
        hook_hits_ref.fetch_add(1, Ordering::SeqCst);
    }));

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Scheduled Digest Feed".to_owned(),
            config: Some(default_feed_cfg(server.url("/sched.xml"), true)),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: Some(1800),
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    core.sync_subscription_now(&sub.id).unwrap();
    assert_eq!(hook_hits.load(Ordering::SeqCst), 1);

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Auto Scheduled Digest".to_owned(),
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
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    // Mark digest next_run_at as due in the past and keep subscription far in the future so
    // only the digest schedule fires in background worker.
    let now = chrono::Utc::now();
    let raw_db = inflow_storage::db::Db::open(dir.path().join("infoworld.db")).unwrap();
    raw_db
        .write(|tx| {
            inflow_storage::subscriptions::update_subscription_sync_state(
                tx,
                &inflow_storage::subscriptions::SubscriptionSyncStatePatch {
                    id: sub.id.clone(),
                    status: SubscriptionStatus::Active,
                    config_json: None,
                    cursor_json: "{}".to_owned(),
                    last_synced_at: Some(now),
                    next_sync_at: Some(now + chrono::Duration::hours(2)),
                    consecutive_failures: 0,
                    backoff_until: None,
                    last_error_code: None,
                    last_error_message: None,
                    updated_at: now,
                },
            )?;
            inflow_storage::subscriptions::update_subscription_digest_state(
                tx,
                &inflow_storage::subscriptions::SubscriptionDigestStatePatch {
                    id: digest.id.clone(),
                    last_run_at: None,
                    last_window_end_at: None,
                    next_run_at: Some(now - chrono::Duration::seconds(10)),
                    last_digest_item_id: None,
                    last_error_code: None,
                    last_error_message: None,
                    updated_at: now,
                },
            )?;
            Ok(())
        })
        .unwrap();
    drop(raw_db);

    core.start_worker().expect("start worker");
    let mut fired = false;
    for _ in 0..40 {
        if hook_hits.load(Ordering::SeqCst) >= 2 {
            fired = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    core.stop_worker().expect("stop worker");
    assert!(
        fired,
        "background SubscriptionService must fire due digest schedule and invoke library_mutated_hook"
    );

    let after = core
        .list_subscription_digests()
        .unwrap()
        .into_iter()
        .find(|d| d.id == digest.id)
        .unwrap();
    assert!(after.last_digest_item_id.is_some());
    assert!(after.next_run_at.is_some());
}

struct FailingRemoteDigestChatProvider {
    model_name: String,
    error_message: String,
}

impl ChatProvider for FailingRemoteDigestChatProvider {
    fn provider_id(&self) -> &str {
        "mock_remote"
    }

    fn model(&self) -> &str {
        &self.model_name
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

    fn chat(
        &self,
        _messages: &[serde_json::Map<String, serde_json::Value>],
        _tools: Option<&[serde_json::Map<String, serde_json::Value>]>,
    ) -> inflow_core::Result<ChatReply> {
        Err(inflow_core::IwError::internal(&self.error_message))
    }
}

struct LockHijackingChatProvider {
    db_path: std::path::PathBuf,
    digest_id: String,
}

impl ChatProvider for LockHijackingChatProvider {
    fn provider_id(&self) -> &str {
        "ollama"
    }

    fn model(&self) -> &str {
        "mock-local-model"
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn is_remote(&self) -> bool {
        false
    }

    fn available(&self) -> bool {
        true
    }

    fn chat(
        &self,
        _messages: &[serde_json::Map<String, serde_json::Value>],
        _tools: Option<&[serde_json::Map<String, serde_json::Value>]>,
    ) -> inflow_core::Result<ChatReply> {
        let lock_name = format!("subscription.digest.{}", self.digest_id);
        let hijack_db = inflow_storage::db::Db::open(&self.db_path).expect("open hijack db");
        hijack_db
            .write(|tx| {
                tx.execute_batch(&format!(
                    "UPDATE locks
                     SET owner_id = '11111111-1111-4111-8111-111111111111',
                         fencing_token = fencing_token + 1
                     WHERE name = '{lock_name}'"
                ))
                .map_err(|e| inflow_core::IwError::storage(format!("hijack lock: {e}")))?;
                Ok(())
            })
            .expect("hijack lock row");
        Ok(ChatReply {
            text: Some("## Overview\n\nStale output that must be fenced [1].".to_owned()),
            tool_calls: Vec::new(),
        })
    }
}

#[test]
fn digest_create_run_immediately_preserves_schedule_and_records_llm_failure_metadata() {
    let normal_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Normal News</title>
      <item>
        <guid>n-1</guid>
        <title>Public Cloud Article</title>
        <link>__BASE__/posts/n1</link>
        <description>Cloud allowed summary.</description>
      </item>
    </channel></rss>"#;
    let private_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Private Notes</title>
      <item>
        <guid>p-1</guid>
        <title>Private Local Article</title>
        <link>__BASE__/posts/p1</link>
        <description>Private sensitive content.</description>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/normal.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                normal_xml.replace("__BASE__", &base).into_bytes(),
            ),
            "/private.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                private_xml.replace("__BASE__", &base).into_bytes(),
            ),
            _ => (404, Vec::new(), b"not found".to_vec()),
        }
    });
    let base = format!("http://{}", server.addr);
    *addr_slot.lock().unwrap() = Some(base.clone());

    let (_dir, core) = open_test_core();

    for (name, path, sec, cloud) in [
        (
            "Normal Source",
            "/normal.xml",
            SecurityLevel::Normal,
            CloudPolicy::CloudAllowed,
        ),
        (
            "Private Source",
            "/private.xml",
            SecurityLevel::Private,
            CloudPolicy::LocalOnly,
        ),
    ] {
        let sub = core
            .create_subscription(CreateSubscriptionInput {
                kind: SubscriptionKind::RssAtom,
                name: name.to_owned(),
                config: Some(SubscriptionFeedConfigDto {
                    url: format!("{base}{path}"),
                    content_mode: SubscriptionFeedContentMode::FeedContent,
                    allow_private_network: true,
                    filters: SubscriptionFilterRulesDto::default(),
                    initial_max_items: 20,
                    follow_item_updates: false,
                }),
                email_config: None,
                web_page_config: None,
                local_maildir_config: None,
                credential: None,
                poll_interval_sec: None,
                security_level: Some(sec),
                cloud_policy: Some(cloud),
                default_category: None,
                default_tags: Vec::new(),
                auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
                max_items_per_sync: None,
                enabled: Some(true),
                sync_immediately: Some(false),
            })
            .unwrap();
        core.sync_subscription_now(&sub.id).unwrap();
    }

    let provider: Arc<dyn ChatProvider> = Arc::new(FailingRemoteDigestChatProvider {
        model_name: "failing-model".to_owned(),
        error_message: "upstream chat HTTP 503".to_owned(),
    });
    let core = core.with_digest_chat_provider(provider, true);

    // Creating with run_immediately = true when the run fails must STILL return Ok with the saved schedule.
    let created = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Immediate Fail Digest".to_owned(),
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
            run_immediately: Some(true),
        })
        .expect("created schedule must be returned even if initial run fails");

    assert_eq!(created.last_error_code.as_deref(), Some("internal_error"));
    assert!(created
        .last_error_message
        .as_deref()
        .is_some_and(|m| m.contains("503")));

    let digests = core.list_subscription_digests().unwrap();
    assert_eq!(digests.len(), 1);
    assert_eq!(digests[0].id, created.id);

    let runs = core
        .list_subscription_digest_runs(ListSubscriptionDigestRunsInput {
            digest_id: created.id.clone(),
            limit: Some(10),
            offset: None,
        })
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, SubscriptionDigestRunStatus::Failed);
    assert_eq!(
        runs[0].generation_mode,
        SubscriptionDigestGenerationMode::Llm
    );
    assert_eq!(runs[0].model_id.as_deref(), Some("test-model"));
    assert_eq!(runs[0].source_item_count, 1);
    assert_eq!(runs[0].cited_item_count, 0);
    assert_eq!(runs[0].excluded_private_count, 1);
    assert!(runs[0].digest_item_id.is_none());
}

#[test]
fn digest_lock_ownership_lost_before_commit_aborts_without_duplicate_item() {
    let rss_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Lock Fence Feed</title>
      <item>
        <guid>lf-1</guid>
        <title>Fenced Source Article</title>
        <link>__BASE__/posts/lf1</link>
        <description>Body for lock fencing check.</description>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        if req.path == "/feed.xml" {
            (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                rss_xml.replace("__BASE__", &base).into_bytes(),
            )
        } else {
            (404, Vec::new(), b"not found".to_vec())
        }
    });
    let base = format!("http://{}", server.addr);
    *addr_slot.lock().unwrap() = Some(base.clone());

    let (dir, core) = open_test_core();
    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Fenced Sub".to_owned(),
            config: Some(SubscriptionFeedConfigDto {
                url: format!("{base}/feed.xml"),
                content_mode: SubscriptionFeedContentMode::FeedContent,
                allow_private_network: true,
                filters: SubscriptionFilterRulesDto::default(),
                initial_max_items: 20,
                follow_item_updates: false,
            }),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    core.sync_subscription_now(&sub.id).unwrap();

    let digest = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Fenced Digest".to_owned(),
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
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();

    let hijacker: Arc<dyn ChatProvider> = Arc::new(LockHijackingChatProvider {
        db_path: dir.path().join("infoworld.db"),
        digest_id: digest.id.clone(),
    });
    let core = core.with_digest_chat_provider(hijacker, false);

    let err = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: digest.id.clone(),
            lookback_hours: None,
        })
        .expect_err("stale runner must abort when lock was taken over");
    assert_eq!(err.code(), ErrorCode::SubscriptionSyncError);
    assert_eq!(
        err.details().get("reason").and_then(|v| v.as_str()),
        Some("digest_lock_lost")
    );

    // No digest note item should have been written.
    let all_items = core.list_filtered(50, 0, None, None, false).unwrap();
    assert_eq!(all_items.len(), 1);

    // Run row transitioned cleanly out of Running, and stale runner did not overwrite digest state.
    let runs = core
        .list_subscription_digest_runs(ListSubscriptionDigestRunsInput {
            digest_id: digest.id.clone(),
            limit: Some(10),
            offset: None,
        })
        .unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, SubscriptionDigestRunStatus::Failed);
    let stored = core
        .list_subscription_digests()
        .unwrap()
        .into_iter()
        .find(|d| d.id == digest.id)
        .unwrap();
    assert!(stored.last_digest_item_id.is_none());
    assert!(stored.last_error_code.is_none());
}

#[test]
fn digest_unicode_category_and_tag_scope_matches_case_insensitively() {
    let summer_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Summer Feed</title>
      <item>
        <guid>sum-1</guid>
        <title>Été Article Headline</title>
        <link>__BASE__/posts/sum1</link>
        <description>Matched via Unicode category and tag folding.</description>
      </item>
    </channel></rss>"#;
    let winter_xml = r#"<?xml version="1.0" encoding="utf-8"?>
    <rss version="2.0"><channel><title>Winter Feed</title>
      <item>
        <guid>win-1</guid>
        <title>Winter Unrelated Headline</title>
        <link>__BASE__/posts/win1</link>
        <description>Must not be included.</description>
      </item>
    </channel></rss>"#;

    let addr_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let addr_ref = Arc::clone(&addr_slot);
    let server = SubTestServer::start(move |req| {
        let base = addr_ref.lock().unwrap().clone().unwrap_or_default();
        match req.path.as_str() {
            "/summer.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                summer_xml.replace("__BASE__", &base).into_bytes(),
            ),
            "/winter.xml" => (
                200,
                vec![("Content-Type", "application/rss+xml".to_owned())],
                winter_xml.replace("__BASE__", &base).into_bytes(),
            ),
            _ => (404, Vec::new(), b"not found".to_vec()),
        }
    });
    let base = format!("http://{}", server.addr);
    *addr_slot.lock().unwrap() = Some(base.clone());

    let (_dir, core) = open_test_core();

    let sub_summer = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Summer Sub".to_owned(),
            config: Some(SubscriptionFeedConfigDto {
                url: format!("{base}/summer.xml"),
                content_mode: SubscriptionFeedContentMode::FeedContent,
                allow_private_network: true,
                filters: SubscriptionFilterRulesDto::default(),
                initial_max_items: 20,
                follow_item_updates: false,
            }),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Été".to_owned()),
            default_tags: vec!["Café".to_owned()],
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();
    let sub_winter = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::RssAtom,
            name: "Winter Sub".to_owned(),
            config: Some(SubscriptionFeedConfigDto {
                url: format!("{base}/winter.xml"),
                content_mode: SubscriptionFeedContentMode::FeedContent,
                allow_private_network: true,
                filters: SubscriptionFilterRulesDto::default(),
                initial_max_items: 20,
                follow_item_updates: false,
            }),
            email_config: None,
            web_page_config: None,
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Winter".to_owned()),
            default_tags: vec!["Tea".to_owned()],
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .unwrap();

    core.sync_subscription_now(&sub_summer.id).unwrap();
    core.sync_subscription_now(&sub_winter.id).unwrap();

    let by_cat = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Unicode Category Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::Category,
            scope_subscription_ids: Vec::new(),
            scope_value: Some("été".to_owned()),
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(9),
            schedule_minute: Some(0),
            schedule_weekday: None,
            tz_offset_minutes: Some(480),
            max_source_items: None,
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();
    let cat_run = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: by_cat.id.clone(),
            lookback_hours: None,
        })
        .unwrap();
    assert_eq!(cat_run.run.status, SubscriptionDigestRunStatus::Succeeded);
    assert_eq!(cat_run.run.source_item_count, 1);
    let cat_item = core
        .get_item(cat_run.digest_item_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        cat_item.digest_meta.unwrap().citations[0].title,
        "Été Article Headline"
    );

    let by_tag = core
        .create_subscription_digest(CreateSubscriptionDigestInput {
            name: "Unicode Tag Digest".to_owned(),
            scope_kind: SubscriptionDigestScopeKind::Tag,
            scope_subscription_ids: Vec::new(),
            scope_value: Some("café".to_owned()),
            cadence: SubscriptionDigestCadence::Daily,
            schedule_hour: Some(9),
            schedule_minute: Some(0),
            schedule_weekday: None,
            tz_offset_minutes: Some(480),
            max_source_items: None,
            skip_when_empty: Some(true),
            custom_prompt: None,
            security_level: None,
            cloud_policy: None,
            output_category: None,
            output_tags: Vec::new(),
            enabled: Some(true),
            run_immediately: Some(false),
        })
        .unwrap();
    let tag_run = core
        .run_subscription_digest_now(RunSubscriptionDigestInput {
            digest_id: by_tag.id.clone(),
            lookback_hours: None,
        })
        .unwrap();
    assert_eq!(tag_run.run.status, SubscriptionDigestRunStatus::Succeeded);
    assert_eq!(tag_run.run.source_item_count, 1);
    let tag_item = core
        .get_item(tag_run.digest_item_id.as_deref().unwrap())
        .unwrap()
        .unwrap();
    assert_eq!(
        tag_item.digest_meta.unwrap().citations[0].title,
        "Été Article Headline"
    );
}

// =========================================================================
// Phase 4: WebPage Change Monitor & Local Maildir/.eml Tests
// =========================================================================

#[test]
fn webpage_monitor_initial_unchanged_change_diff_and_in_place_revision() {
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_ref = Arc::clone(&phase);

    let server = SubTestServer::start(move |req| {
        if req.path == "/releases" {
            let p = phase_ref.load(Ordering::SeqCst);
            if p == 2 && req.headers.get("if-none-match").map(String::as_str) == Some("\"rel-v1\"")
            {
                return (304, Vec::new(), Vec::new());
            }
            if p == 1 || p == 2 {
                return (
                    200,
                    vec![
                        ("Content-Type", "text/html; charset=utf-8".to_owned()),
                        ("ETag", "\"rel-v1\"".to_owned()),
                    ],
                    br#"<html><head><title>Engine Changelog</title></head><body>
                        <nav><a href="/login">Sign in</a></nav>
                        <main id="notes">
                          <div class="promo">Ignore sidebar promo</div>
                          <h2>v1.0.0 Release</h2>
                          <p>Initial launch of the local workspace knowledge engine.</p>
                        </main>
                    </body></html>"#
                        .to_vec(),
                );
            }
            return (
                200,
                vec![
                    ("Content-Type", "text/html; charset=utf-8".to_owned()),
                    ("ETag", "\"rel-v2\"".to_owned()),
                ],
                br#"<html><head><title>Engine Changelog</title></head><body>
                    <main id="notes">
                      <div class="promo">Ignore sidebar promo</div>
                      <h2>v1.1.0 Release</h2>
                      <p>Initial launch of the local workspace knowledge engine.</p>
                      <p>Added CSS-scoped webpage change monitoring with unified Markdown diffs.</p>
                    </main>
                </body></html>"#
                    .to_vec(),
            );
        }
        (404, Vec::new(), b"not found".to_vec())
    });

    let (_dir, core) = open_test_core();

    let web_cfg = SubscriptionWebPageConfigDto {
        url: server.url("/releases"),
        css_selector: Some("#notes".to_owned()),
        exclude_selectors: vec![".promo".to_owned()],
        allow_private_network: true,
        change_mode: SubscriptionWebPageChangeMode::UpdateInPlace,
        include_diff: true,
        min_change_chars: 10,
        filters: SubscriptionFilterRulesDto::default(),
    };

    let probe = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            config: None,
            email_config: None,
            web_page_config: Some(web_cfg.clone()),
            local_maildir_config: None,
            credential: None,
        })
        .expect("probe webpage");
    assert!(probe.ok);
    assert_eq!(probe.resolved_kind, SubscriptionKind::WebPage);
    assert_eq!(probe.resolved_title.as_deref(), Some("Engine Changelog"));

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            name: "Changelog Watch".to_owned(),
            config: None,
            email_config: None,
            web_page_config: Some(web_cfg),
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: Some("Tech".to_owned()),
            default_tags: vec!["changelog".to_owned()],
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create webpage subscription");
    assert_eq!(sub.poll_interval_sec, 3600);
    assert!(sub.web_page_config.is_some());

    // 1. Initial baseline sync -> Item created at revision 1
    let s1 = core.sync_subscription_now(&sub.id).expect("initial sync");
    assert_eq!(s1.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s1.run.ingested_count, 1);

    let hits = core
        .search("local workspace knowledge engine", 10)
        .expect("search v1");
    assert_eq!(hits.len(), 1);
    let item_id = hits[0].id.clone();
    let d1 = core.get_item(&item_id).expect("get").expect("item");
    assert_eq!(d1.primary_type, ItemType::Webpage);
    assert_eq!(d1.revision, 1);
    assert_eq!(d1.source.label, "Changelog Watch");
    assert_eq!(
        d1.source.label_kind.as_deref(),
        Some("subscription_webpage")
    );
    assert!(d1.content.contains("v1.0.0 Release"));
    assert!(!d1.content.contains("Ignore sidebar promo"));

    // 2. Conditional 304 NotModified -> 0 new items, revision unchanged at 1
    phase.store(2, Ordering::SeqCst);
    let s2 = core.sync_subscription_now(&sub.id).expect("304 sync");
    assert_eq!(s2.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s2.run.ingested_count, 0);
    let d2 = core.get_item(&item_id).expect("get").expect("item");
    assert_eq!(d2.revision, 1);

    // 3. Meaningful upstream update -> same Item advances cleanly to revision 2 with Markdown diff
    phase.store(3, Ordering::SeqCst);
    let s3 = core.sync_subscription_now(&sub.id).expect("update sync");
    assert_eq!(s3.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s3.run.ingested_count, 1);
    let d3 = core.get_item(&item_id).expect("get").expect("item");
    assert_eq!(d3.revision, 2);
    assert!(d3.content.contains("### Change Summary"));
    assert!(d3
        .content
        .contains("Added CSS-scoped webpage change monitoring"));
    assert!(d3.content.contains("```diff"));
}

#[test]
fn webpage_monitor_snapshot_per_change_and_selector_reset_on_update() {
    let phase = Arc::new(AtomicUsize::new(1));
    let phase_ref = Arc::clone(&phase);

    let server = SubTestServer::start(move |req| {
        if req.path == "/board" {
            let p = phase_ref.load(Ordering::SeqCst);
            let body = if p == 1 {
                r#"<html><head><title>Notice Board</title></head><body>
                    <div id="a">Alpha Notice One: Scheduled upgrade on Friday morning.</div>
                    <div id="b">Beta Section Initial Content Ready For Testing Now.</div>
                </body></html>"#
            } else {
                r#"<html><head><title>Notice Board</title></head><body>
                    <div id="a">Alpha Notice Two: Upgrade completed successfully with zero downtime!</div>
                    <div id="b">Beta Section Initial Content Ready For Testing Now.</div>
                </body></html>"#
            };
            return (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                body.as_bytes().to_vec(),
            );
        }
        (404, Vec::new(), b"not found".to_vec())
    });

    let (_dir, core) = open_test_core();

    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            name: "Board Snapshots".to_owned(),
            config: None,
            email_config: None,
            web_page_config: Some(SubscriptionWebPageConfigDto {
                url: server.url("/board"),
                css_selector: Some("#a".to_owned()),
                exclude_selectors: Vec::new(),
                allow_private_network: true,
                change_mode: SubscriptionWebPageChangeMode::SnapshotPerChange,
                include_diff: true,
                min_change_chars: 10,
                filters: SubscriptionFilterRulesDto::default(),
            }),
            local_maildir_config: None,
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create snapshot sub");

    let s1 = core.sync_subscription_now(&sub.id).expect("sync 1");
    assert_eq!(s1.run.ingested_count, 1);

    phase.store(2, Ordering::SeqCst);
    let s2 = core.sync_subscription_now(&sub.id).expect("sync 2");
    assert_eq!(s2.run.ingested_count, 1);
    assert_eq!(s2.subscription.ingested_count, 2);

    // Updating `cssSelector` from `#a` to `#b` MUST reset cursor & last_synced_at so
    // the new region establishes a clean fresh baseline.
    let updated = core
        .update_subscription(UpdateSubscriptionInput {
            id: sub.id.clone(),
            web_page_config: Some(SubscriptionWebPageConfigDto {
                url: server.url("/board"),
                css_selector: Some("#b".to_owned()),
                exclude_selectors: Vec::new(),
                allow_private_network: true,
                change_mode: SubscriptionWebPageChangeMode::SnapshotPerChange,
                include_diff: true,
                min_change_chars: 10,
                filters: SubscriptionFilterRulesDto::default(),
            }),
            ..Default::default()
        })
        .expect("update selector");
    assert!(updated.last_synced_at.is_none());

    let s3 = core.sync_subscription_now(&sub.id).expect("sync 3");
    assert_eq!(s3.run.ingested_count, 1);
    assert!(!core
        .search("Beta Section Initial Content", 5)
        .expect("search")
        .is_empty());
}

#[test]
fn webpage_monitor_private_policy_auth_and_cross_origin_redirect_safety() {
    let auth_srv = SubTestServer::start(|req| {
        if req.path == "/protected" {
            let auth = req.headers.get("authorization").map(String::as_str);
            if auth == Some("Bearer secret-web-tok") {
                return (
                    200,
                    vec![("Content-Type", "text/html".to_owned())],
                    b"<html><body><main><p>Protected team status dashboard is green.</p></main></body></html>".to_vec(),
                );
            }
            return (401, Vec::new(), b"unauthorized".to_vec());
        }
        (404, Vec::new(), b"not found".to_vec())
    });

    let target_url = auth_srv.url("/protected");
    let redir_srv = SubTestServer::start(move |req| {
        if req.path == "/moved" {
            return (
                308,
                vec![("Location", target_url.clone())],
                b"moved permanently".to_vec(),
            );
        }
        (404, Vec::new(), b"not found".to_vec())
    });

    let (_dir, core) = open_test_core();

    // PublicOnly blocks loopback webpage monitor URL
    let pub_err = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            config: None,
            email_config: None,
            web_page_config: Some(SubscriptionWebPageConfigDto {
                url: auth_srv.url("/protected"),
                allow_private_network: false,
                ..Default::default()
            }),
            local_maildir_config: None,
            credential: None,
        })
        .expect_err("PublicOnly must block loopback");
    assert_eq!(pub_err.code(), ErrorCode::SecurityViolation);

    // Metadata endpoint rejected even when allowPrivateNetwork = true
    let imds_err = core
        .test_subscription_connection(TestSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            config: None,
            email_config: None,
            web_page_config: Some(SubscriptionWebPageConfigDto {
                url: "http://169.254.169.254/latest/meta-data/".to_owned(),
                allow_private_network: true,
                ..Default::default()
            }),
            local_maildir_config: None,
            credential: None,
        })
        .expect_err("IMDS must remain blocked");
    assert_eq!(imds_err.code(), ErrorCode::SecurityViolation);

    // Cross-origin 308 redirect does NOT leak auth header nor overwrite subscription URL
    let sub = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::WebPage,
            name: "Cross Origin Redirect Safety".to_owned(),
            config: None,
            email_config: None,
            web_page_config: Some(SubscriptionWebPageConfigDto {
                url: redir_srv.url("/moved"),
                allow_private_network: true,
                ..Default::default()
            }),
            local_maildir_config: None,
            credential: Some(SubscriptionCredentialInput::HttpBearer {
                header_name: None,
                token: "secret-web-tok".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create");
    let res = core.sync_subscription_now(&sub.id).expect("sync");
    assert_eq!(res.run.status, SubscriptionRunStatus::Failed);
    assert_eq!(res.subscription.status, SubscriptionStatus::AuthRequired);
    assert_eq!(
        res.subscription.web_page_config.unwrap().url,
        redir_srv.url("/moved"),
        "cross-origin 308 must NOT rewrite stored URL"
    );
}

#[test]
fn local_maildir_sync_attachments_dedup_and_delete_cleanup() {
    let mail_root_a = TempDataDir::new();
    let mail_root_b = TempDataDir::new();

    std::fs::create_dir_all(mail_root_a.path().join("new")).expect("new a");
    std::fs::create_dir_all(mail_root_a.path().join("cur")).expect("cur a");
    std::fs::create_dir_all(mail_root_b.path().join("new")).expect("new b");

    let shared_path_a = mail_root_a.path().join("new").join("shared.msg");
    let shared_path_b = mail_root_b.path().join("new").join("shared.msg");
    let excl_path_b = mail_root_b.path().join("new").join("exclusive.msg");

    let shared_raw = build_email_with_attachments(
        "maildir-shared-1@example.com",
        "dispatch@example.com",
        "Maildir Shared Report",
    );
    let excl_raw = build_email_with_attachments(
        "maildir-excl-2@example.com",
        "dispatch@example.com",
        "Maildir Exclusive Report",
    );
    std::fs::write(&shared_path_a, &shared_raw).expect("write a shared");
    std::fs::write(&shared_path_b, &shared_raw).expect("write b shared");
    std::fs::write(&excl_path_b, &excl_raw).expect("write b excl");

    let (_dir, core) = open_test_core();

    // Credentials must be rejected for local_maildir
    let cred_err = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::LocalMaildir,
            name: "Bad Cred Maildir".to_owned(),
            config: None,
            email_config: None,
            web_page_config: None,
            local_maildir_config: Some(SubscriptionLocalMaildirConfigDto {
                root_path: mail_root_a.path().to_string_lossy().to_string(),
                lookback_days: 0,
                ..Default::default()
            }),
            credential: Some(SubscriptionCredentialInput::ImapPassword {
                username: "u".to_owned(),
                password: "p".to_owned(),
            }),
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: None,
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect_err("local_maildir refuses credentials");
    assert_eq!(cred_err.code(), ErrorCode::ValidationError);

    let sub_a = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::LocalMaildir,
            name: "Archive A".to_owned(),
            config: None,
            email_config: None,
            web_page_config: None,
            local_maildir_config: Some(SubscriptionLocalMaildirConfigDto {
                root_path: mail_root_a.path().to_string_lossy().to_string(),
                lookback_days: 0,
                attachment_policy: SubscriptionEmailAttachmentPolicy::Ignore,
                ..Default::default()
            }),
            credential: None,
            poll_interval_sec: None,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: None,
            default_category: Some("Emails".to_owned()),
            default_tags: vec!["maildir".to_owned()],
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create sub_a");
    assert_eq!(sub_a.poll_interval_sec, 600);
    assert_eq!(sub_a.cloud_policy, CloudPolicy::LocalOnly);

    let s_a = core.sync_subscription_now(&sub_a.id).expect("sync a");
    assert_eq!(s_a.run.status, SubscriptionRunStatus::Succeeded);
    assert_eq!(s_a.run.ingested_count, 1);

    // Source files remain untouched in `new/`
    assert!(shared_path_a.exists());

    // Sub B with SaveDocuments: shared email dedups by Message-ID across subscriptions,
    // while exclusive email saves `report.pdf` child attachment item (skipping `payload.exe`).
    let sub_b = core
        .create_subscription(CreateSubscriptionInput {
            kind: SubscriptionKind::LocalMaildir,
            name: "Archive B".to_owned(),
            config: None,
            email_config: None,
            web_page_config: None,
            local_maildir_config: Some(SubscriptionLocalMaildirConfigDto {
                root_path: mail_root_b.path().to_string_lossy().to_string(),
                lookback_days: 0,
                attachment_policy: SubscriptionEmailAttachmentPolicy::SaveDocuments,
                save_inline_images: false,
                ..Default::default()
            }),
            credential: None,
            poll_interval_sec: None,
            security_level: None,
            cloud_policy: None,
            default_category: None,
            default_tags: Vec::new(),
            auto_pipeline_mode: Some(SubscriptionAutoPipelineMode::LocalOnly),
            max_items_per_sync: None,
            enabled: Some(true),
            sync_immediately: Some(false),
        })
        .expect("create sub_b");
    let s_b = core.sync_subscription_now(&sub_b.id).expect("sync b");
    assert_eq!(s_b.run.ingested_count, 1);
    assert_eq!(s_b.run.deduped_count, 1);

    let excl_hits = core
        .search("Maildir Exclusive Report", 5)
        .expect("search excl");
    assert_eq!(excl_hits.len(), 1);
    let excl_detail = core.get_item(&excl_hits[0].id).expect("get").expect("item");
    assert_eq!(excl_detail.primary_type, ItemType::Email);
    let email_meta = excl_detail.email_meta.expect("email meta");
    assert_eq!(email_meta.attachments.len(), 3);
    let saved_pdf = email_meta
        .attachments
        .iter()
        .find(|a| a.filename == "report.pdf")
        .expect("pdf attachment");
    let pdf_item_id = saved_pdf.saved_item_id.as_deref().expect("saved pdf item");
    assert!(core.get_item(pdf_item_id).expect("get pdf").is_some());

    // Deleting Sub B with delete_ingested_items = true deletes its exclusive email + child PDF,
    // while retaining the shared email owned by Sub A.
    let del = core
        .delete_subscription(DeleteSubscriptionInput {
            id: sub_b.id,
            delete_ingested_items: true,
        })
        .expect("delete sub b");
    assert_eq!(del.deleted_exclusive_items, 1);
    assert_eq!(del.retained_shared_items, 1);
    assert!(core
        .get_item(&excl_hits[0].id)
        .expect("get deleted excl")
        .is_none());
    assert!(core
        .get_item(pdf_item_id)
        .expect("get deleted pdf")
        .is_none());
    assert_eq!(
        core.search("Maildir Shared Report", 5)
            .expect("shared preserved")
            .len(),
        1
    );
}
