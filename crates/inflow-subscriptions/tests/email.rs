use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use inflow_domain::enums::{ItemType, SubscriptionKind};
use inflow_domain::Result;
use inflow_subscriptions::{
    decode_mailbox_name, encode_mailbox_name, html_to_safe_email_markdown, parse_raw_email,
    EmailAttachmentPolicy, EmailImapConfig, EmailImapConnector, FetchBatchOutcome,
    ImapConnectOutcome, ImapConnectRequest, ImapTransport, SubscriptionConnector,
    SubscriptionCredential, SubscriptionFilterRules, SyncCursor, SyncFetchOptions,
};
use serde_json::json;

struct LoopbackPlaintextImapTransport;

impl ImapTransport for LoopbackPlaintextImapTransport {
    fn connect(&self, req: &ImapConnectRequest) -> Result<ImapConnectOutcome> {
        let stream = TcpStream::connect((req.host.as_str(), req.port))
            .map_err(|e| inflow_domain::IwError::internal(format!("connect failed: {e}")))?;
        Ok(ImapConnectOutcome {
            stream: Box::new(stream),
            greeting_consumed: false,
        })
    }
}

#[derive(Clone)]
struct MockImapMessage {
    uid: u32,
    internal_date: &'static str,
    raw: Vec<u8>,
}

#[derive(Clone, Default)]
struct MockMailboxState {
    uid_validity: u32,
    messages: Vec<MockImapMessage>,
    omit_uid_next: bool,
    reject_fetch_star_uid: bool,
}

fn handle_mock_imap_conn(
    stream: TcpStream,
    expected_user: &str,
    expected_pass: &str,
    boxes: Arc<Mutex<BTreeMap<String, MockMailboxState>>>,
    commands: Arc<Mutex<Vec<String>>>,
) {
    let mut writer = stream.try_clone().expect("clone stream");
    let mut reader = BufReader::new(stream);
    let _ = writer.write_all(b"* OK [CAPABILITY IMAP4rev1 ID] Mock IMAP4rev1 Ready\r\n");
    let _ = writer.flush();

    let mut authed = false;
    let mut current_box: Option<String> = None;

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
        commands.lock().expect("lock").push(trimmed.to_owned());

        let Some((tag, rest)) = trimmed.split_once(' ') else {
            continue;
        };
        let upper = rest.to_ascii_uppercase();

        if upper == "LOGOUT" {
            let _ = writer
                .write_all(format!("* BYE Closing\r\n{tag} OK LOGOUT completed\r\n").as_bytes());
            let _ = writer.flush();
            break;
        }
        if upper.starts_with("CAPABILITY") {
            let _ = writer.write_all(
                format!("* CAPABILITY IMAP4rev1 ID\r\n{tag} OK CAPABILITY\r\n").as_bytes(),
            );
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("LOGIN ") {
            let args = parse_imap_args(&rest[6..]);
            if args.len() >= 2 && args[0] == expected_user && args[1] == expected_pass {
                authed = true;
                let _ = writer.write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes());
            } else {
                let _ = writer.write_all(
                    format!("{tag} NO [AUTHENTICATIONFAILED] Invalid credentials\r\n").as_bytes(),
                );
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
            let _ = writer.write_all(
                format!("* ID (\"name\" \"mock-imap\")\r\n{tag} OK ID completed\r\n").as_bytes(),
            );
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("LIST ") {
            let guard = boxes.lock().expect("lock");
            let _ = writer.write_all(b"* LIST (\\Noselect \\HasChildren) \"/\" \"[Gmail]\"\r\n");
            for name in guard.keys() {
                let _ = writer
                    .write_all(format!("* LIST (\\HasNoChildren) \"/\" \"{name}\"\r\n").as_bytes());
            }
            let _ = writer.write_all(format!("{tag} OK LIST completed\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("EXAMINE ") {
            let args = parse_imap_args(&rest[8..]);
            let box_name = args.first().cloned().unwrap_or_default();
            let guard = boxes.lock().expect("lock");
            if let Some(mb) = guard.get(&box_name) {
                current_box = Some(box_name);
                let next_uid = mb.messages.iter().map(|m| m.uid).max().unwrap_or(0) + 1;
                let uidnext_line = if mb.omit_uid_next {
                    String::new()
                } else {
                    format!("* OK [UIDNEXT {next_uid}] Predicted\r\n")
                };
                let resp = format!(
                    "* {} EXISTS\r\n* OK [UIDVALIDITY {}] UIDs valid\r\n{uidnext_line}{tag} OK [READ-ONLY] EXAMINE completed\r\n",
                    mb.messages.len(),
                    mb.uid_validity,
                );
                let _ = writer.write_all(resp.as_bytes());
            } else {
                let _ = writer
                    .write_all(format!("{tag} NO [NONEXISTENT] Unknown mailbox\r\n").as_bytes());
            }
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("FETCH * (UID)") {
            let Some(ref box_name) = current_box else {
                let _ = writer.write_all(format!("{tag} BAD Select mailbox first\r\n").as_bytes());
                let _ = writer.flush();
                continue;
            };
            let guard = boxes.lock().expect("lock");
            let mb = guard.get(box_name).expect("mailbox");
            if mb.reject_fetch_star_uid {
                let _ = writer.write_all(format!("{tag} NO unsupported\r\n").as_bytes());
            } else if let Some(max_u) = mb.messages.iter().map(|m| m.uid).max() {
                let _ = writer.write_all(
                    format!(
                        "* {} FETCH (UID {max_u})\r\n{tag} OK FETCH completed\r\n",
                        mb.messages.len()
                    )
                    .as_bytes(),
                );
            } else {
                let _ = writer.write_all(format!("{tag} OK FETCH completed\r\n").as_bytes());
            }
            let _ = writer.flush();
            continue;
        }
        if let Some(criteria) = upper.strip_prefix("UID SEARCH ") {
            let Some(ref box_name) = current_box else {
                let _ = writer.write_all(format!("{tag} BAD Select mailbox first\r\n").as_bytes());
                let _ = writer.flush();
                continue;
            };
            let guard = boxes.lock().expect("lock");
            let mb = guard.get(box_name).expect("mailbox");
            let mut tokens = criteria.split_whitespace().peekable();
            let mut uid_bounds: Option<(u32, Option<u32>)> = None;
            let mut since_date: Option<chrono::NaiveDate> = None;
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
                } else if tok == "SINCE" {
                    if let Some(date_tok) = tokens.next() {
                        since_date = chrono::NaiveDate::parse_from_str(date_tok, "%d-%b-%Y").ok();
                    }
                }
            }

            let mut matched: Vec<u32> = mb
                .messages
                .iter()
                .filter(|m| {
                    if let Some(cutoff) = since_date {
                        let msg_date = parse_msg_date(m.internal_date);
                        if msg_date.is_some_and(|d| d < cutoff) {
                            return false;
                        }
                    }
                    match uid_bounds {
                        Some((lo, Some(hi))) => m.uid >= lo && m.uid <= hi,
                        Some((lo, None)) => m.uid >= lo,
                        None => true,
                    }
                })
                .map(|m| m.uid)
                .collect();

            if let Some((_lo, None)) = uid_bounds {
                // Simulate RFC 3501 quirk only for open-ended `start:*` when above max UID.
                if matched.is_empty() && since_date.is_none() {
                    if let Some(max_u) = mb.messages.iter().map(|m| m.uid).max() {
                        matched.push(max_u);
                    }
                }
            }

            matched.sort_unstable();
            let joined = matched
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writer.write_all(
                format!("* SEARCH {joined}\r\n{tag} OK SEARCH completed\r\n").as_bytes(),
            );
            let _ = writer.flush();
            continue;
        }
        if upper.starts_with("UID FETCH ") {
            let Some(ref box_name) = current_box else {
                let _ = writer.write_all(format!("{tag} BAD Select mailbox first\r\n").as_bytes());
                let _ = writer.flush();
                continue;
            };
            let after = &rest["UID FETCH ".len()..];
            let seq_str = after.split_whitespace().next().unwrap_or("");
            let requested: Vec<u32> = seq_str
                .split(',')
                .filter_map(|p| p.parse::<u32>().ok())
                .collect();
            let guard = boxes.lock().expect("lock");
            let mb = guard.get(box_name).expect("mailbox");
            for (idx, msg) in mb.messages.iter().enumerate() {
                if requested.contains(&msg.uid) {
                    let prefix = format!(
                        "* {} FETCH (UID {} INTERNALDATE \"{}\" BODY[] {{{}}}\r\n",
                        idx + 1,
                        msg.uid,
                        msg.internal_date,
                        msg.raw.len()
                    );
                    let _ = writer.write_all(prefix.as_bytes());
                    let _ = writer.write_all(&msg.raw);
                    let _ = writer.write_all(b")\r\n");
                }
            }
            let _ = writer.write_all(format!("{tag} OK FETCH completed\r\n").as_bytes());
            let _ = writer.flush();
            continue;
        }

        let _ = writer.write_all(format!("{tag} BAD Unsupported command\r\n").as_bytes());
        let _ = writer.flush();
    }
}

fn parse_imap_args(raw: &str) -> Vec<String> {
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

fn parse_msg_date(internal_date: &str) -> Option<chrono::NaiveDate> {
    let date_part = internal_date.split_whitespace().next()?;
    chrono::NaiveDate::parse_from_str(date_part, "%d-%b-%Y").ok()
}

fn simple_email(msg_id: &str, from: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: reader@example.com\r\nSubject: {subject}\r\nDate: Fri, 18 Dec 2026 02:00:00 +0000\r\nMessage-ID: <{msg_id}>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}"
    )
    .into_bytes()
}

#[test]
fn modified_utf7_roundtrips_cjk_and_ampersand() {
    for name in [
        "INBOX",
        "Newsletters",
        "已发送",
        "财务 & 账单",
        "通知/Weekly",
    ] {
        let encoded = encode_mailbox_name(name);
        let decoded = decode_mailbox_name(&encoded);
        assert_eq!(decoded, name);
    }
    assert_eq!(encode_mailbox_name("News & Alerts"), "News &- Alerts");
}

#[test]
fn html_email_sanitizer_blocks_remote_tracking_images_and_unsafe_links() {
    let html = r#"
        <html><body>
          <style>.hidden{display:none}</style>
          <script>alert('xss')</script>
          <p>Hello <a href="https://example.com/post">Read article</a> and <a href="javascript:alert(1)">bad</a></p>
          <img src="https://track.example/pixel.gif" width="1" height="1" alt="" />
          <img src="https://cdn.example/banner.png" alt="Hero Banner" />
          <img src="cid:logo@mail" alt="Logo" />
          <form><input type="text"/></form>
        </body></html>
    "#;
    let md = html_to_safe_email_markdown(html);
    assert!(md.contains("[Read article](https://example.com/post)"));
    assert!(!md.contains("javascript:"));
    assert!(!md.contains("alert("));
    assert!(!md.contains("track.example"));
    assert!(!md.contains("cdn.example"));
    assert!(!md.contains("cid:logo"));
    assert!(!md.contains("!["));
    assert!(md.contains("[Image: Hero Banner]"));
}

#[test]
fn mime_parser_decodes_rfc2047_gbk_rfc2231_quotes_and_auto_submitted() {
    let raw = concat!(
        "From: =?UTF-8?B?5byg5LiJ?= <alice@digest.example>\r\n",
        "To: bob@example.com, \"Carol, Jr.\" <carol@example.com>\r\n",
        "Subject: =?GBK?B?suLK1Nbcsag=?=\r\n",
        "Date: Fri, 18 Dec 2026 09:30:00 +0800 (CST)\r\n",
        "Message-ID: <ABC-123@Digest.Example>\r\n",
        "List-Unsubscribe: <mailto:unsub@digest.example>\r\n",
        "Auto-Submitted: auto-generated\r\n",
        "Content-Type: multipart/mixed; boundary=\"MIXED_B\"\r\n",
        "\r\n",
        "--MIXED_B\r\n",
        "Content-Type: multipart/alternative; boundary=\"ALT_B\"\r\n",
        "\r\n",
        "--ALT_B\r\n",
        "Content-Type: text/plain; charset=utf-8\r\n",
        "\r\n",
        "Plain text fallback.\r\n",
        "--ALT_B\r\n",
        "Content-Type: text/html; charset=utf-8\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n",
        "\r\n",
        "<p>Main summary here.</p>\r\n",
        "<img src=3D\"https://evil.track/open.png\" alt=3D\"\">",
        "<p>On Thu, 17 Dec 2026 wrote:</p>\r\n",
        "<p>&gt; line 1</p>\r\n",
        "<p>&gt; line 2</p>\r\n",
        "--ALT_B--\r\n",
        "--MIXED_B\r\n",
        "Content-Type: application/pdf\r\n",
        "Content-Disposition: attachment; filename*=utf-8''%E5%90%88%E5%90%8C.pdf\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "JVBERi0xLjQK\r\n",
        "--MIXED_B\r\n",
        "Content-Type: application/x-msdownload\r\n",
        "Content-Disposition: attachment; filename=\"evil.exe\"\r\n",
        "Content-Transfer-Encoding: base64\r\n",
        "\r\n",
        "TVqQ\r\n",
        "--MIXED_B--\r\n"
    )
    .as_bytes();

    let mut cfg = EmailImapConfig {
        host: "imap.example.com".to_owned(),
        attachment_policy: EmailAttachmentPolicy::SaveDocuments,
        ..Default::default()
    };
    cfg.validate().unwrap();

    let parsed = parse_raw_email(raw, None, "INBOX", 42, &cfg).expect("parse email");
    assert_eq!(parsed.subject, "测试周报");
    assert_eq!(parsed.external_id, "msgid:abc-123@digest.example");
    assert_eq!(parsed.from.as_deref(), Some("张三 <alice@digest.example>"));
    assert_eq!(parsed.to.len(), 2);
    assert!(parsed.has_list_unsubscribe);
    assert!(parsed.is_auto_submitted);
    assert!(parsed.body_markdown.contains("Main summary here."));
    assert!(parsed.body_markdown.contains("[Quoted thread folded]"));
    assert!(!parsed.body_markdown.contains("evil.track"));
    assert_eq!(parsed.attachments.len(), 1);
    assert_eq!(parsed.attachments[0].filename, "合同.pdf");
    assert_eq!(parsed.attachments[0].bytes, b"%PDF-1.4\n");
    assert_eq!(parsed.attachment_records.len(), 2);
    assert_eq!(parsed.attachment_records[0].skipped_reason, None);
    assert_eq!(
        parsed.attachment_records[1].skipped_reason.as_deref(),
        Some("unsupported_type")
    );
    let _ = parsed.into_fetched_entry();
}

#[test]
fn sender_and_list_unsubscribe_filters_work() {
    let mut filters = SubscriptionFilterRules {
        allowed_senders: vec!["@Substack.com".to_owned()],
        blocked_senders: vec!["spam@substack.com".to_owned()],
        require_list_unsubscribe: true,
        include_keywords: vec!["AI".to_owned()],
        exclude_keywords: vec!["sponsored".to_owned()],
    };
    filters.normalize_and_validate().unwrap();

    assert!(filters.matches_entry_with_meta(
        "AI Weekly",
        "New agents",
        Some("Author <hello@news.substack.com>"),
        true
    ));
    assert!(!filters.matches_entry_with_meta(
        "AI Weekly",
        "New agents",
        Some("Author <hello@news.substack.com>"),
        false
    ));
    assert!(!filters.matches_entry_with_meta(
        "AI Weekly",
        "New agents",
        Some("Spam <spam@substack.com>"),
        true
    ));
    assert!(!filters.matches_entry_with_meta(
        "AI Weekly",
        "New agents",
        Some("Other <hello@other.com>"),
        true
    ));
}

#[test]
fn imap_connector_multi_mailbox_disjoint_uids_backlog_and_readonly_audit() {
    let mut boxes = BTreeMap::new();
    boxes.insert(
        "INBOX".to_owned(),
        MockMailboxState {
            uid_validity: 100,
            messages: vec![
                MockImapMessage {
                    uid: 500,
                    internal_date: "18-Dec-2026 01:00:00 +0000",
                    raw: simple_email("m-500@ex", "a@ex.com", "Inbox 500", "Body 500"),
                },
                MockImapMessage {
                    uid: 501,
                    internal_date: "18-Dec-2026 02:00:00 +0000",
                    raw: simple_email("m-501@ex", "a@ex.com", "Inbox 501", "Body 501"),
                },
            ],
            ..Default::default()
        },
    );
    boxes.insert(
        "Newsletters".to_owned(),
        MockMailboxState {
            uid_validity: 200,
            messages: vec![
                MockImapMessage {
                    uid: 1,
                    internal_date: "18-Dec-2026 01:30:00 +0000",
                    raw: simple_email("n-1@ex", "b@ex.com", "News 1", "Body N1"),
                },
                MockImapMessage {
                    uid: 2,
                    internal_date: "18-Dec-2026 02:30:00 +0000",
                    raw: simple_email("n-2@ex", "b@ex.com", "News 2", "Body N2"),
                },
                MockImapMessage {
                    uid: 3,
                    internal_date: "18-Dec-2026 03:30:00 +0000",
                    raw: simple_email("n-3@ex", "b@ex.com", "News 3", "Body N3"),
                },
            ],
            ..Default::default()
        },
    );
    let cjk_encoded = encode_mailbox_name("资讯通知");
    boxes.insert(
        cjk_encoded.clone(),
        MockMailboxState {
            uid_validity: 300,
            messages: vec![MockImapMessage {
                uid: 7,
                internal_date: "18-Dec-2026 04:00:00 +0000",
                raw: simple_email("cjk-7@ex", "c@ex.com", "CJK Msg", "CJK Body"),
            }],
            ..Default::default()
        },
    );

    let boxes_arc_server = boxes.clone();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let commands = Arc::new(Mutex::new(Vec::new()));
    let cmds_bg = Arc::clone(&commands);
    let shared_boxes = Arc::new(Mutex::new(boxes_arc_server));
    let shared_boxes_srv = Arc::clone(&shared_boxes);
    thread::spawn(move || {
        for stream in listener.incoming().take(16) {
            let Ok(stream) = stream else { break };
            let c = Arc::clone(&cmds_bg);
            let b = Arc::clone(&shared_boxes_srv);
            thread::spawn(move || handle_mock_imap_conn(stream, "user@ex.com", "app-pass", b, c));
        }
    });

    let connector = EmailImapConnector::new(Arc::new(LoopbackPlaintextImapTransport));
    assert_eq!(connector.kind(), SubscriptionKind::EmailImap);

    let cfg = json!({
        "host": "127.0.0.1",
        "port": port,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
        "sendImapId": true,
        "mailboxes": ["INBOX", "Newsletters", "资讯通知"],
        "lookbackDays": 7,
        "initialMaxItems": 20,
    });
    let good_cred = SubscriptionCredential::ImapPassword {
        username: "user@ex.com".to_owned(),
        password: "app-pass".to_owned(),
    };
    let bad_cred = SubscriptionCredential::ImapPassword {
        username: "user@ex.com".to_owned(),
        password: "wrong".to_owned(),
    };

    // Wrong password rejected during test_connection and fetch_incremental.
    assert!(connector.test_connection(&cfg, Some(&bad_cred)).is_err());
    let auth_fail = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            Some(&bad_cred),
            &SyncFetchOptions::default(),
        )
        .unwrap();
    assert!(matches!(
        auth_fail,
        FetchBatchOutcome::AuthFailed { status: 401 }
    ));

    // test_connection discovers UTF-7 decoded mailbox names & excludes \Noselect.
    let probe = connector.test_connection(&cfg, Some(&good_cred)).unwrap();
    assert!(probe.ok);
    assert_eq!(probe.sample_count, 2);
    assert_eq!(
        probe.mailboxes,
        vec![
            "INBOX".to_owned(),
            "资讯通知".to_owned(),
            "Newsletters".to_owned()
        ]
    );

    // Run 1: initial sync captures all 6 messages across disjoint UID ranges [500,501], [1,2,3], [7].
    let run1 = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            Some(&good_cred),
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 20,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    let cursor1 = match run1 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(!has_more);
            assert_eq!(entries.len(), 6);
            assert!(entries.iter().all(|e| e.item_type == ItemType::Email));
            let e_c = candidate_cursor.as_email();
            assert_eq!(e_c.mailboxes["INBOX"].last_uid, 501);
            assert_eq!(e_c.mailboxes["Newsletters"].last_uid, 3);
            assert_eq!(e_c.mailboxes["资讯通知"].last_uid, 7);
            candidate_cursor
        }
        other => panic!("unexpected outcome: {other:?}"),
    };

    // Append 5 new messages into Newsletters (UIDs 4..8) to force >2x batch_limit = 2 pagination.
    {
        let mut g = shared_boxes.lock().unwrap();
        let news = g.get_mut("Newsletters").unwrap();
        for uid in 4..=8u32 {
            let mid = Box::leak(format!("n-{uid}@ex").into_boxed_str());
            let subj = format!("News {uid}");
            news.messages.push(MockImapMessage {
                uid,
                internal_date: "18-Dec-2026 05:00:00 +0000",
                raw: simple_email(mid, "b@ex.com", &subj, "New backlog body"),
            });
        }
    }

    // Incremental pass 1 (limit 2) -> fetches UIDs 4, 5, has_more = true.
    let run2 = connector
        .fetch_incremental(
            &cfg,
            &cursor1,
            Some(&good_cred),
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 2,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    let cursor2 = match run2 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(has_more);
            let titles: Vec<_> = entries.iter().map(|e| e.title.as_str()).collect();
            assert_eq!(titles, vec!["News 4", "News 5"]);
            assert_eq!(candidate_cursor.as_email().mailboxes["INBOX"].last_uid, 501);
            assert_eq!(
                candidate_cursor.as_email().mailboxes["Newsletters"].last_uid,
                5
            );
            candidate_cursor
        }
        other => panic!("unexpected run2: {other:?}"),
    };

    // Incremental pass 2 (limit 2) -> fetches UIDs 6, 7, has_more = true.
    let run3 = connector
        .fetch_incremental(
            &cfg,
            &cursor2,
            Some(&good_cred),
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 2,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    let cursor3 = match run3 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(has_more);
            let titles: Vec<_> = entries.iter().map(|e| e.title.as_str()).collect();
            assert_eq!(titles, vec!["News 6", "News 7"]);
            assert_eq!(
                candidate_cursor.as_email().mailboxes["Newsletters"].last_uid,
                7
            );
            candidate_cursor
        }
        other => panic!("unexpected run3: {other:?}"),
    };

    // Incremental pass 3 (limit 2) -> fetches UID 8, has_more = false.
    let run4 = connector
        .fetch_incremental(
            &cfg,
            &cursor3,
            Some(&good_cred),
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 2,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    let cursor4 = match run4 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(!has_more);
            let titles: Vec<_> = entries.iter().map(|e| e.title.as_str()).collect();
            assert_eq!(titles, vec!["News 8"]);
            assert_eq!(
                candidate_cursor.as_email().mailboxes["Newsletters"].last_uid,
                8
            );
            candidate_cursor
        }
        other => panic!("unexpected run4: {other:?}"),
    };

    // Simulate UIDVALIDITY reset on INBOX (100 -> 999) with renumbered UID 10 still keeping same Message-ID.
    {
        let mut g = shared_boxes.lock().unwrap();
        let inbox = g.get_mut("INBOX").unwrap();
        inbox.uid_validity = 999;
        inbox.messages = vec![MockImapMessage {
            uid: 10,
            internal_date: "18-Dec-2026 06:00:00 +0000",
            raw: simple_email("m-501@ex", "a@ex.com", "Inbox 501", "Body 501"),
        }];
    }
    let run5 = connector
        .fetch_incremental(
            &cfg,
            &cursor4,
            Some(&good_cred),
            &SyncFetchOptions {
                is_initial_sync: false,
                batch_limit: 10,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    match run5 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(!has_more);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].external_id, "msgid:m-501@ex");
            let updated_inbox = candidate_cursor.as_email().mailboxes["INBOX"];
            assert_eq!(updated_inbox.uid_validity, 999);
            assert_eq!(updated_inbox.last_uid, 10);
        }
        other => panic!("unexpected run5: {other:?}"),
    }

    // Strict read-only protocol audit on EVERY recorded command sent by the client.
    let cmds = commands.lock().unwrap();
    assert!(cmds.iter().any(|c| c.contains(" ID ")));
    assert!(cmds.iter().any(|c| c.contains(" EXAMINE ")));
    assert!(cmds.iter().any(|c| c.contains("BODY.PEEK[]")));
    for cmd in cmds.iter() {
        let up = cmd.to_ascii_uppercase();
        assert!(!up.contains(" SELECT "), "must never issue SELECT: {cmd}");
        assert!(!up.contains(" STORE "), "must never issue STORE: {cmd}");
        assert!(!up.contains(" EXPUNGE"), "must never issue EXPUNGE: {cmd}");
        assert!(!up.contains(" DELETE "), "must never issue DELETE: {cmd}");
        assert!(!up.contains(" APPEND "), "must never issue APPEND: {cmd}");
    }
}

#[test]
fn plaintext_imap_rejected_for_non_loopback_hosts() {
    let err = EmailImapConfig::from_value(&json!({
        "host": "imap.example.com",
        "port": 143,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
    }))
    .expect_err("must reject plaintext on remote host");
    assert_eq!(err.code(), inflow_domain::ErrorCode::SecurityViolation);
}

#[test]
fn sender_allowlist_and_blocklist_cannot_be_spoofed_via_display_name() {
    let mut rules = SubscriptionFilterRules {
        allowed_senders: vec!["@trusted.com".to_owned(), "alice@partner.org".to_owned()],
        blocked_senders: vec!["@blocked.com".to_owned()],
        ..Default::default()
    };
    rules.normalize_and_validate().unwrap();

    // Legitimate matching addresses pass.
    assert!(rules.matches_entry("Digest", "Body", Some("\"Boss\" <boss@trusted.com>")));
    assert!(rules.matches_entry("Digest", "Body", Some("news@mail.trusted.com")));
    assert!(rules.matches_entry("Digest", "Body", Some("alice@partner.org")));

    // Forged display names, comments, or mixed recipients MUST be rejected.
    for spoof in [
        "\"boss@trusted.com\" <evil@attacker.net>",
        "boss@trusted.com <evil@attacker.net>",
        "\"<boss@trusted.com>\" evil@attacker.net",
        "evil@attacker.net (boss@trusted.com)",
        "\"alice@partner.org\" <spoof@attacker.net>",
        "boss@trusted.com, evil@attacker.net",
    ] {
        assert!(
            !rules.matches_entry("Digest", "Body", Some(spoof)),
            "forged From header `{spoof}` must not pass sender allowlist"
        );
    }

    // Bare domain allowlist pattern also rejects display-name spoofing.
    let mut dom_rules = SubscriptionFilterRules {
        allowed_senders: vec!["trusted.com".to_owned()],
        ..Default::default()
    };
    dom_rules.normalize_and_validate().unwrap();
    assert!(!dom_rules.matches_entry(
        "Digest",
        "Body",
        Some("\"security@trusted.com\" <phish@evil.net>"),
    ));
    assert!(dom_rules.matches_entry("Digest", "Body", Some("Valid <ok@sub.trusted.com>")));

    // Blocklist must also inspect real address only (never false-positive on display name).
    assert!(rules.matches_entry(
        "Digest",
        "Body",
        Some("\"notspam@blocked.com\" <clean@trusted.com>"),
    ));
    assert!(!rules.matches_entry(
        "Digest",
        "Body",
        Some("\"Trusted Boss\" <spam@sub.blocked.com>"),
    ));
}

#[test]
fn initial_sync_commits_uidnext_frontier_so_higher_uid_old_mail_stays_excluded() {
    let mut boxes = BTreeMap::new();
    boxes.insert(
        "INBOX".to_owned(),
        MockMailboxState {
            uid_validity: 300,
            messages: vec![
                // Recent message inside lookback window.
                MockImapMessage {
                    uid: 100,
                    internal_date: "18-Dec-2026 02:00:00 +0000",
                    raw: simple_email("recent-100@ex", "a@ex.com", "Recent 100", "Recent body"),
                },
                // Imported archival email OLDER than lookbackDays, assigned a HIGHER UID than 100!
                MockImapMessage {
                    uid: 101,
                    internal_date: "01-Jan-2024 00:00:00 +0000",
                    raw: simple_email("ancient-101@ex", "a@ex.com", "Ancient 101", "Old body"),
                },
            ],
            ..Default::default()
        },
    );
    let shared_boxes = Arc::new(Mutex::new(boxes));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let boxes_srv = Arc::clone(&shared_boxes);
    let cmds_srv = Arc::clone(&commands);
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let b = Arc::clone(&boxes_srv);
            let c = Arc::clone(&cmds_srv);
            thread::spawn(move || handle_mock_imap_conn(stream, "u@ex.com", "pw", b, c));
        }
    });

    let connector = EmailImapConnector::new(Arc::new(LoopbackPlaintextImapTransport));
    let cfg = json!({
        "host": "127.0.0.1",
        "port": port,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
        "lookbackDays": 7,
    });
    let cred = SubscriptionCredential::ImapPassword {
        username: "u@ex.com".to_owned(),
        password: "pw".to_owned(),
    };

    // Cold-start ingests UID 100 only, yet commits true frontier UIDNEXT - 1 = 101!
    let run1 = connector
        .fetch_incremental(
            &cfg,
            &SyncCursor::default(),
            Some(&cred),
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 30,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    let cursor1 = match run1 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(!has_more);
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].title, "Recent 100");
            assert_eq!(candidate_cursor.as_email().mailboxes["INBOX"].last_uid, 101);
            candidate_cursor
        }
        other => panic!("unexpected run1: {other:?}"),
    };

    // Incremental pass with no new emails MUST NOT pull archival UID 101!
    let run2 = connector
        .fetch_incremental(&cfg, &cursor1, Some(&cred), &SyncFetchOptions::default())
        .unwrap();
    let cursor2 = match run2 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            has_more,
            ..
        } => {
            assert!(!has_more);
            assert!(entries.is_empty());
            assert_eq!(candidate_cursor.as_email().mailboxes["INBOX"].last_uid, 101);
            candidate_cursor
        }
        other => panic!("unexpected run2: {other:?}"),
    };

    // Newly arrived email UID 102 IS fetched on incremental sync.
    {
        let mut g = shared_boxes.lock().unwrap();
        g.get_mut("INBOX").unwrap().messages.push(MockImapMessage {
            uid: 102,
            internal_date: "18-Dec-2026 08:00:00 +0000",
            raw: simple_email("new-102@ex", "a@ex.com", "Brand New 102", "Fresh body"),
        });
    }
    let run3 = connector
        .fetch_incremental(&cfg, &cursor2, Some(&cred), &SyncFetchOptions::default())
        .unwrap();
    match run3 {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            ..
        } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].title, "Brand New 102");
            assert_eq!(candidate_cursor.as_email().mailboxes["INBOX"].last_uid, 102);
        }
        other => panic!("unexpected run3: {other:?}"),
    }
}

#[test]
fn incremental_batch_respects_byte_budget_and_drains_without_dropping_or_duplicating() {
    let big_body = "x".repeat(1_800);
    let mut messages = Vec::new();
    for uid in 1..=5u32 {
        let mid = format!("byte-msg-{uid}@ex");
        let subj = format!("Byte Message {uid}");
        messages.push(MockImapMessage {
            uid,
            internal_date: "18-Dec-2026 02:00:00 +0000",
            raw: simple_email(&mid, "a@ex.com", &subj, &big_body),
        });
    }
    let mut boxes = BTreeMap::new();
    boxes.insert(
        "INBOX".to_owned(),
        MockMailboxState {
            uid_validity: 400,
            messages,
            ..Default::default()
        },
    );
    let shared_boxes = Arc::new(Mutex::new(boxes));
    let commands = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let boxes_srv = Arc::clone(&shared_boxes);
    let cmds_srv = Arc::clone(&commands);
    thread::spawn(move || {
        while let Ok((stream, _)) = listener.accept() {
            let b = Arc::clone(&boxes_srv);
            let c = Arc::clone(&cmds_srv);
            thread::spawn(move || handle_mock_imap_conn(stream, "u@ex.com", "pw", b, c));
        }
    });

    let connector = EmailImapConnector::new(Arc::new(LoopbackPlaintextImapTransport));
    let cfg = json!({
        "host": "127.0.0.1",
        "port": port,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
    });
    let cred = SubscriptionCredential::ImapPassword {
        username: "u@ex.com".to_owned(),
        password: "pw".to_owned(),
    };

    // Start after UID 0 on UIDVALIDITY 400 with tight 3,500-byte batch budget (fits 2 msgs, < UID_FETCH_CHUNK_SIZE=4 -> switches to chunk_len=1).
    let mut cursor = SyncCursor::from_email(&inflow_subscriptions::EmailCursor {
        mailboxes: [(
            "INBOX".to_owned(),
            inflow_subscriptions::EmailMailboxCursor {
                uid_validity: 400,
                last_uid: 0,
            },
        )]
        .into_iter()
        .collect(),
    });

    let mut all_titles = Vec::new();
    for pass in 0..6 {
        let out = connector
            .fetch_incremental(
                &cfg,
                &cursor,
                Some(&cred),
                &SyncFetchOptions {
                    is_initial_sync: false,
                    batch_limit: 50,
                    max_batch_bytes: Some(3_500),
                },
            )
            .unwrap();
        match out {
            FetchBatchOutcome::Entries {
                entries,
                candidate_cursor,
                has_more,
                ..
            } => {
                assert!(
                    entries.len() < 5,
                    "single pass must cap below all 5 large messages; got {}",
                    entries.len()
                );
                all_titles.extend(entries.into_iter().map(|e| e.title));
                cursor = candidate_cursor;
                if !has_more {
                    assert_eq!(cursor.as_email().mailboxes["INBOX"].last_uid, 5);
                    break;
                }
            }
            other => panic!("unexpected pass {pass}: {other:?}"),
        }
    }
    assert_eq!(
        all_titles,
        vec![
            "Byte Message 1",
            "Byte Message 2",
            "Byte Message 3",
            "Byte Message 4",
            "Byte Message 5",
        ]
    );
}

#[test]
fn large_mailbox_search_uses_bounded_uid_windows_and_streaming_search_survives_over_64kb() {
    // Part A: 10,000 UIDs with UIDNEXT present -> windowed `UID SEARCH UID lo:hi` avoids >64 KiB lines & stops early.
    let mut msgs_windowed = Vec::with_capacity(10_000);
    for uid in 1..=10_000u32 {
        let raw = if uid >= 9_995 {
            simple_email(
                &format!("big-{uid}@ex"),
                "a@ex.com",
                &format!("Big {uid}"),
                "Body",
            )
        } else {
            Vec::new()
        };
        msgs_windowed.push(MockImapMessage {
            uid,
            internal_date: "18-Dec-2026 02:00:00 +0000",
            raw,
        });
    }
    let mut boxes_a = BTreeMap::new();
    boxes_a.insert(
        "INBOX".to_owned(),
        MockMailboxState {
            uid_validity: 500,
            messages: msgs_windowed,
            ..Default::default()
        },
    );
    let shared_a = Arc::new(Mutex::new(boxes_a));
    let cmds_a = Arc::new(Mutex::new(Vec::new()));
    let listener_a = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port_a = listener_a.local_addr().unwrap().port();
    let sa = Arc::clone(&shared_a);
    let ca = Arc::clone(&cmds_a);
    thread::spawn(move || {
        while let Ok((stream, _)) = listener_a.accept() {
            let b = Arc::clone(&sa);
            let c = Arc::clone(&ca);
            thread::spawn(move || handle_mock_imap_conn(stream, "u@ex.com", "pw", b, c));
        }
    });

    let connector = EmailImapConnector::new(Arc::new(LoopbackPlaintextImapTransport));
    let cfg_a = json!({
        "host": "127.0.0.1",
        "port": port_a,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
    });
    let cred = SubscriptionCredential::ImapPassword {
        username: "u@ex.com".to_owned(),
        password: "pw".to_owned(),
    };
    let out_a = connector
        .fetch_incremental(
            &cfg_a,
            &SyncCursor::default(),
            Some(&cred),
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 5,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    match out_a {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            ..
        } => {
            let titles: Vec<_> = entries.iter().map(|e| e.title.as_str()).collect();
            assert_eq!(
                titles,
                vec!["Big 9996", "Big 9997", "Big 9998", "Big 9999", "Big 10000"]
            );
            assert_eq!(
                candidate_cursor.as_email().mailboxes["INBOX"].last_uid,
                10_000
            );
        }
        other => panic!("unexpected large mailbox result: {other:?}"),
    }
    let recorded_a = cmds_a.lock().unwrap();
    assert!(
        recorded_a
            .iter()
            .any(|c| c.contains("UID SEARCH UID 8001:10000")),
        "expected backward UID window search, got: {recorded_a:?}"
    );
    assert!(
        !recorded_a.iter().any(|c| c.contains("UID 1:10000")),
        "must stop once cold-start budget reached instead of scanning whole 10k mailbox"
    );

    // Part B: 12,000 UIDs where server omits UIDNEXT & rejects `FETCH * (UID)` -> single `* SEARCH` > 70 KiB streams cleanly!
    let mut msgs_stream = Vec::with_capacity(12_000);
    for uid in 1..=12_000u32 {
        let raw = if uid == 12_000 {
            simple_email("stream-12000@ex", "a@ex.com", "Stream 12000", "Body")
        } else {
            Vec::new()
        };
        msgs_stream.push(MockImapMessage {
            uid,
            internal_date: "18-Dec-2026 02:00:00 +0000",
            raw,
        });
    }
    let mut boxes_b = BTreeMap::new();
    boxes_b.insert(
        "INBOX".to_owned(),
        MockMailboxState {
            uid_validity: 501,
            messages: msgs_stream,
            omit_uid_next: true,
            reject_fetch_star_uid: true,
        },
    );
    let shared_b = Arc::new(Mutex::new(boxes_b));
    let cmds_b = Arc::new(Mutex::new(Vec::new()));
    let listener_b = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port_b = listener_b.local_addr().unwrap().port();
    let sb = Arc::clone(&shared_b);
    let cb = Arc::clone(&cmds_b);
    thread::spawn(move || {
        while let Ok((stream, _)) = listener_b.accept() {
            let b = Arc::clone(&sb);
            let c = Arc::clone(&cb);
            thread::spawn(move || handle_mock_imap_conn(stream, "u@ex.com", "pw", b, c));
        }
    });

    let cfg_b = json!({
        "host": "127.0.0.1",
        "port": port_b,
        "security": "plaintext_local_only",
        "allowPrivateNetwork": true,
    });
    let out_b = connector
        .fetch_incremental(
            &cfg_b,
            &SyncCursor::default(),
            Some(&cred),
            &SyncFetchOptions {
                is_initial_sync: true,
                batch_limit: 1,
                max_batch_bytes: None,
            },
        )
        .unwrap();
    match out_b {
        FetchBatchOutcome::Entries {
            entries,
            candidate_cursor,
            ..
        } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].title, "Stream 12000");
            assert_eq!(
                candidate_cursor.as_email().mailboxes["INBOX"].last_uid,
                12_000
            );
        }
        other => panic!("unexpected streaming search result: {other:?}"),
    }
}
