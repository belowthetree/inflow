//! End-to-end tests for desktop webpage URL capture, background fetching,
//! image archival, FTS/hybrid search enrichment, safe asset resolution,
//! URL resolution, re-analysis, and production SSRF blocking.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use inflow_core::dto::{
    CaptureSecretInput, CaptureTextInput, CaptureUrlInput, HybridSearchInput, TestWebToolsInput,
    UpdateWebToolsSettingsInput,
};
use inflow_core::webpage::ReqwestWebpageTransport;
use inflow_core::IwCore;
use inflow_domain::enums::{
    CloudPolicy, ItemFormat, ItemType, JobStatus, JobType, SecurityLevel, SourceKind,
};
use inflow_domain::ErrorCode;
use inflow_testkit::TempDataDir;

fn encode_png(w: u32, h: u32) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let img = image::RgbaImage::from_pixel(w, h, image::Rgba([24, 100, 180, 255]));
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .expect("encode png");
    cursor.into_inner()
}

fn encode_jpg(w: u32, h: u32) -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    let img = image::RgbImage::from_pixel(w, h, image::Rgb([190, 90, 40]));
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut cursor, image::ImageFormat::Jpeg)
        .expect("encode jpg");
    cursor.into_inner()
}

struct TestHttpServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TestHttpServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(&str) -> (u16, Vec<(&'static str, String)>, Vec<u8>) + Send + Sync + 'static,
    {
        Self::start_full(move |_method, path, _auth, _body| handler(path))
    }

    fn start_full<F>(handler: F) -> Self
    where
        F: Fn(&str, &str, Option<&str>, &str) -> (u16, Vec<(&'static str, String)>, Vec<u8>)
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
                            // Accepted sockets must block while a complete request arrives.
                            // A short timeout makes heavily scheduled CI runners turn valid
                            // requests into empty responses or early EOFs.
                            stream
                                .set_nonblocking(false)
                                .expect("blocking test HTTP connection");
                            stream
                                .set_read_timeout(Some(Duration::from_secs(10)))
                                .expect("set test HTTP connection read timeout");
                            let mut buf = [0u8; 4096];
                            let mut received = Vec::new();
                            let mut header_end_pos = None;
                            let mut expected_total = None;
                            while let Ok(n) = stream.read(&mut buf) {
                                if n == 0 {
                                    break;
                                }
                                received.extend_from_slice(&buf[..n]);
                                if header_end_pos.is_none() {
                                    if let Some(pos) =
                                        received.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        let h_end = pos + 4;
                                        header_end_pos = Some(h_end);
                                        let headers_str = String::from_utf8_lossy(&received[..pos]);
                                        let content_len = headers_str
                                            .lines()
                                            .find_map(|line| {
                                                let (k, v) = line.split_once(':')?;
                                                if k.trim().eq_ignore_ascii_case("content-length") {
                                                    v.trim().parse::<usize>().ok()
                                                } else {
                                                    None
                                                }
                                            })
                                            .unwrap_or(0);
                                        expected_total = Some(h_end.saturating_add(content_len));
                                    }
                                }
                                if let Some(total) = expected_total {
                                    if received.len() >= total {
                                        break;
                                    }
                                }
                                if received.len() >= 65536 {
                                    break;
                                }
                            }
                            let h_split = header_end_pos.unwrap_or(received.len());
                            let head_str = String::from_utf8_lossy(&received[..h_split]);
                            let body_str = String::from_utf8_lossy(&received[h_split..]);
                            let mut lines = head_str.lines();
                            let req_line = lines.next().unwrap_or("");
                            let mut parts = req_line.split_whitespace();
                            let method = parts.next().unwrap_or("GET");
                            let path = parts.next().unwrap_or("/");
                            let auth = lines.find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("authorization") {
                                    Some(v.trim().to_owned())
                                } else {
                                    None
                                }
                            });
                            let (status, headers, body) =
                                handler(method, path, auth.as_deref(), body_str.as_ref());
                            let reason = match status {
                                200 => "OK",
                                302 => "Found",
                                401 => "Unauthorized",
                                403 => "Forbidden",
                                404 => "Not Found",
                                500 => "Internal Server Error",
                                _ => "Status",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                body.len()
                            );
                            for (name, value) in headers {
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

impl Drop for TestHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn desktop_capture_url_fetches_text_and_images_indexes_for_search_and_reanalyzes() {
    let hero_png = encode_png(64, 48);
    let article_jpg = encode_jpg(48, 48);
    let tracker_png = encode_png(1, 1);
    let fetch_hits = Arc::new(AtomicUsize::new(0));
    let fetch_hits_srv = Arc::clone(&fetch_hits);

    let hero_srv = hero_png.clone();
    let jpg_srv = article_jpg.clone();
    let tracker_srv = tracker_png.clone();

    let server = TestHttpServer::start(move |path| match path {
        "/start" => (
            302,
            vec![("Location", "/article/v1".to_owned())],
            Vec::new(),
        ),
        "/article/v1" => {
            let round = fetch_hits_srv.fetch_add(1, Ordering::SeqCst) + 1;
            let body_phrase = if round == 1 {
                "第一版网页正文，记录了本地检索与语义知识库架构。".repeat(4)
            } else {
                "第二版更新正文，新增了离线快照重分析校验内容。".repeat(4)
            };
            let html = format!(
                r#"<!doctype html>
<html>
<head>
  <title>信息流网页抓取测试 v{round}</title>
  <meta name="description" content="网页简介第 {round} 版：验证正文、摘要、分类标签与图片存档。">
  <meta property="og:image" content="/media/hero.png">
</head>
<body>
  <nav><a href="/nav">导航栏不应混入正文</a></nav>
  <article>
    <h1>Rust 网页抓取实验第 {round} 版</h1>
    <p>{body_phrase}</p>
    <p>参考关键词：合同与需求总结指南。</p>
    <img src="/media/diagram.jpg" alt="系统架构图">
    <img src="/media/pixel.png" width="1" height="1" alt="tracker">
    <img src="/media/vector.svg" alt="ignored svg">
  </article>
  <script>window.__hack = 1;</script>
</body>
</html>"#
            );
            (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                html.into_bytes(),
            )
        }
        "/media/hero.png" => (
            200,
            vec![("Content-Type", "image/png".to_owned())],
            hero_srv.clone(),
        ),
        "/media/diagram.jpg" => (
            200,
            vec![("Content-Type", "image/jpeg".to_owned())],
            jpg_srv.clone(),
        ),
        "/media/pixel.png" => (
            200,
            vec![("Content-Type", "image/png".to_owned())],
            tracker_srv.clone(),
        ),
        "/media/vector.svg" => (
            200,
            vec![("Content-Type", "image/svg+xml".to_owned())],
            b"<svg xmlns='http://www.w3.org/2000/svg'></svg>".to_vec(),
        ),
        _ => (
            404,
            vec![("Content-Type", "text/plain".to_owned())],
            b"not found".to_vec(),
        ),
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let start_url = server.url("/start");
    let captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: start_url.clone(),
            ..CaptureUrlInput::default()
        })
        .expect("desktop capture url");
    assert_eq!(
        fetch_hits.load(Ordering::SeqCst),
        0,
        "desktop_capture_url must enqueue background fetch instead of fetching synchronously"
    );
    let fetch_job_id = captured
        .job_id
        .expect("enqueue_fetch returns fetch_webpage job_id");
    assert_eq!(
        core.get_job(&fetch_job_id).expect("job")["type"],
        "fetch_webpage"
    );

    // Process fetch_webpage -> embed_document -> process_pipeline.
    let processed = core.process_jobs(16).expect("run background jobs");
    assert!(
        processed
            .iter()
            .any(|j| j.job_type() == JobType::FetchWebpage && j.status() == JobStatus::Succeeded),
        "fetch_webpage must succeed: {processed:?}"
    );
    assert!(
        processed
            .iter()
            .any(|j| j.job_type() == JobType::EmbedDocument && j.status() == JobStatus::Succeeded),
        "embed_document must run after fetch_webpage"
    );
    assert!(
        processed
            .iter()
            .any(|j| j.job_type() == JobType::ProcessPipeline && j.status() == JobStatus::Succeeded),
        "process_pipeline must run after fetch_webpage"
    );

    let item = core
        .get_item(&captured.item.id)
        .expect("read fetched item")
        .expect("item exists");
    assert_eq!(item.primary_type, ItemType::Webpage);
    assert_eq!(item.format, Some(ItemFormat::Html));
    assert_eq!(item.title, "信息流网页抓取测试 v1");
    assert_eq!(
        item.summary.as_deref(),
        Some("网页简介第 1 版：验证正文、摘要、分类标签与图片存档。")
    );
    assert!(item.content.contains("第一版网页正文"));
    assert!(!item.content.contains("导航栏不应混入正文"));
    assert!(!item.content.contains("window.__hack"));
    assert!(item.tags.iter().any(|t| t == "合同"));
    assert_eq!(item.source.kind, SourceKind::Url);
    assert_eq!(item.source.location.as_deref(), Some(start_url.as_str()));

    let media = item.media_assets.as_ref().expect("archived webpage images");
    assert_eq!(
        media.len(),
        2,
        "must archive hero.png + diagram.jpg and skip 1x1 + svg"
    );
    assert_eq!(media[0].mime_type, "image/png");
    assert_eq!(media[1].mime_type, "image/jpeg");
    assert_eq!(
        item.asset_preview.as_ref().map(|a| &a.asset_id),
        Some(&media[0].asset_id),
        "cover preview must be the first archived image (hero.png)"
    );

    // Image asset resolves cleanly; snapshot.html resolves as security_violation.
    let resolved_img = core
        .resolve_local_asset(&item.id, &media[0].asset_id)
        .expect("resolve archived webpage image");
    assert_eq!(resolved_img.mime_type, "image/png");

    // Verify FTS/hybrid search returns the fetched webpage with sourceUrl, summary, and assetPreview.
    let hybrid = core
        .desktop_search_hybrid(&HybridSearchInput {
            query: "语义知识库架构".to_owned(),
            limit: Some(10),
            mode: Some("fts".to_owned()),
            category: None,
            tags: None,
            updated_after: None,
            updated_before: None,
        })
        .expect("hybrid search");
    assert_eq!(hybrid.hits.len(), 1);
    let hit = &hybrid.hits[0];
    assert_eq!(hit.item_id, item.id);
    assert_eq!(hit.source_kind, Some(SourceKind::Url));
    assert_eq!(hit.source_url.as_deref(), Some(start_url.as_str()));
    assert_eq!(hit.summary.as_deref(), item.summary.as_deref());
    assert_eq!(
        hit.asset_preview.as_ref().map(|a| &a.asset_id),
        Some(&media[0].asset_id)
    );

    // resolve_item_url returns the HTTP(S) URL for OS browser opening.
    assert_eq!(
        core.resolve_item_url(&item.id).expect("resolve item url"),
        start_url
    );

    // Reanalyze re-fetches, advances revision without duplicating image rows, and keeps fetched content fresh.
    let re = core
        .reanalyze_item(&item.id)
        .expect("reanalyze webpage item");
    assert_eq!(re.job_type, "fetch_webpage");
    assert!(!re.already_active);

    let processed_re = core.process_jobs(16).expect("run reanalyze jobs");
    assert!(processed_re
        .iter()
        .any(|j| j.job_type() == JobType::FetchWebpage && j.status() == JobStatus::Succeeded));

    let refreshed = core
        .get_item(&item.id)
        .expect("read refreshed item")
        .expect("item exists");
    assert_eq!(refreshed.revision, 2);
    assert!(refreshed.content.contains("第二版更新正文"));
    let refreshed_media = refreshed.media_assets.as_ref().expect("refreshed images");
    assert_eq!(
        refreshed_media.len(),
        2,
        "re-fetch must replace old assets instead of accumulating duplicates"
    );
}

#[test]
fn production_core_blocks_loopback_fetch_target_with_security_violation() {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open production core");
    let captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: "http://127.0.0.1:65432/private".to_owned(),
            ..CaptureUrlInput::default()
        })
        .expect("capture metadata");
    let fetch_id = captured.job_id.expect("fetch job id");

    core.process_jobs(8).expect("process jobs");
    let job = core.get_job(&fetch_id).expect("read job");
    assert_eq!(job["status"], "failed");
    assert_eq!(job["error_code"], ErrorCode::SecurityViolation.as_str());
}

#[test]
fn desktop_capture_text_with_only_link_promotes_to_webpage_and_fetches() {
    let cover_png = encode_png(64, 48);
    let cover_srv = cover_png.clone();

    let server = TestHttpServer::start(move |path| {
        match path {
        "/only-link" => (
            200,
            vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
            r#"<!doctype html><html><head>
                <title>纯链接自动识别标题</title>
                <meta name="description" content="纯链接摘要说明">
                <meta property="og:image" content="/cover.png">
              </head><body><article><h1>纯链接正文内容</h1><p>这是一篇通过文本粘贴纯链接自动转为网页卡片并抓取归档的文章，包含足够长度的文本用于触发正文抽取和索引构建。</p></article></body></html>"#
                .as_bytes()
                .to_vec(),
        ),
        "/cover.png" => (
            200,
            vec![("Content-Type", "image/png".to_owned())],
            cover_srv.clone(),
        ),
        _ => (404, vec![], b"not found".to_vec()),
    }
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let target_url = server.url("/only-link");
    let captured = core
        .desktop_capture_text(CaptureTextInput {
            text: format!("  \n<{target_url}>  \n"),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("desktop capture standalone link text");

    assert_eq!(captured.item.primary_type, ItemType::Webpage);
    assert_eq!(captured.item.source.kind, SourceKind::Url);
    assert_eq!(
        captured.item.source.location.as_deref(),
        Some(target_url.as_str())
    );
    assert!(captured.item.linked_webpages.is_none());
    let fetch_job_id = captured.job_id.expect("fetch_webpage job id");
    assert_eq!(
        core.get_job(&fetch_job_id).expect("job")["type"],
        "fetch_webpage"
    );

    let processed = core.process_jobs(16).expect("run fetch + pipeline");
    assert!(processed
        .iter()
        .any(|j| j.job_type() == JobType::FetchWebpage && j.status() == JobStatus::Succeeded));

    let fetched = core
        .get_item(&captured.item.id)
        .expect("get promoted item")
        .expect("item exists");
    assert_eq!(fetched.primary_type, ItemType::Webpage);
    assert_eq!(fetched.title, "纯链接自动识别标题");
    assert_eq!(fetched.summary.as_deref(), Some("纯链接摘要说明"));
    assert!(fetched.content.contains("纯链接正文内容"));
    assert!(fetched.asset_preview.is_some());
    assert!(fetched.linked_webpages.is_none());
}

#[test]
fn desktop_capture_text_with_prose_and_links_creates_child_webpages_and_hydrates_hits() {
    let thumb_png = encode_png(64, 48);
    let thumb_srv = thumb_png.clone();
    let p1_hits = Arc::new(AtomicUsize::new(0));
    let p1_hits_srv = Arc::clone(&p1_hits);

    let server = TestHttpServer::start(move |path| {
        match path {
        "/page1" => {
            p1_hits_srv.fetch_add(1, Ordering::SeqCst);
            (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                r#"<!doctype html><html><head>
                    <title>子网页一：系统规范</title>
                    <meta name="description" content="系统规范页面摘要">
                    <meta property="og:image" content="/thumb.png">
                  </head><body><article><h1>子网页一标题</h1><p>这里是子网页一的详细内容说明，用于校验父笔记的子项抓取与封面回填，长度足以稳定通过正文抽取。</p></article></body></html>"#
                    .as_bytes()
                    .to_vec(),
            )
        }
        "/page2" => (
            200,
            vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
            r#"<!doctype html><html><head>
                <title>子网页二：参考手册</title>
                <meta name="description" content="参考手册页面摘要">
              </head><body><article><h1>子网页二标题</h1><p>这里是子网页二的详细正文内容，包含足够文字以便提取、摘要、分类和检索验证。</p></article></body></html>"#
                .as_bytes()
                .to_vec(),
        ),
        "/thumb.png" => (
            200,
            vec![("Content-Type", "image/png".to_owned())],
            thumb_srv.clone(),
        ),
        _ => (404, vec![], b"not found".to_vec()),
    }
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let url1 = server.url("/page1");
    let url2 = server.url("/page2");
    let secret_url = server.url("/secret-never-fetch");

    let text_input = |text: String| CaptureTextInput {
        text,
        title: None,
        item_type: None,
        security_level: None,
        cloud_policy: None,
        source_app: None,
        metadata: None,
    };

    // Plain note with no links must leave linked_webpages omitted (None).
    let plain = core
        .desktop_capture_text(text_input(
            "独行纯文本笔记plainonlykeyword，不含任何网址链接。".to_owned(),
        ))
        .expect("capture plain note");
    assert!(plain.item.linked_webpages.is_none());

    // Secret items must NEVER extract links or trigger webpage fetches.
    let secret = core
        .capture_secret(CaptureSecretInput {
            description: format!("Vault account for {secret_url}"),
            secret: "s3cr3t-value".to_owned(),
            title: None,
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture secret with url");
    assert!(secret.item.has_secret);
    assert!(secret.item.linked_webpages.is_none());

    // Prose + Markdown links with duplicate url1 captures as a note + 2 deduplicated child webpages.
    let parent = core
        .desktop_capture_text(text_input(format!(
            "项目调研笔记 uniquelinkparent：参考 [规范文档]({url1}) 与 {url2} ，重复链接 {url1} 应去重。"
        )))
        .expect("capture prose with links");

    assert_eq!(parent.item.primary_type, ItemType::Note);
    let initial_links = parent
        .item
        .linked_webpages
        .as_ref()
        .expect("initial linked_webpages present");
    assert_eq!(initial_links.len(), 2);
    assert_eq!(initial_links[0].url, url1);
    assert_eq!(initial_links[1].url, url2);
    assert!(!initial_links[0].fetched);
    assert!(!initial_links[1].fetched);

    // Process child fetches + embeddings + pipelines.
    core.process_jobs(32).expect("process child fetch jobs");
    assert_eq!(p1_hits.load(Ordering::SeqCst), 1);

    let refreshed_parent = core
        .get_item(&parent.item.id)
        .expect("get parent")
        .expect("parent exists");
    let links = refreshed_parent
        .linked_webpages
        .as_ref()
        .expect("hydrated linked_webpages on get_item");
    assert_eq!(links.len(), 2);
    assert_eq!(links[0].url, url1);
    assert_eq!(links[0].title, "子网页一：系统规范");
    assert_eq!(links[0].summary.as_deref(), Some("系统规范页面摘要"));
    assert!(links[0].fetched);
    assert!(links[0].asset_preview.is_some());
    assert_eq!(links[1].url, url2);
    assert_eq!(links[1].title, "子网页二：参考手册");
    assert!(links[1].fetched);

    let listed = core.list(20, 0).expect("list items");
    let listed_parent = listed
        .iter()
        .find(|item| item.id == parent.item.id)
        .expect("parent in list");
    assert_eq!(
        listed_parent.linked_webpages.as_ref().map(Vec::len),
        Some(2)
    );
    let listed_secret = listed
        .iter()
        .find(|item| item.id == secret.item.id)
        .expect("secret in list");
    assert!(listed_secret.linked_webpages.is_none());

    let fts_query = |query: &str| HybridSearchInput {
        query: query.to_owned(),
        limit: Some(10),
        mode: Some("fts".to_owned()),
        category: None,
        tags: None,
        updated_after: None,
        updated_before: None,
    };

    let hits = core
        .desktop_search_hybrid(&fts_query("uniquelinkparent"))
        .expect("hybrid search parent");
    let parent_hit = hits
        .hits
        .iter()
        .find(|hit| hit.item_id == parent.item.id)
        .expect("parent hit in search");
    let hit_links = parent_hit
        .linked_webpages
        .as_ref()
        .expect("linked_webpages hydrated on search hit");
    assert_eq!(hit_links.len(), 2);
    assert_eq!(hit_links[0].item_id, links[0].item_id);

    // Plain hit serialization omits `linkedWebpages`.
    let plain_hits = core
        .desktop_search_hybrid(&fts_query("plainonlykeyword"))
        .expect("hybrid search plain note");
    let plain_hit = plain_hits
        .hits
        .iter()
        .find(|hit| hit.item_id == plain.item.id)
        .expect("plain hit");
    let serialized = serde_json::to_value(plain_hit).expect("serialize plain hit");
    assert!(serialized.get("linkedWebpages").is_none());

    // Capturing another note mentioning url1 reuses the existing active webpage child without refetching.
    let second_parent = core
        .desktop_capture_text(text_input(format!("第二次笔记也提到了 {url1}")))
        .expect("capture second note referencing url1");
    let second_links = second_parent
        .item
        .linked_webpages
        .as_ref()
        .expect("second parent links");
    assert_eq!(second_links.len(), 1);
    assert_eq!(second_links[0].item_id, links[0].item_id);
    assert!(second_links[0].fetched);
    assert_eq!(
        p1_hits.load(Ordering::SeqCst),
        1,
        "reused existing webpage child should not be fetched twice"
    );
}

#[test]
fn deepseek_web_tools_settings_fetch_fallback_and_privacy_boundary() {
    let cover_png = encode_png(72, 48);
    let direct_blocked_hits = Arc::new(AtomicUsize::new(0));
    let direct_local_hits = Arc::new(AtomicUsize::new(0));
    let deepseek_hits = Arc::new(AtomicUsize::new(0));

    let blocked_hits_srv = Arc::clone(&direct_blocked_hits);
    let local_hits_srv = Arc::clone(&direct_local_hits);
    let ds_hits_srv = Arc::clone(&deepseek_hits);

    let server = TestHttpServer::start_full(move |method, path, auth, body| {
        if method == "POST" && path == "/mockds/v1/tools/fetch" {
            ds_hits_srv.fetch_add(1, Ordering::SeqCst);
            if auth != Some("Bearer sk-ds-web-secret") {
                return (
                    401,
                    vec![("Content-Type", "application/json".to_owned())],
                    br#"{"error":"unauthorized"}"#.to_vec(),
                );
            }
            let payload: serde_json::Value =
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
            let requested = payload.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let resp = serde_json::json!({
                "title": "DeepSeek Extracted Baike Entry",
                "content": format!(
                    "# DeepSeek Fetched Content\n\nFetched cleanly for {requested}.\n\n![Cover](/assets/ds-cover.png)\n\nUniqueDeepSeekToken"
                )
            });
            return (
                200,
                vec![("Content-Type", "application/json".to_owned())],
                serde_json::to_vec(&resp).expect("serialize ds resp"),
            );
        }

        match path {
            "/assets/ds-cover.png" => (
                200,
                vec![("Content-Type", "image/png".to_owned())],
                cover_png.clone(),
            ),
            "/blocked-by-bot" => {
                blocked_hits_srv.fetch_add(1, Ordering::SeqCst);
                (
                    403,
                    vec![("Content-Type", "text/html".to_owned())],
                    b"<html><body><h1>403 Forbidden</h1></body></html>".to_vec(),
                )
            }
            "/local-only-page" => {
                local_hits_srv.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                    b"<!doctype html><html><head><title>Local Only Direct Page</title></head><body><main><p>Served directly via builtin transport without contacting DeepSeek cloud.</p></main></body></html>".to_vec(),
                )
            }
            "/builtin-fallback" => (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                b"<!doctype html><html><head><title>Builtin Fallback Title</title></head><body><main><p>Direct HTTP fallback content.</p></main></body></html>".to_vec(),
            ),
            _ => (404, vec![], b"missing".to_vec()),
        }
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let initial = core
        .desktop_web_tools_settings()
        .expect("initial web tools settings");
    assert!(initial.enabled);
    assert_eq!(initial.deepseek_base_url, "https://api.deepseek.com");
    assert!(!initial.api_key_configured);

    // Before configuring any API key (even with enabled = true by default),
    // fetching falls back to the built-in GET transport without touching DeepSeek.
    let prekey_captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: server.url("/builtin-fallback"),
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            enqueue_fetch: true,
            ..CaptureUrlInput::default()
        })
        .expect("capture url before setting key");
    let prekey_processed = core.process_jobs(16).expect("run prekey background jobs");
    assert!(prekey_processed.iter().any(|j| {
        j.item_id()
            == Some(inflow_domain::ids::ItemId::parse(&prekey_captured.item.id, "id").unwrap())
            && j.job_type() == JobType::FetchWebpage
            && j.status() == JobStatus::Succeeded
    }));
    assert_eq!(deepseek_hits.load(Ordering::SeqCst), 0);

    let blocked_url = server.url("/blocked-by-bot");
    let ds_base = server.url("/mockds");

    // Draft probe with invalid key returns ModelHttpError and never leaks the secret.
    let err = core
        .desktop_test_web_tools(&TestWebToolsInput {
            deepseek_base_url: Some(ds_base.clone()),
            api_key: Some("sk-wrong-draft-secret".to_owned()),
            test_url: Some(blocked_url.clone()),
        })
        .expect_err("wrong draft key must return 401");
    assert_eq!(err.code(), ErrorCode::ModelHttpError);
    assert!(!err.to_string().contains("sk-wrong-draft-secret"));

    // Saving an API key with enabled: None (even if previously disabled) activates DeepSeek fetch!
    core.desktop_update_web_tools_settings(&UpdateWebToolsSettingsInput {
        enabled: Some(false),
        deepseek_base_url: None,
        api_key: None,
        clear_api_key: None,
    })
    .expect("pre-disable before setting key");
    let updated = core
        .desktop_update_web_tools_settings(&UpdateWebToolsSettingsInput {
            enabled: None,
            deepseek_base_url: Some(ds_base.clone()),
            api_key: Some("sk-ds-web-secret".to_owned()),
            clear_api_key: None,
        })
        .expect("save web tools settings");
    assert!(updated.enabled);
    assert_eq!(updated.deepseek_base_url, ds_base);
    assert!(updated.api_key_configured);

    // Secrets file on disk must never expose plaintext key.
    let secrets_json =
        std::fs::read_to_string(dir.path().join("secrets.json")).expect("read secrets.json");
    assert!(!secrets_json.contains("sk-ds-web-secret"));

    // Probe saved credential without passing api_key again.
    let probe = core
        .desktop_test_web_tools(&TestWebToolsInput {
            deepseek_base_url: None,
            api_key: None,
            test_url: Some(blocked_url.clone()),
        })
        .expect("probe saved web tools credential");
    assert!(probe.ok);
    assert_eq!(
        probe.fetched_title.as_deref(),
        Some("DeepSeek Extracted Baike Entry")
    );
    assert!(probe.content_chars > 20);
    let hits_after_probe = deepseek_hits.load(Ordering::SeqCst);

    // Capture the 403-protected URL: DeepSeek fetch succeeds and direct GET is never hit!
    let captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: blocked_url.clone(),
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            enqueue_fetch: true,
            ..CaptureUrlInput::default()
        })
        .expect("capture url with deepseek fetch");

    let processed = core.process_jobs(16).expect("run background jobs");
    assert!(
        processed.iter().any(|j| {
            j.item_id() == Some(inflow_domain::ids::ItemId::parse(&captured.item.id, "id").unwrap())
                && j.job_type() == JobType::FetchWebpage
                && j.status() == JobStatus::Succeeded
        }),
        "fetch_webpage must succeed via DeepSeek: {processed:?}"
    );

    assert_eq!(
        direct_blocked_hits.load(Ordering::SeqCst),
        0,
        "DeepSeek fetch must avoid hitting /blocked-by-bot directly"
    );
    assert!(deepseek_hits.load(Ordering::SeqCst) > hits_after_probe);

    let fetched_item = core
        .get_item(&captured.item.id)
        .expect("get deepseek fetched item")
        .expect("fetched item exists");
    assert_eq!(fetched_item.title, "DeepSeek Extracted Baike Entry");
    assert_eq!(fetched_item.media_assets.as_ref().map(|m| m.len()), Some(1));
    assert!(fetched_item.content.contains("UniqueDeepSeekToken"));

    // Privacy boundary: LocalOnly / Private items must NEVER contact DeepSeek cloud fetch.
    let ds_before_local = deepseek_hits.load(Ordering::SeqCst);
    let local_url = server.url("/local-only-page");
    let local_captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: local_url,
            security_level: Some(SecurityLevel::Private),
            cloud_policy: Some(CloudPolicy::LocalOnly),
            enqueue_fetch: true,
            ..CaptureUrlInput::default()
        })
        .expect("capture private local_only url");

    let local_processed = core.process_jobs(16).expect("run local background jobs");
    assert!(local_processed.iter().any(|j| {
        j.item_id()
            == Some(inflow_domain::ids::ItemId::parse(&local_captured.item.id, "id").unwrap())
            && j.job_type() == JobType::FetchWebpage
            && j.status() == JobStatus::Succeeded
    }));

    assert_eq!(
        deepseek_hits.load(Ordering::SeqCst),
        ds_before_local,
        "local_only item must never be sent to DeepSeek cloud endpoint"
    );
    assert_eq!(direct_local_hits.load(Ordering::SeqCst), 1);

    // Explicitly disabling while keeping a key pauses DeepSeek fetch and adds a clear hint on 403.
    core.set_runtime_locale(inflow_core::Locale::ZhCn);
    let paused = core
        .desktop_update_web_tools_settings(&UpdateWebToolsSettingsInput {
            enabled: Some(false),
            deepseek_base_url: None,
            api_key: None,
            clear_api_key: None,
        })
        .expect("pause web tools with stored key");
    assert!(!paused.enabled);
    assert!(paused.api_key_configured);

    let ds_before_paused = deepseek_hits.load(Ordering::SeqCst);
    let paused_captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: blocked_url,
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            enqueue_fetch: true,
            ..CaptureUrlInput::default()
        })
        .expect("capture blocked url while paused");
    let paused_processed = core.process_jobs(16).expect("run paused fetch job");
    let paused_job = paused_processed
        .iter()
        .find(|j| {
            j.item_id()
                == Some(inflow_domain::ids::ItemId::parse(&paused_captured.item.id, "id").unwrap())
                && j.job_type() == JobType::FetchWebpage
        })
        .expect("paused fetch job");
    assert_eq!(paused_job.status(), JobStatus::Failed);
    let paused_msg = paused_job.error_message().unwrap_or("");
    assert!(
        paused_msg.contains("未开启「启用 DeepSeek 网页抓取」开关"),
        "expected disabled_with_key diagnostic hint, got: {paused_msg}"
    );
    assert_eq!(deepseek_hits.load(Ordering::SeqCst), ds_before_paused);

    // Clear key & disable -> future CloudAllowed capture uses built-in GET transport cleanly.
    let disabled = core
        .desktop_update_web_tools_settings(&UpdateWebToolsSettingsInput {
            enabled: Some(false),
            deepseek_base_url: None,
            api_key: None,
            clear_api_key: Some(true),
        })
        .expect("disable web tools and clear key");
    assert!(!disabled.enabled);
    assert!(!disabled.api_key_configured);

    let ds_before_fallback = deepseek_hits.load(Ordering::SeqCst);
    let fallback_captured = core
        .desktop_capture_url(CaptureUrlInput {
            url: server.url("/builtin-fallback"),
            security_level: Some(SecurityLevel::Normal),
            cloud_policy: Some(CloudPolicy::CloudAllowed),
            enqueue_fetch: true,
            ..CaptureUrlInput::default()
        })
        .expect("capture url with builtin fallback");

    let fallback_processed = core.process_jobs(16).expect("run fallback background jobs");
    assert!(fallback_processed.iter().any(|j| {
        j.item_id()
            == Some(inflow_domain::ids::ItemId::parse(&fallback_captured.item.id, "id").unwrap())
            && j.job_type() == JobType::FetchWebpage
            && j.status() == JobStatus::Succeeded
    }));

    assert_eq!(deepseek_hits.load(Ordering::SeqCst), ds_before_fallback);
    let fallback_item = core
        .get_item(&fallback_captured.item.id)
        .expect("get builtin fallback item")
        .expect("fallback item exists");
    assert_eq!(fallback_item.title, "Builtin Fallback Title");
}

#[test]
fn desktop_capture_text_handles_schemeless_urls_multi_link_and_three_link_cap() {
    let hit_counts: Vec<Arc<AtomicUsize>> = (0..5).map(|_| Arc::new(AtomicUsize::new(0))).collect();
    let srv_counts: Vec<Arc<AtomicUsize>> = hit_counts.iter().map(Arc::clone).collect();

    let server = TestHttpServer::start_full(move |method, path, _auth, body| {
        if method == "POST" && path == "/mockds/v1/tools/fetch" {
            let payload: serde_json::Value =
                serde_json::from_str(body).unwrap_or(serde_json::Value::Null);
            let requested = payload.get("url").and_then(|v| v.as_str()).unwrap_or("");
            let resp = serde_json::json!({
                "title": "DeepSeek 测试无前缀标题",
                "content": format!("Fetched {requested}")
            });
            return (
                200,
                vec![("Content-Type", "application/json".to_owned())],
                serde_json::to_vec(&resp).expect("serialize mockds"),
            );
        }

        if let Some(rest) = path.strip_prefix("/cap/") {
            if let Some(idx) = rest.parse::<usize>().ok().and_then(|n| n.checked_sub(1)) {
                if let Some(counter) = srv_counts.get(idx) {
                    counter.fetch_add(1, Ordering::SeqCst);
                    let html = format!(
                        "<!doctype html><html><head><title>子页{idx}</title></head><body><article><p>第 {idx} 个链接的正文内容，用于验证前三链接抓取限制与后台入库流程。</p></article></body></html>"
                    );
                    return (
                        200,
                        vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                        html.into_bytes(),
                    );
                }
            }
        }
        (404, vec![], b"missing".to_vec())
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let text_input = |text: String| CaptureTextInput {
        text,
        title: None,
        item_type: None,
        security_level: None,
        cloud_policy: None,
        source_app: None,
        metadata: None,
    };

    // 1. Single schemeless URL promotes to webpage with https:// normalized and enqueues fetch_webpage.
    let single_bare = core
        .desktop_capture_text(text_input(
            "  baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1  ".to_owned(),
        ))
        .expect("capture single schemeless link");
    assert_eq!(single_bare.item.primary_type, ItemType::Webpage);
    assert_eq!(
        single_bare.item.source.location.as_deref(),
        Some("https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1")
    );
    assert!(single_bare.item.linked_webpages.is_none());
    let single_job_id = single_bare.job_id.expect("fetch_webpage job id");
    assert_eq!(
        core.get_job(&single_job_id).expect("job")["type"],
        "fetch_webpage"
    );

    // 2. Multiple pure links (even without prose or when the same link appears twice) stay a text Note.
    let multi_bare = core
        .desktop_capture_text(text_input("example.com/a\nexample.org/b".to_owned()))
        .expect("capture multi pure links as text note");
    assert_eq!(multi_bare.item.primary_type, ItemType::Note);
    assert_eq!(multi_bare.item.content, "example.com/a\nexample.org/b");
    let multi_links = multi_bare
        .item
        .linked_webpages
        .as_ref()
        .expect("linked_webpages for multi-link note");
    assert_eq!(
        multi_links
            .iter()
            .map(|l| l.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://example.com/a", "https://example.org/b"]
    );

    let dup_note = core
        .desktop_capture_text(text_input(
            "dup.example.com https://dup.example.com".to_owned(),
        ))
        .expect("capture duplicated link as text note");
    assert_eq!(dup_note.item.primary_type, ItemType::Note);
    assert_eq!(
        dup_note
            .item
            .linked_webpages
            .as_ref()
            .expect("dedup child link")
            .iter()
            .map(|l| l.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://dup.example.com"]
    );

    // Clear queue items above before testing exact fetch hit counts on the 5-link cap note.
    // Re-open a fresh DB or just test in a second TempDataDir so unmockable external URLs aren't fetched.
    drop(core);

    let cap_dir = TempDataDir::new();
    let cap_core = IwCore::open(Some(cap_dir.path()))
        .expect("open cap core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    // 3. Note with 5 distinct URLs (plus a duplicate of #1) captures and fetches ONLY the first 3.
    let u1 = server.url("/cap/1");
    let u2 = server.url("/cap/2");
    let u3 = server.url("/cap/3");
    let u4 = server.url("/cap/4");
    let u5 = server.url("/cap/5");
    let five_links_note = cap_core
        .desktop_capture_text(text_input(format!(
            "收集参考：{u1}\n{u2}\n{u3}\n{u4}\n{u5}\n重复 {u1}"
        )))
        .expect("capture five links note");
    assert_eq!(five_links_note.item.primary_type, ItemType::Note);
    let capped_links = five_links_note
        .item
        .linked_webpages
        .as_ref()
        .expect("capped linked_webpages");
    assert_eq!(
        capped_links
            .iter()
            .map(|l| l.url.as_str())
            .collect::<Vec<_>>(),
        vec![u1.as_str(), u2.as_str(), u3.as_str()]
    );

    cap_core
        .process_jobs(32)
        .expect("process capped child fetches");
    assert_eq!(hit_counts[0].load(Ordering::SeqCst), 1);
    assert_eq!(hit_counts[1].load(Ordering::SeqCst), 1);
    assert_eq!(hit_counts[2].load(Ordering::SeqCst), 1);
    assert_eq!(
        hit_counts[3].load(Ordering::SeqCst),
        0,
        "4th link must not be fetched"
    );
    assert_eq!(
        hit_counts[4].load(Ordering::SeqCst),
        0,
        "5th link must not be fetched"
    );

    // 4. desktop_capture_url normalizes schemeless URLs while rejecting invalid/filename inputs.
    let direct_bare = cap_core
        .desktop_capture_url(CaptureUrlInput {
            url: "example.com/desktop-capture".to_owned(),
            ..CaptureUrlInput::default()
        })
        .expect("desktop_capture_url accepts schemeless domain");
    assert_eq!(
        direct_bare.item.source.location.as_deref(),
        Some("https://example.com/desktop-capture")
    );
    for invalid in ["main.rs", "ftp://example.com", "alice@example.com"] {
        let err = cap_core
            .desktop_capture_url(CaptureUrlInput {
                url: invalid.to_owned(),
                ..CaptureUrlInput::default()
            })
            .expect_err("invalid url rejected");
        assert_eq!(err.code(), ErrorCode::InvalidUrl, "{invalid}");
    }

    // 5. desktop_test_web_tools accepts schemeless URL and normalizes it to https://.
    let ds_result = cap_core
        .desktop_test_web_tools(&TestWebToolsInput {
            deepseek_base_url: Some(server.url("/mockds")),
            api_key: Some("sk-ds-test-key".to_owned()),
            test_url: Some("baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1".to_owned()),
        })
        .expect("test_web_tools with schemeless URL succeeds");
    assert!(ds_result.ok);
    assert_eq!(
        ds_result.tested_url,
        "https://baike.baidu.com/item/%E6%B5%8B%E8%AF%95/1"
    );
}

#[test]
fn reanalyze_single_link_note_promotes_in_place_without_creating_duplicate_item() {
    let cover_png = encode_png(72, 48);
    let cover_srv = cover_png.clone();
    let fetch_hits = Arc::new(AtomicUsize::new(0));
    let fetch_hits_srv = Arc::clone(&fetch_hits);

    let server = TestHttpServer::start(move |path| match path {
        "/article" => {
            fetch_hits_srv.fetch_add(1, Ordering::SeqCst);
            (
                200,
                vec![("Content-Type", "text/html; charset=utf-8".to_owned())],
                r#"<!doctype html><html><head>
                    <title>原地升级后的真实网页标题</title>
                    <meta name="description" content="原地升级后的网页摘要信息。">
                    <meta property="og:image" content="/cover.png">
                  </head><body><article><h1>正文标题</h1><p>这是一篇原本按纯文本笔记收入、在重新分析时原地升级为网页的完整正文，包含足够内容用于校验文档、封面与检索。</p></article></body></html>"#
                    .as_bytes()
                    .to_vec(),
            )
        }
        "/cover.png" => (
            200,
            vec![("Content-Type", "image/png".to_owned())],
            cover_srv.clone(),
        ),
        _ => (404, vec![], b"missing".to_vec()),
    });

    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(ReqwestWebpageTransport::allowing_private_ips()));

    let url = server.url("/article");

    // 1. Seed a standalone-link note via offline `capture_text` (simulating a
    // legacy Note captured before auto-promotion or schemeless link detection).
    let captured_note = core
        .capture_text(CaptureTextInput {
            text: url.clone(),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("seed offline standalone-link note");
    assert_eq!(captured_note.item.primary_type, ItemType::Note);
    assert_eq!(core.list(50, 0).expect("list after capture").len(), 1);
    core.process_jobs(16).expect("settle initial note jobs");

    // 2. Reanalyze the note: it must promote IN PLACE to Webpage + fetch_webpage
    // without spawning a second duplicate Webpage item.
    let reanalyzed = core
        .reanalyze_item(&captured_note.item.id)
        .expect("reanalyze standalone-link note");
    assert_eq!(reanalyzed.item.id, captured_note.item.id);
    assert_eq!(reanalyzed.item.primary_type, ItemType::Webpage);
    assert_eq!(reanalyzed.item.source.kind, SourceKind::Url);
    assert_eq!(
        reanalyzed.item.source.location.as_deref(),
        Some(url.as_str())
    );
    assert!(reanalyzed.item.linked_webpages.is_none());
    assert_eq!(reanalyzed.job_type, "fetch_webpage");
    assert!(!reanalyzed.already_active);

    let items_before_fetch = core.list(50, 0).expect("list right after reanalyze");
    assert_eq!(
        items_before_fetch.len(),
        1,
        "must not leave original note + extra webpage"
    );

    // Repeating reanalyze while queued deduplicates the active fetch_webpage job.
    let second_click = core
        .reanalyze_item(&captured_note.item.id)
        .expect("second reanalyze deduplicates active fetch");
    assert!(second_click.already_active);
    assert_eq!(second_click.job_id, reanalyzed.job_id);
    assert_eq!(second_click.job_type, "fetch_webpage");

    core.process_jobs(32)
        .expect("process promoted fetch_webpage");
    assert_eq!(fetch_hits.load(Ordering::SeqCst), 1);

    let items_after_fetch = core.list(50, 0).expect("list after fetch");
    assert_eq!(items_after_fetch.len(), 1, "still only one item exists");
    let settled = core
        .get_item(&captured_note.item.id)
        .expect("get promoted item")
        .expect("promoted item exists");
    assert_eq!(settled.id, captured_note.item.id);
    assert_eq!(settled.primary_type, ItemType::Webpage);
    assert_eq!(settled.revision, 2);
    assert_eq!(settled.title, "原地升级后的真实网页标题");
    assert!(settled
        .content
        .contains("在重新分析时原地升级为网页的完整正文"));
    assert!(settled.asset_preview.is_some());
    assert!(settled.linked_webpages.is_none());

    // 3. Secret items containing only a URL must NEVER be promoted or fetched.
    let secret_note = core
        .capture_secret(CaptureSecretInput {
            description: format!("{}secret-only", server.url("/")),
            secret: "vault-secret-123".to_owned(),
            title: None,
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture secret with url");
    // Also test strict standalone URL in secret description:
    let standalone_secret = core
        .capture_secret(CaptureSecretInput {
            description: server.url("/secret-should-not-fetch"),
            secret: "vault-secret-456".to_owned(),
            title: None,
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture standalone-url secret");
    core.process_jobs(16).expect("settle secret pipeline");

    let reanalyzed_secret = core
        .reanalyze_item(&standalone_secret.item.id)
        .expect("reanalyze standalone-url secret");
    assert_eq!(reanalyzed_secret.item.primary_type, ItemType::Note);
    assert_eq!(reanalyzed_secret.job_type, "process_pipeline");
    assert!(reanalyzed_secret.item.has_secret);
    assert!(reanalyzed_secret.item.linked_webpages.is_none());
    core.process_jobs(16)
        .expect("run secret reanalyze pipeline");
    assert_eq!(fetch_hits.load(Ordering::SeqCst), 1);
    drop(secret_note);
}
