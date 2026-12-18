//! End-to-end CLI tests for `inflow subscription`.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use inflow_cli::{run_cli_with_io, ExitCode};
use inflow_testkit::TempDataDir;
use serde_json::Value;

struct Outcome {
    code: i32,
    stdout: String,
    stderr: String,
}

impl Outcome {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).unwrap_or_else(|error| {
            panic!(
                "stdout is not JSON ({error}):\nstdout={}\nstderr={}",
                self.stdout, self.stderr
            )
        })
    }

    fn error_json(&self) -> Value {
        serde_json::from_str(&self.stderr).unwrap_or_else(|error| {
            panic!(
                "stderr is not JSON ({error}):\nstdout={}\nstderr={}",
                self.stdout, self.stderr
            )
        })
    }
}

fn run_in_dir_with_stdin(dir: &TempDataDir, args: &[&str], stdin_bytes: &[u8]) -> Outcome {
    let has_lang = args
        .iter()
        .any(|arg| *arg == "--lang" || arg.starts_with("--lang="));
    let mut argv: Vec<OsString> = Vec::new();
    argv.push(OsString::from("--data-dir"));
    argv.push(dir.path().as_os_str().to_os_string());
    if !has_lang {
        argv.push(OsString::from("--lang"));
        argv.push(OsString::from("en"));
    }
    for arg in args {
        argv.push(OsString::from(*arg));
    }

    let mut stdin = Cursor::new(stdin_bytes);
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = run_cli_with_io(argv, &mut stdin, &mut stdout, &mut stderr);
    Outcome {
        code: exit as i32,
        stdout: String::from_utf8(stdout).expect("utf8 stdout"),
        stderr: String::from_utf8(stderr).expect("utf8 stderr"),
    }
}

fn run_in_dir(dir: &TempDataDir, args: &[&str]) -> Outcome {
    run_in_dir_with_stdin(dir, args, b"")
}

struct LoopbackFeedServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl LoopbackFeedServer {
    fn start(expected_bearer: Option<&str>) -> Self {
        Self::start_with_delay(expected_bearer, Duration::ZERO)
    }

    fn start_with_delay(expected_bearer: Option<&str>, delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback listener");
        listener
            .set_nonblocking(true)
            .expect("set listener nonblocking");
        let port = listener.local_addr().expect("local addr").port();
        let base_url = format!("http://127.0.0.1:{port}");
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let expected_auth = expected_bearer.map(|t| format!("authorization: bearer {t}"));
        let site_base = base_url.clone();

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        if !delay.is_zero() {
                            thread::sleep(delay);
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                        let mut reader = BufReader::new(&stream);
                        let mut first_line = String::new();
                        if reader.read_line(&mut first_line).is_err() {
                            continue;
                        }
                        let path = first_line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .to_owned();
                        let mut auth_ok = expected_auth.is_none();
                        loop {
                            let mut line = String::new();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    let trimmed = line.trim();
                                    if trimmed.is_empty() {
                                        break;
                                    }
                                    if let Some(ref want) = expected_auth {
                                        if trimmed.to_ascii_lowercase() == *want {
                                            auth_ok = true;
                                        }
                                    }
                                }
                            }
                        }

                        let (status, content_type, body) = if !auth_ok {
                            (
                                "401 Unauthorized",
                                "text/plain; charset=utf-8",
                                "unauthorized".to_owned(),
                            )
                        } else if path == "/feed.xml" {
                            (
                                "200 OK",
                                "application/rss+xml; charset=utf-8",
                                format!(
                                    r#"<?xml version="1.0" encoding="UTF-8"?>
<rss version="2.0">
  <channel>
    <title>CLI Loopback News</title>
    <link>{site_base}</link>
    <description>Loopback test feed</description>
    <item>
      <guid>cli-item-1</guid>
      <title>First CLI Feed Entry</title>
      <link>{site_base}/posts/1</link>
      <description>Full summary for CLI ingestion testing.</description>
    </item>
  </channel>
</rss>"#
                                ),
                            )
                        } else {
                            (
                                "200 OK",
                                "text/html; charset=utf-8",
                                r#"<!doctype html>
<html>
  <head>
    <title>CLI Site</title>
    <link rel="alternate" type="application/rss+xml" title="CLI Loopback News" href="/feed.xml" />
  </head>
  <body><p>Hello</p></body>
</html>"#
                                    .to_owned(),
                            )
                        };

                        let response = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for LoopbackFeedServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn cli_subscription_crud_opml_secret_stdin_and_bilingual_help() {
    let dir = TempDataDir::new();

    let empty = run_in_dir(&dir, &["subscription", "list"]);
    assert_eq!(empty.code, ExitCode::Ok as i32);
    assert!(empty.stdout.contains("No subscriptions."));

    // `--token-stdin` stores encrypted credential without ever echoing secret in stdout/stderr
    let secret = "cli-stdin-token-9876";
    let added = run_in_dir_with_stdin(
        &dir,
        &[
            "--json",
            "subscription",
            "add",
            "https://example.org/feed.xml",
            "--name",
            "Example Weekly",
            "--security-level",
            "private",
            "--token-stdin",
        ],
        secret.as_bytes(),
    );
    assert_eq!(added.code, ExitCode::Ok as i32, "stderr={}", added.stderr);
    assert!(!added.stdout.contains(secret));
    assert!(!added.stderr.contains(secret));
    let sub_json = added.json();
    assert_eq!(sub_json["ok"], true);
    let sub_id = sub_json["data"]["id"].as_str().expect("sub id").to_owned();
    assert_eq!(sub_json["data"]["securityLevel"], "private");
    assert_eq!(sub_json["data"]["cloudPolicy"], "local_only");
    assert_eq!(sub_json["data"]["credentialConfigured"], true);

    // Combining --token-env and --token-stdin returns validation_error (exit 4)
    let conflict = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add",
            "https://example.org/other.xml",
            "--token-env",
            "INFOWORLD_UNUSED_TEST_VAR",
            "--token-stdin",
        ],
    );
    assert_eq!(conflict.code, ExitCode::Invalid as i32);
    assert_eq!(conflict.error_json()["error"]["code"], "validation_error");

    // Disable (`pause` alias) and enable (`resume` alias)
    let paused = run_in_dir(&dir, &["--json", "subscription", "pause", &sub_id]);
    assert_eq!(paused.code, ExitCode::Ok as i32);
    assert_eq!(paused.json()["data"]["enabled"], false);
    assert_eq!(paused.json()["data"]["status"], "paused");

    let resumed = run_in_dir(&dir, &["--json", "subscription", "resume", &sub_id]);
    assert_eq!(resumed.code, ExitCode::Ok as i32);
    assert_eq!(resumed.json()["data"]["enabled"], true);
    assert_eq!(resumed.json()["data"]["status"], "active");

    // Import OPML via stdin ('-') skipping duplicate + creating one new feed
    let opml = r#"<?xml version="1.0" encoding="UTF-8"?>
<opml version="2.0">
  <body>
    <outline text="Dup" xmlUrl="https://example.org/feed.xml" />
    <outline text="Second Feed" xmlUrl="https://second.example.org/atom.xml" />
  </body>
</opml>"#;
    let imported = run_in_dir_with_stdin(
        &dir,
        &["--json", "subscription", "import-opml", "-"],
        opml.as_bytes(),
    );
    assert_eq!(
        imported.code,
        ExitCode::Ok as i32,
        "stderr={}",
        imported.stderr
    );
    assert_eq!(imported.json()["data"]["createdCount"], 1);
    assert_eq!(imported.json()["data"]["skippedDuplicateCount"], 1);

    // Export OPML to file and stdout
    let opml_out = dir.path().join("exported.opml");
    let exported = run_in_dir(
        &dir,
        &[
            "subscription",
            "export-opml",
            "--output",
            opml_out.to_str().expect("utf8 path"),
        ],
    );
    assert_eq!(
        exported.code,
        ExitCode::Ok as i32,
        "stderr={}",
        exported.stderr
    );
    let written_xml = std::fs::read_to_string(&opml_out).expect("read exported opml");
    assert!(written_xml.contains("https://example.org/feed.xml"));
    assert!(written_xml.contains("https://second.example.org/atom.xml"));

    // Runs history (initially empty)
    let runs = run_in_dir(&dir, &["--json", "subscription", "runs", &sub_id]);
    assert_eq!(runs.code, ExitCode::Ok as i32);
    assert_eq!(runs.json()["data"].as_array().map(Vec::len), Some(0));

    // Remove first subscription
    let removed = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "remove",
            &sub_id,
            "--delete-items",
        ],
    );
    assert_eq!(removed.code, ExitCode::Ok as i32);
    assert_eq!(removed.json()["data"]["id"], sub_id);

    // Bilingual help strings
    let zh_help = run_in_dir(&dir, &["--lang", "zh-CN", "subscription", "--help"]);
    assert_eq!(zh_help.code, ExitCode::Ok as i32);
    assert!(zh_help.stdout.contains("外部订阅"));

    let en_help = run_in_dir(&dir, &["--lang", "en", "subscription", "--help"]);
    assert_eq!(en_help.code, ExitCode::Ok as i32);
    assert!(en_help.stdout.contains("List configured subscriptions"));
}

#[test]
fn cli_subscription_discover_test_sync_and_runs_over_loopback() {
    let dir = TempDataDir::new();
    let token = "loopback-cli-secret";
    let server = LoopbackFeedServer::start(Some(token));

    // Discover feeds on website with Bearer token from stdin
    let discover = run_in_dir_with_stdin(
        &dir,
        &[
            "--json",
            "subscription",
            "discover",
            &server.base_url,
            "--allow-private-network",
            "--token-stdin",
        ],
        token.as_bytes(),
    );
    assert_eq!(
        discover.code,
        ExitCode::Ok as i32,
        "stderr={}",
        discover.stderr
    );
    let discovered = discover.json();
    let feed_url = discovered["data"][0]["feedUrl"]
        .as_str()
        .expect("discovered feed url")
        .to_owned();
    assert!(feed_url.ends_with("/feed.xml"));

    // Test connection directly
    let tested = run_in_dir_with_stdin(
        &dir,
        &[
            "--json",
            "subscription",
            "test",
            &feed_url,
            "--allow-private-network",
            "--token-stdin",
        ],
        token.as_bytes(),
    );
    assert_eq!(tested.code, ExitCode::Ok as i32, "stderr={}", tested.stderr);
    assert_eq!(tested.json()["data"]["ok"], true);
    assert_eq!(tested.json()["data"]["sampleCount"], 1);

    // Add + sync immediately (`add-feed` alias)
    let added = run_in_dir_with_stdin(
        &dir,
        &[
            "--json",
            "subscription",
            "add-feed",
            &feed_url,
            "--allow-private-network",
            "--token-stdin",
        ],
        token.as_bytes(),
    );
    assert_eq!(added.code, ExitCode::Ok as i32, "stderr={}", added.stderr);
    let sub_id = added.json()["data"]["id"]
        .as_str()
        .expect("sub id")
        .to_owned();
    assert_eq!(added.json()["data"]["securityLevel"], "normal");
    assert_eq!(added.json()["data"]["cloudPolicy"], "cloud_allowed");

    // Sync explicitly by ID -> ingests 1 item
    let synced = run_in_dir(&dir, &["--json", "subscription", "sync", &sub_id]);
    assert_eq!(synced.code, ExitCode::Ok as i32, "stderr={}", synced.stderr);
    assert_eq!(synced.json()["data"]["run"]["ingestedCount"], 1);

    // Sync all -> dedupes same item cleanly
    let sync_all = run_in_dir(&dir, &["--json", "subscription", "sync", "--all"]);
    assert_eq!(
        sync_all.code,
        ExitCode::Ok as i32,
        "stderr={}",
        sync_all.stderr
    );
    assert_eq!(sync_all.json()["data"]["failedCount"], 0);

    // Runs shows both runs
    let runs = run_in_dir(&dir, &["--json", "subscription", "runs", &sub_id]);
    assert_eq!(runs.code, ExitCode::Ok as i32);
    assert_eq!(runs.json()["data"].as_array().map(Vec::len), Some(2));
}

#[test]
fn two_cli_processes_syncing_same_subscription_do_not_collide() {
    let dir = TempDataDir::new();
    let server = LoopbackFeedServer::start_with_delay(None, Duration::from_millis(250));
    let feed_url = format!("{}/feed.xml", server.base_url);

    let added = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add",
            &feed_url,
            "--allow-private-network",
        ],
    );
    assert_eq!(added.code, ExitCode::Ok as i32, "stderr={}", added.stderr);
    let sub_id = added.json()["data"]["id"]
        .as_str()
        .expect("sub id")
        .to_owned();

    let spawn_sync = |data_dir: std::path::PathBuf, id: String| {
        std::process::Command::new(env!("CARGO_BIN_EXE_inflow"))
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--lang")
            .arg("en")
            .arg("--json")
            .arg("subscription")
            .arg("sync")
            .arg(id)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .expect("spawn inflow sync")
    };

    let child1 = spawn_sync(dir.path().to_path_buf(), sub_id.clone());
    thread::sleep(Duration::from_millis(60));
    let child2 = spawn_sync(dir.path().to_path_buf(), sub_id.clone());

    let out1 = child1.wait_with_output().expect("wait child1");
    let out2 = child2.wait_with_output().expect("wait child2");

    assert!(
        out1.status.success(),
        "child1 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out1.stdout),
        String::from_utf8_lossy(&out1.stderr)
    );
    assert!(
        out2.status.success(),
        "child2 failed: stdout={} stderr={}",
        String::from_utf8_lossy(&out2.stdout),
        String::from_utf8_lossy(&out2.stderr)
    );

    let j1: Value = serde_json::from_slice(&out1.stdout).expect("child1 json");
    let j2: Value = serde_json::from_slice(&out2.stdout).expect("child2 json");
    let total_ingested = j1["data"]["run"]["ingestedCount"].as_u64().unwrap_or(0)
        + j2["data"]["run"]["ingestedCount"].as_u64().unwrap_or(0);
    assert_eq!(total_ingested, 1, "j1={j1}, j2={j2}");

    let runs = run_in_dir(&dir, &["--json", "subscription", "runs", &sub_id]);
    assert_eq!(runs.code, ExitCode::Ok as i32);
    let run_rows = runs.json()["data"].as_array().expect("runs array").clone();
    assert_eq!(run_rows.len(), 2);
    assert!(run_rows.iter().all(|r| r["status"] == "succeeded"));
}

struct CliMockImapServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CliMockImapServer {
    fn start(expected_user: &'static str, expected_pass: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind loopback IMAP");
        listener
            .set_nonblocking(true)
            .expect("set nonblocking IMAP");
        let port = listener.local_addr().expect("addr").port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let raw_msg = concat!(
            "From: Newsletter Team <news@digest.example>\r\n",
            "To: reader@example.com\r\n",
            "Subject: CLI Email Digest #1\r\n",
            "Date: Fri, 18 Dec 2026 09:00:00 +0000\r\n",
            "Message-ID: <cli-imap-1@digest.example>\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n",
            "\r\n",
            "Hello from loopback IMAP CLI integration test!\r\n",
        )
        .as_bytes()
        .to_vec();

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let raw = raw_msg.clone();
                        thread::spawn(move || {
                            let mut writer = stream.try_clone().expect("clone stream");
                            let mut reader = BufReader::new(stream);
                            let _ =
                                writer.write_all(b"* OK [CAPABILITY IMAP4rev1] CLI IMAP Ready\r\n");
                            let _ = writer.flush();
                            let mut authed = false;
                            let mut examined = false;
                            loop {
                                let mut line = String::new();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {}
                                }
                                let trimmed = line.trim_end_matches(['\r', '\n']);
                                let Some((tag, rest)) = trimmed.split_once(' ') else {
                                    continue;
                                };
                                let upper = rest.to_ascii_uppercase();
                                if upper == "LOGOUT" {
                                    let _ = writer.write_all(
                                        format!("* BYE\r\n{tag} OK LOGOUT\r\n").as_bytes(),
                                    );
                                    let _ = writer.flush();
                                    break;
                                }
                                if upper.starts_with("LOGIN ") {
                                    if rest.contains(expected_user) && rest.contains(expected_pass)
                                    {
                                        authed = true;
                                        let _ = writer
                                            .write_all(format!("{tag} OK LOGIN\r\n").as_bytes());
                                    } else {
                                        let _ = writer.write_all(
                                            format!("{tag} NO auth failed\r\n").as_bytes(),
                                        );
                                    }
                                    let _ = writer.flush();
                                    continue;
                                }
                                if !authed {
                                    let _ = writer.write_all(
                                        format!("{tag} NO authenticate first\r\n").as_bytes(),
                                    );
                                    let _ = writer.flush();
                                    continue;
                                }
                                if upper.starts_with("EXAMINE ") {
                                    examined = true;
                                    let _ = writer.write_all(
                                        format!(
                                            "* 1 EXISTS\r\n* OK [UIDVALIDITY 7001]\r\n* OK [UIDNEXT 2]\r\n{tag} OK EXAMINE\r\n"
                                        )
                                        .as_bytes(),
                                    );
                                    let _ = writer.flush();
                                    continue;
                                }
                                if upper.starts_with("UID SEARCH ") && examined {
                                    let _ = writer.write_all(
                                        format!("* SEARCH 1\r\n{tag} OK SEARCH\r\n").as_bytes(),
                                    );
                                    let _ = writer.flush();
                                    continue;
                                }
                                if upper.starts_with("UID FETCH ") && examined {
                                    let head = format!(
                                        "* 1 FETCH (UID 1 INTERNALDATE \"18-Dec-2026 09:00:00 +0000\" BODY[] {{{}}}\r\n",
                                        raw.len()
                                    );
                                    let _ = writer.write_all(head.as_bytes());
                                    let _ = writer.write_all(&raw);
                                    let _ = writer.write_all(b")\r\n");
                                    let _ =
                                        writer.write_all(format!("{tag} OK FETCH\r\n").as_bytes());
                                    let _ = writer.flush();
                                    continue;
                                }
                                let _ =
                                    writer.write_all(format!("{tag} BAD unknown\r\n").as_bytes());
                                let _ = writer.flush();
                            }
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
            handle: Some(handle),
        }
    }
}

impl Drop for CliMockImapServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[test]
fn cli_subscription_add_email_sync_redacts_secrets_and_shows_bilingual_help() {
    let dir = TempDataDir::new();
    let imap_secret = "cli-app-password-never-echo";
    let imap_server = CliMockImapServer::start("reader@digest.example", imap_secret);
    let port_str = imap_server.port.to_string();

    // 1. Plaintext --password CLI flag must be rejected by clap parser.
    let bad_flag = run_in_dir(
        &dir,
        &[
            "subscription",
            "add-email",
            "--host",
            "127.0.0.1",
            "--username",
            "reader@digest.example",
            "--password",
            imap_secret,
        ],
    );
    assert_eq!(bad_flag.code, ExitCode::Usage as i32);

    // 2. Bilingual help lists add-email.
    let zh_help = run_in_dir(&dir, &["--lang", "zh-CN", "subscription", "--help"]);
    assert_eq!(zh_help.code, ExitCode::Ok as i32);
    assert!(zh_help.stdout.contains("add-email"));
    assert!(zh_help.stdout.contains("只读邮件（IMAP）"));
    let en_help = run_in_dir(&dir, &["--lang", "en", "subscription", "--help"]);
    assert_eq!(en_help.code, ExitCode::Ok as i32);
    assert!(en_help.stdout.contains("add-email"));

    // 3. Add via --password-stdin and --security plaintext_local_only --allow-private-network.
    let added = run_in_dir_with_stdin(
        &dir,
        &[
            "--json",
            "subscription",
            "add-email",
            "--host",
            "127.0.0.1",
            "--port",
            &port_str,
            "--security",
            "plaintext_local_only",
            "--allow-private-network",
            "--username",
            "reader@digest.example",
            "--password-stdin",
            "--mailbox",
            "INBOX",
            "--name",
            "Loopback Digest",
        ],
        format!("{imap_secret}\n").as_bytes(),
    );
    assert_eq!(added.code, ExitCode::Ok as i32, "stderr={}", added.stderr);
    assert!(!added.stdout.contains(imap_secret));
    assert!(!added.stderr.contains(imap_secret));
    let sub = &added.json()["data"];
    let sub_id = sub["id"].as_str().expect("id").to_owned();
    assert_eq!(sub["kind"], "email_imap");
    assert_eq!(sub["pollIntervalSec"], 600);
    assert_eq!(sub["credentialConfigured"], true);
    assert_eq!(sub["securityLevel"], "normal");
    assert_eq!(sub["cloudPolicy"], "cloud_allowed");

    // 4. Text listing prints imap:// endpoint without leaking credentials.
    let listed = run_in_dir(&dir, &["subscription", "list"]);
    assert_eq!(listed.code, ExitCode::Ok as i32);
    assert!(listed
        .stdout
        .contains(&format!("imap://127.0.0.1:{port_str} [INBOX]")));
    assert!(!listed.stdout.contains(imap_secret));

    // 5. Sync against loopback IMAP server ingests email cleanly.
    let synced = run_in_dir(&dir, &["--json", "subscription", "sync", &sub_id]);
    assert_eq!(synced.code, ExitCode::Ok as i32, "stderr={}", synced.stderr);
    assert_eq!(synced.json()["data"]["run"]["ingestedCount"], 1);
    assert!(!synced.stdout.contains(imap_secret));

    // 6. Add via preset + --password-env validates preset resolution cleanly without network.
    let env_key = "INFLOW_TEST_CLI_IMAP_PASS";
    std::env::set_var(env_key, imap_secret);
    let preset_added = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add-email",
            "--preset",
            "163",
            "--username",
            "reader@163.com",
            "--password-env",
            env_key,
            "--disabled",
        ],
    );
    std::env::remove_var(env_key);
    assert_eq!(
        preset_added.code,
        ExitCode::Ok as i32,
        "stderr={}",
        preset_added.stderr
    );
    let pdata = &preset_added.json()["data"];
    assert_eq!(pdata["emailConfig"]["host"], "imap.163.com");
    assert_eq!(pdata["emailConfig"]["sendImapId"], true);
    assert_eq!(pdata["emailConfig"]["presetId"], "163");
    assert!(!preset_added.stdout.contains(imap_secret));
}

#[test]
fn digest_cli_add_list_run_runs_toggle_and_remove_workflow() {
    let dir = TempDataDir::new();
    let server = LoopbackFeedServer::start(None);
    let feed_url = format!("{}/feed.xml", server.base_url);

    // 1. Add and sync a feed subscription so one article exists for digesting.
    let sub_added = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add",
            &feed_url,
            "--name",
            "CLI Compiler Feed",
            "--allow-private-network",
            "--sync-now",
        ],
    );
    assert_eq!(
        sub_added.code,
        ExitCode::Ok as i32,
        "stderr={}",
        sub_added.stderr
    );
    let sub_id = sub_added.json()["data"]["id"]
        .as_str()
        .expect("sub id")
        .to_owned();

    // 2. Privacy invariant: private + cloud_allowed must be rejected before write.
    let bad_digest = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "digest",
            "add",
            "--name",
            "Forbidden Cloud Private Digest",
            "--security-level",
            "private",
            "--cloud-policy",
            "cloud_allowed",
        ],
    );
    assert_eq!(bad_digest.code, ExitCode::Invalid as i32);
    assert_eq!(bad_digest.error_json()["error"]["code"], "validation_error");

    // 3. Create a scoped daily digest.
    let added = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "digest",
            "add",
            "--name",
            "Daily Compiler Brief",
            "--scope",
            "subscriptions",
            "--subscription-id",
            &sub_id,
            "--cadence",
            "daily",
            "--hour",
            "8",
            "--minute",
            "30",
            "--prompt",
            "Highlight compiler diagnostics",
            "--category",
            "Notes",
            "--tag",
            "digest",
        ],
    );
    assert_eq!(added.code, ExitCode::Ok as i32, "stderr={}", added.stderr);
    let digest = &added.json()["data"];
    let digest_id = digest["id"].as_str().expect("digest id").to_owned();
    assert_eq!(digest["scopeKind"], "subscriptions");
    assert_eq!(digest["cadence"], "daily");
    assert_eq!(digest["scheduleHour"], 8);
    assert_eq!(digest["scheduleMinute"], 30);

    // 4. List in Chinese human mode & English JSON mode.
    let listed_zh = run_in_dir(&dir, &["--lang", "zh-CN", "subscription", "digest", "list"]);
    assert_eq!(listed_zh.code, ExitCode::Ok as i32);
    assert!(listed_zh.stdout.contains("Daily Compiler Brief"));
    assert!(listed_zh.stdout.contains("08:30"));

    // 5. Run now and verify local_extractive digest note + provenance citations.
    let run_out = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "digest",
            "run",
            &digest_id,
            "--lookback-hours",
            "24",
        ],
    );
    assert_eq!(
        run_out.code,
        ExitCode::Ok as i32,
        "stderr={}",
        run_out.stderr
    );
    let run_data = &run_out.json()["data"];
    assert_eq!(run_data["run"]["status"], "succeeded");
    assert_eq!(run_data["run"]["generationMode"], "local_extractive");
    assert_eq!(run_data["run"]["citedItemCount"], 1);
    let digest_item_id = run_data["digestItemId"]
        .as_str()
        .expect("digestItemId")
        .to_owned();

    let shown = run_in_dir(&dir, &["--json", "show", &digest_item_id]);
    assert_eq!(shown.code, ExitCode::Ok as i32, "stderr={}", shown.stderr);
    let item_json = &shown.json()["data"];
    assert_eq!(item_json["digestMeta"]["digestId"], digest_id);
    assert_eq!(
        item_json["digestMeta"]["citations"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert!(item_json["content"].as_str().unwrap().contains("- [1] **"));
    assert!(item_json["digestMeta"]["citations"][0]["itemId"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    // 6. Inspect runs, pause/resume, and test skipped_empty behavior.
    let runs_out = run_in_dir(
        &dir,
        &["--json", "subscription", "digest", "runs", &digest_id],
    );
    assert_eq!(runs_out.code, ExitCode::Ok as i32);
    let run_rows = runs_out.json()["data"].as_array().expect("runs").clone();
    assert_eq!(run_rows.len(), 1);
    assert_eq!(run_rows[0]["digestItemId"], digest_item_id);

    let paused = run_in_dir(
        &dir,
        &["--json", "subscription", "digest", "pause", &digest_id],
    );
    assert_eq!(paused.code, ExitCode::Ok as i32);
    assert_eq!(paused.json()["data"]["enabled"], false);

    let resumed = run_in_dir(
        &dir,
        &["--json", "subscription", "digest", "resume", &digest_id],
    );
    assert_eq!(resumed.code, ExitCode::Ok as i32);
    assert_eq!(resumed.json()["data"]["enabled"], true);

    let empty_digest = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "digest",
            "add",
            "--name",
            "Empty Scope Brief",
            "--scope",
            "category",
            "--scope-value",
            "NonExistentCategory",
        ],
    );
    assert_eq!(empty_digest.code, ExitCode::Ok as i32);
    let empty_id = empty_digest.json()["data"]["id"]
        .as_str()
        .expect("empty id")
        .to_owned();
    let empty_run = run_in_dir(
        &dir,
        &["--json", "subscription", "digest", "run", &empty_id],
    );
    assert_eq!(empty_run.code, ExitCode::Ok as i32);
    assert_eq!(empty_run.json()["data"]["run"]["status"], "skipped_empty");
    assert!(empty_run.json()["data"]["digestItemId"].is_null());

    // 7. Delete digest with --delete-generated-items removes digest note but keeps source article.
    let removed = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "digest",
            "remove",
            &digest_id,
            "--delete-generated-items",
        ],
    );
    assert_eq!(
        removed.code,
        ExitCode::Ok as i32,
        "stderr={}",
        removed.stderr
    );
    assert_eq!(removed.json()["data"]["deletedDigestItems"], 1);

    let show_deleted = run_in_dir(&dir, &["--json", "show", &digest_item_id]);
    assert_ne!(show_deleted.code, ExitCode::Ok as i32);

    let listed_items = run_in_dir(&dir, &["--json", "list"]);
    assert_eq!(listed_items.code, ExitCode::Ok as i32);
    let items = listed_items.json()["data"]["items"]
        .as_array()
        .expect("items")
        .clone();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["title"], "First CLI Feed Entry");

    let zh_help = run_in_dir(
        &dir,
        &["--lang", "zh-CN", "subscription", "digest", "--help"],
    );
    assert_eq!(zh_help.code, ExitCode::Ok as i32);
    assert!(zh_help.stdout.contains("新增定期订阅简报计划"));
}

#[test]
fn cli_subscription_webpage_and_local_maildir_lifecycle() {
    let dir = TempDataDir::new();
    let maildir_root = TempDataDir::new();
    std::fs::create_dir_all(maildir_root.path().join("new")).expect("new");
    std::fs::write(maildir_root.path().join("邮件"), b"non-eml unicode file")
        .expect("write unicode file");
    let eml_path = maildir_root.path().join("new").join("cli-1.eml");
    std::fs::write(
        &eml_path,
        b"From: sender@example.com\r\nTo: me@example.com\r\nSubject: CLI Maildir Briefing\r\nDate: Mon, 15 Jan 2026 09:00:00 +0000\r\nMessage-ID: <cli-mail-1@example.com>\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello from CLI local Maildir test.\r\n",
    )
    .expect("write eml");

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind webpage server");
    listener.set_nonblocking(true).expect("nonblocking");
    let port = listener.local_addr().expect("addr").port();
    let web_url = format!("http://127.0.0.1:{port}/status");
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let mut reader = BufReader::new(&stream);
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) if line.trim().is_empty() => break,
                            Ok(_) => {}
                        }
                    }
                    let body = b"<html><head><title>CLI Status Page</title></head><body><main id=\"box\"><p>Everything works in CLI webpage monitor.</p></main></body></html>";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.write_all(body);
                    let _ = stream.flush();
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // 1. Test + add webpage subscription
    let web_test = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "test",
            &web_url,
            "--kind",
            "web_page",
            "--selector",
            "#box",
            "--allow-private-network",
        ],
    );
    assert_eq!(
        web_test.code,
        ExitCode::Ok as i32,
        "stderr={}",
        web_test.stderr
    );
    assert_eq!(web_test.json()["data"]["resolvedKind"], "web_page");
    assert_eq!(web_test.json()["data"]["resolvedTitle"], "CLI Status Page");

    let web_add = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add-webpage",
            &web_url,
            "--name",
            "CLI Web Monitor",
            "--selector",
            "#box",
            "--change-mode",
            "update_in_place",
            "--allow-private-network",
            "--sync-now",
        ],
    );
    assert_eq!(
        web_add.code,
        ExitCode::Ok as i32,
        "stderr={}",
        web_add.stderr
    );
    assert_eq!(web_add.json()["data"]["kind"], "web_page");
    assert_eq!(web_add.json()["data"]["ingestedCount"], 1);

    // 2. Test + add local Maildir subscription
    let mail_path_str = maildir_root.path().to_string_lossy().into_owned();
    let mail_test = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "test",
            &mail_path_str,
            "--kind",
            "local_maildir",
        ],
    );
    assert_eq!(
        mail_test.code,
        ExitCode::Ok as i32,
        "stderr={}",
        mail_test.stderr
    );
    assert_eq!(mail_test.json()["data"]["resolvedKind"], "local_maildir");
    assert_eq!(mail_test.json()["data"]["sampleCount"], 1);

    let mail_add = run_in_dir(
        &dir,
        &[
            "--json",
            "subscription",
            "add-maildir",
            &mail_path_str,
            "--name",
            "CLI Mail Archive",
            "--lookback-days",
            "0",
            "--sync-now",
        ],
    );
    assert_eq!(
        mail_add.code,
        ExitCode::Ok as i32,
        "stderr={}",
        mail_add.stderr
    );
    assert_eq!(mail_add.json()["data"]["kind"], "local_maildir");
    assert_eq!(mail_add.json()["data"]["ingestedCount"], 1);
    assert!(eml_path.exists());

    // 3. Localized help mentions new subcommands
    let zh_help = run_in_dir(&dir, &["--lang", "zh-CN", "subscription", "--help"]);
    assert_eq!(zh_help.code, ExitCode::Ok as i32);
    assert!(zh_help.stdout.contains("add-webpage"));
    assert!(zh_help.stdout.contains("add-maildir"));
    assert!(zh_help.stdout.contains("网页变更监控"));

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}
