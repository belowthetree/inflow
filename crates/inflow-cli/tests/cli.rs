//! End-to-end tests for the clap CLI over the real embedded core.
//!
//! Every invocation gets an isolated temporary data directory and an in-process
//! stdin/stdout/stderr, so no test touches the real user data directory.

use std::ffi::OsString;
use std::io::Cursor;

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

fn has_explicit_lang(argv: &[OsString]) -> bool {
    for arg in argv {
        if let Some(text) = arg.to_str() {
            if text == "--" {
                break;
            }
            if text == "--lang" || text.starts_with("--lang=") {
                return true;
            }
        }
    }
    false
}

fn run_with_stdin(argv: Vec<OsString>, stdin: &[u8]) -> Outcome {
    let effective = if has_explicit_lang(&argv) {
        argv
    } else {
        let mut with_lang = Vec::with_capacity(argv.len() + 2);
        with_lang.push(OsString::from("--lang"));
        with_lang.push(OsString::from("en"));
        with_lang.extend(argv);
        with_lang
    };
    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut input = Cursor::new(stdin.to_vec());
    let code = run_cli_with_io(effective, &mut input, &mut out, &mut err);
    Outcome {
        code: code.as_i32(),
        stdout: String::from_utf8(out).expect("stdout is UTF-8"),
        stderr: String::from_utf8(err).expect("stderr is UTF-8"),
    }
}

fn argv(dir: &TempDataDir, rest: &[&str]) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("--data-dir"),
        dir.path().as_os_str().to_owned(),
    ];
    args.extend(rest.iter().map(OsString::from));
    args
}

fn run(dir: &TempDataDir, rest: &[&str]) -> Outcome {
    run_with_stdin(argv(dir, rest), b"")
}

/// Run with the global flags placed after the leaf command instead of the root.
fn run_leaf_flags(dir: &TempDataDir, rest: &[&str]) -> Outcome {
    let mut args: Vec<OsString> = rest.iter().map(OsString::from).collect();
    args.push(OsString::from("--data-dir"));
    args.push(dir.path().as_os_str().to_owned());
    args.push(OsString::from("--json"));
    run_with_stdin(args, b"")
}

fn capture_text(dir: &TempDataDir, text: &str, title: &str) -> (String, String) {
    let outcome = run(dir, &["--json", "add-text", text, "--title", title]);
    assert_eq!(outcome.code, ExitCode::Ok.as_i32(), "{}", outcome.stderr);
    let data = outcome.json()["data"].clone();
    (
        data["item_id"].as_str().expect("item id").to_owned(),
        data["job_id"].as_str().expect("job id").to_owned(),
    )
}

#[test]
fn help_and_version_exit_zero_without_a_core() {
    let help = run_with_stdin(vec![OsString::from("--help")], b"");
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains("Usage: inflow"), "{}", help.stdout);
    assert!(help.stdout.contains("add-text"));
    assert!(help.stderr.is_empty());

    let version = run_with_stdin(vec![OsString::from("--version")], b"");
    assert_eq!(version.code, 0);
    assert!(version.stdout.contains("inflow"));
}

#[test]
fn the_real_binary_keeps_stdout_stderr_and_exit_codes_stable() {
    let dir = TempDataDir::new();
    let executable = env!("CARGO_BIN_EXE_inflow");
    let data_dir = dir.path().to_string_lossy().into_owned();

    let success = std::process::Command::new(executable)
        .env("INFOWORLD_LANG", "en")
        .args([
            "--data-dir",
            &data_dir,
            "--json",
            "add-text",
            "process level",
        ])
        .output()
        .expect("run the inflow binary");
    assert_eq!(success.status.code(), Some(0));
    assert!(success.stderr.is_empty());
    let payload: Value = serde_json::from_slice(&success.stdout).expect("success stdout is JSON");
    assert_eq!(payload["ok"], true);

    let failure = std::process::Command::new(executable)
        .env("INFOWORLD_LANG", "en")
        .args(["--data-dir", &data_dir, "--json", "show", "not-a-uuid"])
        .output()
        .expect("run the inflow binary");
    assert_eq!(failure.status.code(), Some(ExitCode::Invalid.as_i32()));
    assert!(failure.stdout.is_empty());
    let error: Value = serde_json::from_slice(&failure.stderr).expect("error stderr is JSON");
    assert_eq!(error["error"]["code"], "validation_error");
}

#[test]
fn root_and_leaf_common_flags_are_equivalent() {
    let dir = TempDataDir::new();
    let first = run(
        &dir,
        &["--json", "add-text", "root flags", "--title", "Root"],
    );
    assert_eq!(first.code, 0, "{}", first.stderr);
    assert_eq!(first.json()["data"]["item"]["title"], "Root");

    let second = run_leaf_flags(&dir, &["add-text", "leaf flags"]);
    assert_eq!(second.code, 0, "{}", second.stderr);
    assert_eq!(second.json()["ok"], true);

    // Leaf flags after `list` still open the same data directory.
    let listed = run_leaf_flags(&dir, &["list"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert_eq!(listed.json()["data"]["count"], 2);
}

#[test]
fn add_text_is_pending_until_process_then_search_and_show_see_it() {
    let dir = TempDataDir::new();
    let added = run(
        &dir,
        &[
            "--json",
            "add-text",
            "Hello pending CLI",
            "--title",
            "Pending note",
        ],
    );
    assert_eq!(added.code, 0, "{}", added.stderr);
    let data = added.json()["data"].clone();
    let item_id = data["item_id"].as_str().expect("item id").to_owned();
    let job_id = data["job_id"].as_str().expect("job id").to_owned();
    assert_eq!(data["pending"], true);
    assert_eq!(data["item"]["title"], "Pending note");
    assert!(data["hint"]
        .as_str()
        .expect("pending hint")
        .contains("inflow process"));

    let jobs = run(&dir, &["--json", "jobs"]);
    assert_eq!(jobs.code, 0, "{}", jobs.stderr);
    let jobs_data = jobs.json()["data"].clone();
    assert_eq!(jobs_data["count"], 2);
    let embed = jobs_data["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .find(|job| job["type"] == "embed_document")
        .expect("the embed job is listed");
    assert_eq!(embed["id"], job_id.as_str());
    assert_eq!(embed["status"], "queued");
    assert!(jobs_data["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .any(|job| job["type"] == "process_pipeline" && job["status"] == "queued"));

    let processed = run(&dir, &["--json", "process"]);
    assert_eq!(processed.code, 0, "{}", processed.stderr);
    let processed_data = processed.json()["data"].clone();
    assert!(processed_data["count"].as_u64().unwrap_or(0) >= 2);
    assert!(processed_data["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .all(|job| job["status"] == "succeeded"));

    let searched = run(&dir, &["--json", "search", "Hello"]);
    assert_eq!(searched.code, 0, "{}", searched.stderr);
    let search_data = searched.json()["data"].clone();
    assert_eq!(search_data["count"], 1);
    assert_eq!(search_data["results"][0]["item_id"], item_id.as_str());
    assert_eq!(search_data["degraded"], false);

    let shown = run(&dir, &["--json", "show", &item_id]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    assert_eq!(shown.json()["data"]["title"], "Pending note");
    assert_eq!(shown.json()["data"]["content"], "Hello pending CLI");
}

#[test]
fn cloud_policy_is_settable_on_capture_and_visible_in_list_and_show() {
    let dir = TempDataDir::new();
    let added = run(
        &dir,
        &[
            "--json",
            "add-text",
            "cloud policy body",
            "--title",
            "Cloud policy note",
            "--cloud-policy",
            "cloud_allowed",
        ],
    );
    assert_eq!(added.code, 0, "{}", added.stderr);
    let data = added.json()["data"].clone();
    let item_id = data["item_id"].as_str().expect("item id").to_owned();
    assert_eq!(data["item"]["cloudPolicy"], "cloud_allowed");

    let listed = run(&dir, &["--json", "list"]);
    assert_eq!(listed.code, 0, "{}", listed.stderr);
    assert_eq!(
        listed.json()["data"]["items"][0]["cloudPolicy"],
        "cloud_allowed"
    );

    let shown = run(&dir, &["--json", "show", &item_id]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    assert_eq!(shown.json()["data"]["cloudPolicy"], "cloud_allowed");

    // Normal captures default to cloud_allowed; explicit local_only opts out.
    let default = run(&dir, &["--json", "add-text", "default policy"]);
    assert_eq!(default.code, 0, "{}", default.stderr);
    assert_eq!(
        default.json()["data"]["item"]["cloudPolicy"],
        "cloud_allowed"
    );
    let local = run(
        &dir,
        &[
            "--json",
            "add-text",
            "local policy",
            "--cloud-policy",
            "local_only",
        ],
    );
    assert_eq!(local.code, 0, "{}", local.stderr);
    assert_eq!(local.json()["data"]["item"]["cloudPolicy"], "local_only");

    // An unknown value is a field-scoped input error with exit code 4.
    let invalid = run(
        &dir,
        &["--json", "add-text", "x", "--cloud-policy", "sometimes"],
    );
    assert_eq!(invalid.code, ExitCode::Invalid.as_i32());
    let error = invalid.error_json();
    assert_eq!(error["error"]["code"], "validation_error");
    assert_eq!(error["error"]["details"]["field"], "cloud_policy");
    assert_eq!(
        error["error"]["details"]["allowed"],
        serde_json::json!(["local_only", "cloud_allowed"])
    );
    assert_eq!(
        run(&dir, &["--json", "list"]).json()["data"]["count"],
        3,
        "rejected captures must not be stored"
    );
}

#[test]
fn add_text_reads_stdin_with_a_dash() {
    let dir = TempDataDir::new();
    let outcome = run_with_stdin(
        argv(&dir, &["--json", "add-text", "-"]),
        "stdin body\nsecond line\n".as_bytes(),
    );
    assert_eq!(outcome.code, 0, "{}", outcome.stderr);
    let data = outcome.json()["data"].clone();
    assert_eq!(data["item"]["content"], "stdin body\nsecond line\n");
    assert_eq!(data["item"]["title"], "stdin body");
    assert_eq!(data["pending"], true);
}

#[test]
fn add_file_managed_and_reference_and_add_url() {
    let dir = TempDataDir::new();
    let source = dir.join("sample.txt");
    std::fs::write(&source, "sample body").expect("write the source file");
    let source_text = source.to_string_lossy().into_owned();

    let managed = run(&dir, &["--json", "add", &source_text, "--title", "Managed"]);
    assert_eq!(managed.code, 0, "{}", managed.stderr);
    let managed_data = managed.json()["data"].clone();
    assert_eq!(managed_data["item"]["primaryType"], "document");
    assert_eq!(managed_data["item"]["saveMode"], "managed");
    assert!(managed_data["job_id"].is_string());

    let reference = run(
        &dir,
        &[
            "--json",
            "add",
            &source_text,
            "--mode",
            "reference",
            "--title",
            "Reference",
        ],
    );
    assert_eq!(reference.code, 0, "{}", reference.stderr);
    assert_eq!(reference.json()["data"]["item"]["saveMode"], "reference");

    let url = run(
        &dir,
        &[
            "--json",
            "add-url",
            "https://example.com/docs/page?q=1#section",
            "--title",
            "Example",
        ],
    );
    assert_eq!(url.code, 0, "{}", url.stderr);
    let url_data = url.json()["data"].clone();
    assert_eq!(url_data["item"]["primaryType"], "webpage");
    assert_eq!(url_data["item"]["source"]["kind"], "url");
    assert_eq!(
        url_data["item"]["source"]["location"],
        "https://example.com/docs/page?q=1#section"
    );
    assert_eq!(url_data["job_id"], Value::Null);
    assert_eq!(url_data["pending"], false);
    assert_eq!(url_data["hint"], Value::Null);

    // A URL has no document, but it still enters the semantic pipeline so the
    // rule-based relation stage can classify it; it never enqueues an embedding.
    let jobs = run(&dir, &["--json", "jobs"]);
    let listed = jobs.json()["data"]["jobs"].clone();
    let url_jobs: Vec<&Value> = listed
        .as_array()
        .expect("jobs array")
        .iter()
        .filter(|job| job["item_id"] == url_data["item_id"])
        .collect();
    assert_eq!(url_jobs.len(), 1);
    assert_eq!(url_jobs[0]["type"], "process_pipeline");
}

#[test]
fn capture_input_errors_map_to_the_documented_exit_codes() {
    let dir = TempDataDir::new();
    let missing = run(&dir, &["--json", "add", "does-not-exist.txt"]);
    assert_eq!(missing.code, ExitCode::Invalid.as_i32());
    assert_eq!(missing.error_json()["error"]["code"], "validation_error");

    let bad_url = run(&dir, &["--json", "add-url", "ftp://example.com/x"]);
    assert_eq!(bad_url.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_url.error_json()["error"]["code"], "invalid_url");

    let secret = run(
        &dir,
        &["--json", "add-text", "x", "--security-level", "secret"],
    );
    assert_eq!(secret.code, ExitCode::Denied.as_i32());
    assert_eq!(secret.error_json()["error"]["code"], "secret_not_supported");

    // Text captures now honour the Python flag surface: `--type` changes the
    // primary type and `--source-app` is persisted on the source row (the
    // persistence itself is asserted in the core test).
    let item_type = run(&dir, &["--json", "add-text", "x", "--type", "document"]);
    assert_eq!(item_type.code, 0, "{}", item_type.stderr);
    assert_eq!(item_type.json()["data"]["item"]["primaryType"], "document");
    let source_app = run(&dir, &["--json", "add-text", "x", "--source-app", "shell"]);
    assert_eq!(source_app.code, 0, "{}", source_app.stderr);

    let bad_type = run(&dir, &["--json", "add-text", "x", "--type", "not-a-type"]);
    assert_eq!(bad_type.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_type.error_json()["error"]["code"], "validation_error");
    assert_eq!(
        bad_type.error_json()["error"]["details"]["field"],
        "item_type"
    );
}

#[test]
fn show_and_search_errors_keep_stdout_clean() {
    let dir = TempDataDir::new();
    let bad = run(&dir, &["--json", "show", "not-a-uuid"]);
    assert_eq!(bad.code, ExitCode::Invalid.as_i32());
    assert!(bad.stdout.is_empty(), "{}", bad.stdout);
    let error = bad.error_json();
    assert_eq!(error["ok"], false);
    assert_eq!(error["error"]["code"], "validation_error");
    assert_eq!(error["error"]["operation"], "show");

    let missing_id = "00000000-0000-0000-0000-000000000000";
    let missing = run(&dir, &["--json", "show", missing_id]);
    assert_eq!(missing.code, ExitCode::NotFound.as_i32());
    assert!(missing.stdout.is_empty());
    assert_eq!(missing.error_json()["error"]["code"], "item_not_found");

    let human = run(&dir, &["show", missing_id]);
    assert_eq!(human.code, ExitCode::NotFound.as_i32());
    assert!(human.stdout.is_empty());
    assert!(human.stderr.contains("item_not_found"), "{}", human.stderr);

    let blank = run(&dir, &["--json", "search", "   "]);
    assert_eq!(blank.code, ExitCode::Invalid.as_i32());
    assert_eq!(blank.error_json()["error"]["code"], "invalid_query");

    let bad_limit = run(&dir, &["--json", "list", "--limit", "0"]);
    assert_eq!(bad_limit.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_limit.error_json()["error"]["code"], "validation_error");
}

#[test]
fn usage_errors_and_removed_core_commands_exit_two() {
    let dir = TempDataDir::new();
    let unknown = run(&dir, &["--json", "no-such-command"]);
    assert_eq!(unknown.code, ExitCode::Usage.as_i32());
    assert!(unknown.stdout.is_empty());
    let error = unknown.error_json();
    assert_eq!(error["error"]["code"], "usage_error");
    assert_eq!(error["error"]["details"], serde_json::json!({}));

    let core_status = run(&dir, &["--json", "core", "status"]);
    assert_eq!(core_status.code, ExitCode::Usage.as_i32());

    let mcp_without_stdio = run(&dir, &["mcp", "serve"]);
    assert_eq!(mcp_without_stdio.code, ExitCode::Usage.as_i32());

    // `mcp serve --stdio` owns the process stdio, so the in-process harness
    // cannot drive it; `tests/mcp_stdio.rs` runs the real binary instead. Only
    // the CLI usage error is asserted here.

    // Mutually exclusive memory flags are a usage error before any write.
    let conflict = run(
        &dir,
        &[
            "--json",
            "memory",
            "update-settings",
            "--enable-collection",
            "--disable-collection",
        ],
    );
    assert_eq!(conflict.code, ExitCode::Usage.as_i32());
    assert_eq!(conflict.error_json()["error"]["code"], "usage_error");
}

#[test]
fn human_output_goes_to_stdout_and_errors_to_stderr() {
    let dir = TempDataDir::new();
    let added = run(&dir, &["add-text", "human output"]);
    assert_eq!(added.code, 0);
    assert!(added.stdout.contains("Captured"), "{}", added.stdout);
    assert!(added.stdout.contains("inflow process"));
    assert!(added.stderr.is_empty());

    let listed = run(&dir, &["list"]);
    assert_eq!(listed.code, 0);
    assert!(listed.stdout.contains("TYPE"));
    assert!(listed.stdout.contains("human output"));
    assert!(listed.stderr.is_empty());

    let unknown = run(&dir, &["no-such-command"]);
    assert_eq!(unknown.code, ExitCode::Usage.as_i32());
    assert!(unknown.stdout.is_empty());
    assert!(unknown.stderr.contains("usage_error"));

    let secret = run(&dir, &["add-text", "x", "--security-level", "secret"]);
    assert_eq!(secret.code, ExitCode::Denied.as_i32());
    assert!(secret.stdout.is_empty());
    assert!(secret.stderr.contains("secret_not_supported"));
}

#[test]
fn jobs_cancel_retry_and_filters_round_trip() {
    let dir = TempDataDir::new();
    let source = dir.join("queued.txt");
    std::fs::write(&source, "queued body").expect("write the source file");
    let source_text = source.to_string_lossy().into_owned();
    let added = run(&dir, &["--json", "add", &source_text]);
    assert_eq!(added.code, 0, "{}", added.stderr);
    let data = added.json()["data"].clone();
    let job_id = data["job_id"].as_str().expect("job id").to_owned();
    let item_id = data["item_id"].as_str().expect("item id").to_owned();

    let filtered = run(&dir, &["--json", "jobs", "--item-id", &item_id]);
    assert_eq!(filtered.code, 0, "{}", filtered.stderr);
    assert_eq!(filtered.json()["data"]["count"], 1);
    assert_eq!(
        filtered.json()["data"]["jobs"][0]["item_title"],
        "queued.txt"
    );
    assert_eq!(filtered.json()["data"]["jobs"][0]["item_type"], "document");

    let cancelled = run(&dir, &["--json", "cancel", &job_id]);
    assert_eq!(cancelled.code, 0, "{}", cancelled.stderr);
    assert_eq!(cancelled.json()["data"]["status"], "cancelled");
    assert_eq!(cancelled.json()["data"]["id"], job_id.as_str());

    let retried = run(&dir, &["--json", "retry", &job_id]);
    assert_eq!(retried.code, 0, "{}", retried.stderr);
    assert_eq!(retried.json()["data"]["status"], "queued");

    let human = run(&dir, &["retry", &job_id]);
    assert_eq!(human.code, 0);
    assert!(human.stdout.contains("Queued"));

    let missing = run(
        &dir,
        &["--json", "retry", "00000000-0000-0000-0000-000000000000"],
    );
    assert_eq!(missing.code, ExitCode::NotFound.as_i32());
    assert_eq!(missing.error_json()["error"]["code"], "job_not_found");

    let bad_id = run(&dir, &["--json", "cancel", "not-a-uuid"]);
    assert_eq!(bad_id.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_id.error_json()["error"]["code"], "validation_error");

    let bad_status = run(&dir, &["--json", "jobs", "--status", "nope"]);
    assert_eq!(bad_status.code, ExitCode::Invalid.as_i32());
    assert_eq!(
        bad_status.error_json()["error"]["details"]["field"],
        "status"
    );
}

#[test]
fn index_administration_round_trip() {
    let dir = TempDataDir::new();
    let (item_id, _) = capture_text(&dir, "索引重建正文 uniqueindexword", "索引重建标题");
    assert_eq!(run(&dir, &["--json", "process"]).code, 0);

    let status = run(&dir, &["--json", "index", "status"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    let status_data = status.json()["data"].clone();
    assert_eq!(status_data["active_generation"], 1);
    assert_eq!(status_data["status"], "ready");
    assert_eq!(status_data["document_count"], 1);
    assert!(status_data["chunk_count"].as_u64().unwrap_or(0) >= 1);

    let rebuilt = run(&dir, &["--json", "index", "rebuild"]);
    assert_eq!(rebuilt.code, 0, "{}", rebuilt.stderr);
    let rebuilt_data = rebuilt.json()["data"].clone();
    assert_eq!(rebuilt_data["active_generation"], 2);
    assert_eq!(rebuilt_data["document_count"], 1);

    let vectors = run(&dir, &["--json", "index", "vectors"]);
    assert_eq!(vectors.code, 0, "{}", vectors.stderr);
    assert!(vectors.json()["data"]["generation"].as_u64().unwrap_or(0) >= 1);
    assert!(vectors.json()["data"]["chunk_count"].as_u64().unwrap_or(0) >= 1);
    assert_eq!(vectors.json()["data"]["usable"], true);

    let pending = run(&dir, &["--json", "index", "pending"]);
    assert_eq!(pending.code, 0, "{}", pending.stderr);
    assert_eq!(pending.json()["data"]["embedded_chunks"], 0);
    assert_eq!(
        pending.json()["data"]["pending_items"],
        serde_json::json!([])
    );

    let bad_limit = run(&dir, &["--json", "index", "pending", "--limit", "0"]);
    assert_eq!(bad_limit.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_limit.error_json()["error"]["code"], "validation_error");

    let found = run(&dir, &["--json", "search", "uniqueindexword"]);
    assert_eq!(found.code, 0, "{}", found.stderr);
    assert_eq!(found.json()["data"]["count"], 1);
    assert_eq!(
        found.json()["data"]["results"][0]["item_id"],
        item_id.as_str()
    );

    let human = run(&dir, &["index", "status"]);
    assert_eq!(human.code, 0);
    assert!(human.stdout.contains("Generation:"), "{}", human.stdout);
}

#[test]
fn rag_status_settings_and_configure_round_trip() {
    let dir = TempDataDir::new();
    capture_text(&dir, "配置切换向量维度测试。", "配置");
    assert_eq!(run(&dir, &["--json", "process"]).code, 0);

    let status = run(&dir, &["--json", "rag", "status"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    let status_data = status.json()["data"].clone();
    assert_eq!(status_data["embedding"]["provider"], "local_hashing");
    assert_eq!(status_data["embedding"]["available"], true);
    assert_eq!(status_data["vector_index"]["usable"], true);
    assert!(!status.stdout.to_lowercase().contains("api_key\""));
    assert!(status_data.get("settings").is_some());

    let settings = run(&dir, &["--json", "rag", "settings"]);
    assert_eq!(settings.code, 0, "{}", settings.stderr);
    assert_eq!(settings.json()["data"]["embedding"]["dimensions"], 384);

    let configured = run(
        &dir,
        &[
            "--json",
            "rag",
            "configure",
            "--embedding-dimensions",
            "128",
        ],
    );
    assert_eq!(configured.code, 0, "{}", configured.stderr);
    let configured_data = configured.json()["data"].clone();
    assert_eq!(configured_data["settings"]["embedding"]["dimensions"], 128);
    assert_eq!(configured_data["vector_index"]["dimensions"], 128);
    assert_eq!(configured_data["vector_index"]["usable"], true);

    let device = run(
        &dir,
        &["--json", "rag", "configure", "--embedding-device", "cpu"],
    );
    assert_eq!(device.code, 0, "{}", device.stderr);
    let device_data = device.json()["data"].clone();
    assert_eq!(device_data["settings"]["embedding"]["device"], "cpu");

    let bad_device = run(
        &dir,
        &["--json", "rag", "configure", "--embedding-device", "gpu"],
    );
    assert_eq!(bad_device.code, ExitCode::Usage.as_i32());

    let empty = run(&dir, &["--json", "rag", "configure"]);
    assert_eq!(empty.code, ExitCode::Invalid.as_i32());
    let error = empty.error_json();
    assert_eq!(error["error"]["code"], "validation_error");
    assert_eq!(error["error"]["details"]["field"], "settings");

    let bad_provider = run(
        &dir,
        &["--json", "rag", "configure", "--embedding-provider", "nope"],
    );
    assert_eq!(bad_provider.code, ExitCode::Usage.as_i32());

    let human = run(&dir, &["rag", "status"]);
    assert_eq!(human.code, 0);
    assert!(human.stdout.contains("Embedding:"), "{}", human.stdout);
    assert!(human.stdout.contains("Chunk index:"), "{}", human.stdout);
}

#[test]
fn agent_ask_and_audit_round_trip() {
    let dir = TempDataDir::new();
    capture_text(&dir, "预算需要确认吗？向量检索使用 RRF。", "RAG 方案");
    assert_eq!(run(&dir, &["--json", "process"]).code, 0);

    let asked = run(
        &dir,
        &[
            "--json",
            "agent",
            "ask",
            "预算需要确认吗？",
            "--mode",
            "deterministic",
            "--session-id",
            "cli-session",
        ],
    );
    assert_eq!(asked.code, 0, "{}", asked.stderr);
    let answer = asked.json()["data"].clone();
    assert_eq!(answer["mode"], "deterministic");
    assert_eq!(answer["status"], "answered");
    assert_eq!(answer["steps"], 2);
    let tools: Vec<&str> = answer["tool_trace"]
        .as_array()
        .expect("tool trace")
        .iter()
        .filter_map(|record| record["name"].as_str())
        .collect();
    assert_eq!(tools, vec!["info_search", "info_ask"]);

    let audit = run(
        &dir,
        &["--json", "agent", "audit", "--session-id", "cli-session"],
    );
    assert_eq!(audit.code, 0, "{}", audit.stderr);
    let audit_data = audit.json()["data"].clone();
    assert!(audit_data["count"].as_u64().unwrap_or(0) >= 2);
    let audited: Vec<&str> = audit_data["entries"]
        .as_array()
        .expect("audit entries")
        .iter()
        .filter_map(|entry| entry["tool"].as_str())
        .collect();
    assert!(audited.contains(&"info_search"));
    assert!(audited.contains(&"info_ask"));

    let human = run(&dir, &["agent", "audit"]);
    assert_eq!(human.code, 0);
    assert!(human.stdout.contains("info_search"), "{}", human.stdout);

    // No chat provider is configured in the isolated data directory.
    let llm = run(&dir, &["--json", "agent", "ask", "x", "--mode", "llm"]);
    assert_eq!(llm.code, ExitCode::Failure.as_i32());
    assert_eq!(llm.error_json()["error"]["code"], "llm_unavailable");
}

#[test]
fn memory_settings_aggregates_find_and_read_round_trip() {
    let dir = TempDataDir::new();
    let status = run(&dir, &["--json", "memory", "status"]);
    assert_eq!(status.code, 0, "{}", status.stderr);
    let status_data = status.json()["data"].clone();
    assert_eq!(status_data["counts"]["entries"], 0);
    let coverage_state = status_data["coverage"]["state"]
        .as_str()
        .expect("coverage state");
    assert!(
        ["full", "partial"].contains(&coverage_state),
        "unexpected coverage state {coverage_state}"
    );

    let settings = run(&dir, &["--json", "memory", "settings"]);
    assert_eq!(settings.code, 0, "{}", settings.stderr);
    assert_eq!(settings.json()["data"]["settings_revision"], 1);
    assert_eq!(settings.json()["data"]["defaults"], true);
    assert_eq!(settings.json()["data"]["half_life_days"], 30);

    let updated = run(
        &dir,
        &[
            "--json",
            "memory",
            "update-settings",
            "--enable-collection",
            "--store-query-text",
            "--half-life-days",
            "14",
        ],
    );
    assert_eq!(updated.code, 0, "{}", updated.stderr);
    let updated_data = updated.json()["data"].clone();
    assert_eq!(updated_data["demand_collection_enabled"], true);
    assert_eq!(updated_data["store_query_text"], true);
    assert_eq!(updated_data["half_life_days"], 14);
    assert_eq!(updated_data["settings_revision"], 2);

    let audit = run(&dir, &["--json", "memory", "audit", "--limit", "10"]);
    assert_eq!(audit.code, 0, "{}", audit.stderr);
    assert!(audit.json()["data"]["count"].as_u64().unwrap_or(0) >= 2);

    let overview = run(&dir, &["--json", "memory", "overview", "--live"]);
    assert_eq!(overview.code, 0, "{}", overview.stderr);
    assert_eq!(overview.json()["data"]["read_mode"], "live");

    let overview_snapshot = run(&dir, &["--json", "memory", "overview"]);
    assert_eq!(overview_snapshot.code, 0, "{}", overview_snapshot.stderr);
    assert_eq!(overview_snapshot.json()["data"]["read_mode"], "snapshot");

    let composition = run(&dir, &["--json", "memory", "composition"]);
    assert_eq!(composition.code, 0, "{}", composition.stderr);
    assert_eq!(composition.json()["data"]["dimension"], "primary_type");
    assert_eq!(composition.json()["data"]["audience"], "local");

    let completeness = run(&dir, &["--json", "memory", "completeness"]);
    assert_eq!(completeness.code, 0, "{}", completeness.stderr);
    assert!(completeness.json()["data"]["units"].is_object());

    let demands = run(&dir, &["--json", "memory", "demands"]);
    assert_eq!(demands.code, 0, "{}", demands.stderr);
    assert_eq!(
        demands.json()["data"]["windows"],
        serde_json::json!([7, 30, 90])
    );
    assert_eq!(demands.json()["data"]["count"], 0);

    let empty_patch = run(&dir, &["--json", "memory", "update-settings"]);
    assert_eq!(empty_patch.code, ExitCode::Invalid.as_i32());
    let error = empty_patch.error_json();
    assert_eq!(error["error"]["code"], "validation_error");
    assert_eq!(error["error"]["details"]["field"], "settings");

    let bad_ref = run(&dir, &["--json", "memory", "read", "iwmem1.not-a-real-ref"]);
    assert_eq!(bad_ref.code, ExitCode::Invalid.as_i32());
    assert_eq!(bad_ref.error_json()["error"]["code"], "memory_invalid_ref");

    // Create one entry through the real core facade, then find/read it through
    // the CLI exactly like an external process would.
    let reference = {
        let core = inflow_core::IwCore::open(Some(dir.path())).expect("open the core");
        let created = core
            .memory_upsert(
                "note",
                "Project alpha",
                "Ship the migration next week",
                None,
                None,
                None,
                None,
            )
            .expect("create a memory entry");
        created["entry_id"].as_str().expect("entry id").to_owned()
    };
    let found = run(&dir, &["--json", "memory", "find", "Project alpha"]);
    assert_eq!(found.code, 0, "{}", found.stderr);
    let found_data = found.json()["data"].clone();
    assert_eq!(found_data["count"], 1);
    assert_eq!(found_data["entries"][0]["entry_id"], reference.as_str());
    let reference_ref = found_data["entries"][0]["ref"]
        .as_str()
        .expect("entry ref")
        .to_owned();
    assert!(reference_ref.starts_with("iwmem1."));

    let read = run(&dir, &["--json", "memory", "read", &reference_ref]);
    assert_eq!(read.code, 0, "{}", read.stderr);
    let read_data = read.json()["data"].clone();
    assert_eq!(read_data["content"], "Ship the migration next week");
    assert_eq!(read_data["current"], true);
    assert_eq!(read_data["audience"], "local");

    let human_status = run(&dir, &["memory", "status"]);
    assert_eq!(human_status.code, 0);
    assert!(
        human_status.stdout.contains("Schema:"),
        "{}",
        human_status.stdout
    );
    assert!(human_status.stdout.contains("Collection:  enabled"));

    let human_find = run(&dir, &["memory", "find", "Project alpha"]);
    assert_eq!(human_find.code, 0);
    assert!(
        human_find.stdout.contains(&reference),
        "{}",
        human_find.stdout
    );
}

#[test]
fn memory_clear_behavior_requires_a_token_and_clears_history() {
    let dir = TempDataDir::new();
    // Seed one behaviour event and one user note through the core facade; the
    // CLI itself has no event writer.
    {
        let core = inflow_core::IwCore::open(Some(dir.path())).expect("open the core");
        core.update_memory_settings(&serde_json::json!({"demand_collection_enabled": true}))
            .expect("enable collection");
        core.memory_record_event("cli-clear-action", "search", &[], None, None)
            .expect("record an event");
        core.memory_upsert(
            "note",
            "Kept note",
            "Survives the clear",
            None,
            None,
            None,
            None,
        )
        .expect("create a note");
    }

    // Without --confirm the command only issues the one-time token.
    let issued = run(&dir, &["--json", "memory", "clear-behavior"]);
    assert_eq!(issued.code, ExitCode::Ok.as_i32(), "{}", issued.stderr);
    let issued_data = issued.json()["data"].clone();
    assert_eq!(issued_data["operation"], "memory_clear_behavior_history");
    assert_eq!(issued_data["target_kind"], "memory_scope");
    let token = issued_data["confirmation_token"]
        .as_str()
        .expect("token")
        .to_owned();
    assert_eq!(token.len(), 64);
    assert!(issued_data["expires_at"].as_str().is_some());

    // The human-readable form prints the token and the confirmation hint.
    let human = run(&dir, &["memory", "clear-behavior"]);
    assert_eq!(human.code, ExitCode::Ok.as_i32(), "{}", human.stderr);
    assert!(human.stdout.contains("Confirmation token:"));
    assert!(human.stdout.contains("--confirm"));

    // A wrong token is the existing confirmation refusal (exit code 5) and
    // deletes nothing.
    let bad = "f".repeat(64);
    let rejected = run(
        &dir,
        &["--json", "memory", "clear-behavior", "--confirm", &bad],
    );
    assert_eq!(
        rejected.code,
        ExitCode::Denied.as_i32(),
        "{}",
        rejected.stderr
    );
    assert_eq!(
        rejected.error_json()["error"]["code"],
        "memory_confirmation_required"
    );
    let status = run(&dir, &["--json", "memory", "status"]);
    assert_eq!(
        status.json()["data"]["counts"]["events"],
        serde_json::json!(1)
    );

    // The valid token clears the event history and keeps the user note.
    let cleared = run(
        &dir,
        &["--json", "memory", "clear-behavior", "--confirm", &token],
    );
    assert_eq!(cleared.code, ExitCode::Ok.as_i32(), "{}", cleared.stderr);
    let data = cleared.json()["data"].clone();
    assert_eq!(
        data["cleared"],
        serde_json::json!({"events": 1, "derived_demands": 0})
    );
    assert_eq!(data["kept_entries"], serde_json::json!(1));
    let status = run(&dir, &["--json", "memory", "status"]);
    assert_eq!(
        status.json()["data"]["counts"]["events"],
        serde_json::json!(0)
    );
    assert_eq!(
        status.json()["data"]["counts"]["entries"],
        serde_json::json!(1)
    );

    // The consumed token cannot be replayed.
    let replay = run(
        &dir,
        &["--json", "memory", "clear-behavior", "--confirm", &token],
    );
    assert_eq!(replay.code, ExitCode::Denied.as_i32());
    assert_eq!(
        replay.error_json()["error"]["code"],
        "memory_confirmation_required"
    );

    // Human-readable clear output.
    let second = run(&dir, &["--json", "memory", "clear-behavior"]);
    let second_token = second.json()["data"]["confirmation_token"]
        .as_str()
        .expect("token")
        .to_owned();
    let human_cleared = run(
        &dir,
        &["memory", "clear-behavior", "--confirm", &second_token],
    );
    assert_eq!(
        human_cleared.code,
        ExitCode::Ok.as_i32(),
        "{}",
        human_cleared.stderr
    );
    assert!(
        human_cleared.stdout.contains("Behaviour history cleared:"),
        "{}",
        human_cleared.stdout
    );
    assert!(human_cleared.stdout.contains("events=0"));
}

#[test]
fn show_include_deleted_and_list_filters_work_through_the_core() {
    let dir = TempDataDir::new();
    let note_id = capture_text(&dir, "普通笔记正文", "普通笔记").0;
    let document = run(
        &dir,
        &[
            "--json",
            "add-text",
            "文档正文",
            "--title",
            "文档",
            "--type",
            "document",
            "--security-level",
            "private",
        ],
    );
    assert_eq!(document.code, 0, "{}", document.stderr);
    let document_data = document.json()["data"].clone();
    let document_id = document_data["item_id"]
        .as_str()
        .expect("document id")
        .to_owned();
    assert_eq!(document_data["item"]["primaryType"], "document");
    assert_eq!(document_data["item"]["securityLevel"], "private");

    let doomed_id = capture_text(&dir, "待删除正文", "待删除").0;
    let micros = chrono::Utc::now().timestamp_micros();
    let mark_deleted = format!(
        "UPDATE items SET deleted_at = {micros}, updated_at = {micros} WHERE id = '{doomed_id}'"
    );
    let db = inflow_storage::Db::open(dir.join("infoworld.db")).expect("open a storage handle");
    db.write(|transaction| {
        transaction
            .execute(&mark_deleted, [])
            .expect("mark the item soft-deleted");
        Ok(())
    })
    .expect("write the deleted marker");
    drop(db);

    let visible = run(&dir, &["--json", "list"]);
    assert_eq!(visible.code, 0, "{}", visible.stderr);
    assert_eq!(visible.json()["data"]["count"], 2);

    let typed = run(&dir, &["--json", "list", "--type", "document"]);
    assert_eq!(typed.code, 0, "{}", typed.stderr);
    assert_eq!(typed.json()["data"]["count"], 1);
    assert_eq!(typed.json()["data"]["items"][0]["id"], document_id.as_str());

    let private = run(&dir, &["--json", "list", "--security-level", "private"]);
    assert_eq!(private.code, 0, "{}", private.stderr);
    assert_eq!(private.json()["data"]["count"], 1);
    assert_eq!(
        private.json()["data"]["items"][0]["id"],
        document_id.as_str()
    );

    let all = run(&dir, &["--json", "list", "--include-deleted"]);
    assert_eq!(all.code, 0, "{}", all.stderr);
    assert_eq!(all.json()["data"]["count"], 3);
    assert_eq!(all.json()["data"]["include_deleted"], true);
    let deleted = all.json()["data"]["items"]
        .as_array()
        .expect("items array")
        .iter()
        .find(|item| item["id"] == doomed_id.as_str())
        .expect("deleted item listed")
        .clone();
    assert!(deleted["deletedAt"].is_string());

    let hidden = run(&dir, &["--json", "show", &doomed_id]);
    assert_eq!(hidden.code, ExitCode::NotFound.as_i32());
    assert_eq!(hidden.error_json()["error"]["code"], "item_not_found");

    let shown = run(&dir, &["--json", "show", &doomed_id, "--include-deleted"]);
    assert_eq!(shown.code, 0, "{}", shown.stderr);
    assert!(shown.json()["data"]["deletedAt"].is_string());

    let live = run(&dir, &["--json", "show", &note_id]);
    assert_eq!(live.code, 0, "{}", live.stderr);
    assert!(live.json()["data"]["deletedAt"].is_null());

    let human = run(&dir, &["list", "--include-deleted"]);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(human.stdout.contains("[deleted]"), "{}", human.stdout);

    let bad_type = run(&dir, &["--json", "list", "--type", "not-a-type"]);
    assert_eq!(bad_type.code, ExitCode::Invalid.as_i32());
    assert_eq!(
        bad_type.error_json()["error"]["details"]["field"],
        "item_type"
    );
    let bad_security = run(&dir, &["--json", "list", "--security-level", "not-a-level"]);
    assert_eq!(bad_security.code, ExitCode::Invalid.as_i32());
    assert_eq!(
        bad_security.error_json()["error"]["details"]["field"],
        "security_level"
    );
}

#[test]
fn negative_numeric_arguments_are_input_errors_not_usage_errors() {
    let dir = TempDataDir::new();
    for argv in [
        vec!["--json", "list", "--limit", "-1"],
        vec!["--json", "list", "--offset", "-1"],
        vec!["--json", "search", "q", "--limit", "-1"],
        vec!["--json", "jobs", "--limit", "-1"],
        vec!["--json", "jobs", "--offset", "-1"],
        vec!["--json", "process", "--max-jobs", "-1"],
        vec!["--json", "agent", "ask", "q", "--limit", "-1"],
        vec!["--json", "agent", "audit", "--limit", "-1"],
        vec!["--json", "index", "pending", "--limit", "-1"],
        vec!["--json", "memory", "completeness", "--limit", "-1"],
        vec!["--json", "memory", "demands", "--limit", "-1"],
        vec!["--json", "memory", "find", "q", "--limit", "-1"],
        vec!["--json", "memory", "read", "iwmem1.x", "--offset", "-1"],
        vec!["--json", "memory", "audit", "--limit", "-1"],
    ] {
        let outcome = run(&dir, &argv);
        assert_eq!(
            outcome.code,
            ExitCode::Invalid.as_i32(),
            "{argv:?} -> {}",
            outcome.stderr
        );
        assert_eq!(
            outcome.error_json()["error"]["code"],
            "validation_error",
            "{argv:?}"
        );
    }
}

#[test]
fn unicode_text_round_trips_through_json() {
    let dir = TempDataDir::new();
    let text = "标题 \"quoted\" \\backslash\\ 🚀\n第二行";
    let added = run(&dir, &["--json", "add-text", text]);
    assert_eq!(added.code, 0, "{}", added.stderr);
    assert!(added.json()["data"]["item"]["title"]
        .as_str()
        .expect("title")
        .starts_with("标题"));

    let searched = run(&dir, &["--json", "search", "标题"]);
    assert_eq!(searched.code, 0, "{}", searched.stderr);
    assert_eq!(searched.json()["data"]["count"], 1);
}

// ----------------------------------------------------------------------
// whisper model acquisition
// ----------------------------------------------------------------------

fn write_file(dir: &TempDataDir, name: &str, bytes: &[u8]) -> String {
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write a model fixture");
    path.to_string_lossy().into_owned()
}

#[test]
fn models_list_and_status_are_read_only_and_path_free() {
    let dir = TempDataDir::new();
    let listing = run(&dir, &["--json", "models", "list"]);
    assert_eq!(listing.code, ExitCode::Ok.as_i32(), "{}", listing.stderr);
    let profiles = listing.json()["data"]
        .as_array()
        .expect("the catalog is an array")
        .clone();
    assert_eq!(profiles.len(), 7);
    let ids: Vec<&str> = profiles
        .iter()
        .filter_map(|profile| profile["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "tiny",
            "base",
            "small",
            "medium",
            "large-v3",
            "large-v3-turbo",
            "large-v3-turbo-q5_0"
        ]
    );
    assert_eq!(profiles[0]["fileName"], "ggml-tiny.bin");
    assert!(profiles[0]["sizeBytes"].is_u64());
    assert!(
        profiles[0].get("url").is_none() && profiles[0].get("sha1").is_none(),
        "the read-only catalog must not expose URLs or checksums"
    );
    assert!(
        !listing.stdout.contains("infoworld-test-"),
        "the catalog output must not carry the data directory"
    );

    let status = run(&dir, &["--json", "models", "status"]);
    assert_eq!(status.code, ExitCode::Ok.as_i32(), "{}", status.stderr);
    let data = status.json()["data"].clone();
    assert_eq!(data["configured"], false);
    assert_eq!(data["available"], false);
    assert!(data["model"].is_null());
    assert_eq!(data["profiles"].as_array().map(Vec::len), Some(7));
    assert!(data["engine"].is_string());
    assert!(!status.stdout.contains("infoworld-test-"));

    let human = run(&dir, &["models", "list"]);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(human.stdout.contains("tiny"));
    assert!(human.stdout.contains("ggml-small.bin"));
    let human_status = run(&dir, &["models", "status"]);
    assert_eq!(human_status.code, 0, "{}", human_status.stderr);
    assert!(human_status.stdout.contains("ASR engine:"));
    assert!(human_status.stdout.contains("catalog: 7 fixed profile(s)"));
}

#[test]
fn models_use_validates_and_persists_the_selected_path() {
    let dir = TempDataDir::new();
    let bytes = b"ggml-cli-selected-model";
    let path = write_file(&dir, "cli-model.bin", bytes);
    let used = run(&dir, &["--json", "models", "use", &path]);
    assert_eq!(used.code, ExitCode::Ok.as_i32(), "{}", used.stderr);
    let data = used.json()["data"].clone();
    assert_eq!(data["configured"], true);
    assert_eq!(data["model"]["name"], "cli-model.bin");
    assert_eq!(data["model"]["origin"], "custom");
    assert_eq!(
        data["model"]["sizeBytes"].as_u64(),
        Some(bytes.len() as u64)
    );
    assert!(!used.stdout.contains("infoworld-test-"));

    let status = run(&dir, &["--json", "models", "status"]);
    assert_eq!(status.json()["data"]["model"]["name"], "cli-model.bin");
    assert_eq!(status.json()["data"]["configured"], true);

    let missing = dir.join("missing-model.bin");
    let missing_text = missing.to_string_lossy().into_owned();
    let rejected = run(&dir, &["--json", "models", "use", &missing_text]);
    assert_eq!(rejected.code, ExitCode::Invalid.as_i32());
    assert_eq!(rejected.error_json()["error"]["code"], "validation_error");
    assert_eq!(rejected.error_json()["error"]["details"]["field"], "path");
    assert!(!rejected.stderr.contains("missing-model.bin"));
    assert!(!rejected.stderr.contains("infoworld-test-"));
}

#[test]
fn models_import_copies_ggml_files_into_the_managed_directory() {
    let dir = TempDataDir::new();
    let bytes = b"ggml-cli-imported-model-payload";
    let source = write_file(&dir, "cli-import.bin", bytes);
    let imported = run(&dir, &["--json", "models", "import", &source]);
    assert_eq!(imported.code, ExitCode::Ok.as_i32(), "{}", imported.stderr);
    let data = imported.json()["data"].clone();
    assert_eq!(data["configured"], true);
    assert_eq!(data["model"]["name"], "cli-import.bin");
    assert_eq!(data["model"]["origin"], "managed");
    assert_eq!(
        data["model"]["sizeBytes"].as_u64(),
        Some(bytes.len() as u64)
    );
    let managed = dir.join("models").join("whisper").join("cli-import.bin");
    assert_eq!(
        std::fs::read(&managed).expect("read the managed copy"),
        bytes
    );
    assert_eq!(
        std::fs::read(&source).expect("the source file is only read"),
        bytes
    );

    let not_ggml = write_file(&dir, "not-ggml.bin", b"plain text, not a model");
    let rejected = run(&dir, &["--json", "models", "import", &not_ggml]);
    assert_eq!(rejected.code, ExitCode::Invalid.as_i32());
    assert_eq!(rejected.error_json()["error"]["code"], "validation_error");
    assert_eq!(rejected.error_json()["error"]["details"]["field"], "path");
    assert!(!rejected
        .stderr
        .contains(&dir.path().to_string_lossy().into_owned()));
}

#[test]
fn models_download_rejects_unknown_profiles_without_network_access() {
    let dir = TempDataDir::new();
    let rejected = run(&dir, &["--json", "models", "download", "not-a-profile"]);
    assert_eq!(rejected.code, ExitCode::Invalid.as_i32());
    assert_eq!(rejected.error_json()["error"]["code"], "validation_error");
    assert_eq!(
        rejected.error_json()["error"]["details"]["field"],
        "profile"
    );
    assert!(rejected.stdout.is_empty());
    assert!(
        !rejected.stderr.contains("https"),
        "an unknown profile must fail before any URL is selected"
    );
}

#[test]
fn entities_search_ranks_pipeline_entities_and_validates_arguments() {
    let dir = TempDataDir::new();
    let (item_id, _) = capture_text(&dir, "预算复盘与成本控制的虚构正文。", "预算复盘");

    // Give the note a category and a tag through the facade, then let the
    // pipeline write the entity vectors. The default local hashing embedder is
    // always available, so no model provider is needed.
    {
        let core = inflow_core::IwCore::open(Some(dir.path())).expect("open the core");
        let mut patch = serde_json::Map::new();
        patch.insert("category".to_owned(), serde_json::json!("预算管理"));
        patch.insert("tags".to_owned(), serde_json::json!(["成本控制"]));
        core.update_item(&item_id, 1, &patch)
            .expect("categorize the note");
        core.process_jobs(usize::MAX).expect("worker pass");
    }

    let found = run(
        &dir,
        &[
            "--json", "entities", "search", "--query", "预算", "--kind", "category",
        ],
    );
    assert_eq!(found.code, ExitCode::Ok.as_i32(), "{}", found.stderr);
    let data = found.json()["data"].clone();
    assert_eq!(data["query"], "预算");
    assert_eq!(data["kind"], "category");
    assert_eq!(data["total"], 1);
    let hits = data["hits"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "one live category: {hits:?}");
    assert_eq!(hits[0]["kind"], "category");
    assert_eq!(hits[0]["key"], "预算管理");
    assert_eq!(hits[0]["title"], "预算管理");
    assert!(hits[0]["summary"].is_null());
    assert_eq!(hits[0]["item_count"], 1);
    let score = hits[0]["score"].as_f64().expect("score");
    assert!(score.is_finite());

    // The kind is case-insensitive and the tag vectors are ranked too.
    let tags = run(
        &dir,
        &[
            "--json", "entities", "search", "--query", "成本", "--kind", "TAG", "--limit", "5",
        ],
    );
    assert_eq!(tags.code, ExitCode::Ok.as_i32(), "{}", tags.stderr);
    let tags_data = tags.json()["data"].clone();
    assert_eq!(tags_data["kind"], "tag");
    assert_eq!(tags_data["hits"][0]["key"], "成本控制");
    assert_eq!(tags_data["hits"][0]["item_count"], 1);

    // A kind with no vectors is an empty page, and the human rendering says so.
    let empty = run(
        &dir,
        &[
            "--json",
            "entities",
            "search",
            "--query",
            "预算",
            "--kind",
            "narrative",
        ],
    );
    assert_eq!(empty.code, ExitCode::Ok.as_i32(), "{}", empty.stderr);
    let empty_data = empty.json()["data"].clone();
    assert_eq!(empty_data["total"], 0);
    assert_eq!(empty_data["hits"], serde_json::json!([]));

    let human = run(
        &dir,
        &[
            "entities",
            "search",
            "--query",
            "预算",
            "--kind",
            "narrative",
        ],
    );
    assert_eq!(human.code, ExitCode::Ok.as_i32());
    assert_eq!(human.stdout.trim(), "No entities.");

    let human_hit = run(
        &dir,
        &[
            "entities", "search", "--query", "预算", "--kind", "category",
        ],
    );
    assert_eq!(human_hit.code, ExitCode::Ok.as_i32());
    let line = human_hit
        .stdout
        .lines()
        .next()
        .unwrap_or_default()
        .to_owned();
    assert!(
        line.contains("category") && line.contains("预算管理 (1)"),
        "unexpected human line: {line}"
    );

    // Errors keep the documented exit codes and the failure envelope.
    let bad_kind = run(
        &dir,
        &[
            "--json", "entities", "search", "--query", "预算", "--kind", "item",
        ],
    );
    assert_eq!(bad_kind.code, ExitCode::Invalid.as_i32());
    let bad_kind_error = bad_kind.error_json();
    assert_eq!(bad_kind_error["error"]["code"], "validation_error");
    assert_eq!(bad_kind_error["error"]["details"]["field"], "kind");
    assert_eq!(bad_kind_error["error"]["operation"], "entities search");
    assert!(bad_kind.stdout.is_empty());

    for limit in ["0", "21"] {
        let bad_limit = run(
            &dir,
            &[
                "--json", "entities", "search", "--query", "预算", "--kind", "category", "--limit",
                limit,
            ],
        );
        assert_eq!(bad_limit.code, ExitCode::Invalid.as_i32(), "{limit}");
        let error = bad_limit.error_json();
        assert_eq!(error["error"]["code"], "validation_error");
        assert_eq!(error["error"]["details"]["field"], "limit");
        assert_eq!(error["error"]["details"]["max"], 20);
    }

    let blank = run(
        &dir,
        &[
            "--json", "entities", "search", "--query", "   ", "--kind", "category",
        ],
    );
    assert_eq!(blank.code, ExitCode::Invalid.as_i32());
    assert_eq!(blank.error_json()["error"]["code"], "invalid_query");
    assert!(blank.stdout.is_empty());
}

#[test]
fn cli_locale_flag_env_help_and_invalid_value() {
    let dir = TempDataDir::new();

    let empty_zh = run(&dir, &["--lang", "zh-CN", "list"]);
    assert_eq!(empty_zh.code, 0, "{}", empty_zh.stderr);
    assert!(
        empty_zh.stdout.contains("暂无条目。"),
        "{}",
        empty_zh.stdout
    );

    let empty_en = run(&dir, &["--lang", "en", "list"]);
    assert_eq!(empty_en.code, 0, "{}", empty_en.stderr);
    assert!(empty_en.stdout.contains("No items."), "{}", empty_en.stdout);

    let add_zh = run(&dir, &["--lang", "zh-CN", "add-text", "中文内容"]);
    assert_eq!(add_zh.code, 0, "{}", add_zh.stderr);
    assert!(add_zh.stdout.contains("已收入"), "{}", add_zh.stdout);
    assert!(
        add_zh.stdout.contains("inflow process"),
        "{}",
        add_zh.stdout
    );

    let add_json_en = run(
        &dir,
        &["--lang", "en", "--json", "add-text", "english body"],
    );
    assert_eq!(add_json_en.code, 0, "{}", add_json_en.stderr);
    let hint_en = add_json_en.json()["data"]["hint"]
        .as_str()
        .expect("en hint")
        .to_owned();
    assert!(hint_en.contains("Task saved"), "{hint_en}");
    assert!(hint_en.contains("inflow process"), "{hint_en}");

    let add_json_zh = run(&dir, &["--lang=zh-CN", "--json", "add-text", "第二条中文"]);
    assert_eq!(add_json_zh.code, 0, "{}", add_json_zh.stderr);
    let hint_zh = add_json_zh.json()["data"]["hint"]
        .as_str()
        .expect("zh hint")
        .to_owned();
    assert!(hint_zh.contains("任务已保存"), "{hint_zh}");
    assert!(hint_zh.contains("inflow process"), "{hint_zh}");

    let help_zh = run_with_stdin(
        vec![
            OsString::from("--lang"),
            OsString::from("zh-CN"),
            OsString::from("--help"),
        ],
        b"",
    );
    assert_eq!(help_zh.code, 0);
    assert!(help_zh.stdout.contains("本地优先"), "{}", help_zh.stdout);

    let help_en = run_with_stdin(
        vec![
            OsString::from("--lang"),
            OsString::from("en"),
            OsString::from("--help"),
        ],
        b"",
    );
    assert_eq!(help_en.code, 0);
    assert!(help_en.stdout.contains("Local-first"), "{}", help_en.stdout);

    let invalid = run(&dir, &["--lang", "fr-FR", "list"]);
    assert_eq!(invalid.code, ExitCode::Usage.as_i32());
    assert!(invalid.stderr.contains("usage_error"), "{}", invalid.stderr);
    assert!(
        invalid.stderr.contains("system, zh-CN, en"),
        "{}",
        invalid.stderr
    );

    let executable = env!("CARGO_BIN_EXE_inflow");
    let empty_dir = TempDataDir::new();
    let data_dir = empty_dir.path().to_string_lossy().into_owned();
    let env_zh = std::process::Command::new(executable)
        .env("INFOWORLD_LANG", "zh-CN")
        .args(["--data-dir", &data_dir, "list"])
        .output()
        .expect("run inflow with INFOWORLD_LANG");
    assert_eq!(env_zh.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&env_zh.stdout).contains("暂无条目。"));

    let override_en = std::process::Command::new(executable)
        .env("INFOWORLD_LANG", "zh-CN")
        .args(["--data-dir", &data_dir, "--lang", "en", "list"])
        .output()
        .expect("run inflow with --lang override");
    assert_eq!(override_en.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&override_en.stdout).contains("No items."));
}
