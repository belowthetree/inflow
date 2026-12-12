//! Deterministic fixture seeder for the desktop WebView E2E harness (T0.3).
//!
//! The WebView E2E run must start from a known library: the three scenarios in
//! `desktop/e2e/scenarios` assert the category counts, tags and pipeline stages
//! that this example produces. Seeding goes through the `inflow-core` facade only
//! (`IwCore::open` → `save_model_providers` → `capture_text` →
//! `process_jobs`), never through a repository or a hand-written SQL statement.
//!
//! ```text
//! cargo run -p inflow-core --example e2e_seed -- \
//!   --data-dir <temp-dir> --provider-base-url http://127.0.0.1:PORT/v1 --fixture <json>
//! ```
//!
//! The fixture is `{"items":[{"title":"…","text":"…"}]}`. Every item is captured
//! as a note, the provider is the scripted OpenAI-compatible loopback server of
//! the E2E harness, and the whole job queue is drained in one explicit pass.
//!
//! One user-authored memory entry is written after the pipeline: the desktop
//! memory settings section (E2E scenario 08) has no create entry point, so the
//! entry list would otherwise stay empty and「清除行为历史」could not show that
//! user entries survive. The entry is a `candidate` preference with the
//! `retrieve` intent, which is exactly what the section renders as「检索偏好」.
//!
//! The last line on stdout is exactly one JSON object: the item/category/
//! narrative counts plus the per-item category and tags the pipeline actually
//! stored. `desktop/e2e/run.mjs` parses that line, so it can check the real
//! output instead of trusting its own expectations. A stage that did not
//! succeed fails the seed (exit code 1) with the stage id and its recorded
//! reason, so a broken provider can never look like a green E2E run.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use inflow_core::dto::CaptureTextInput;
use inflow_core::{CloudPolicy, IwCore};
use serde::Deserialize;
use serde_json::{json, Value};

/// Stable provider id used by the E2E harness; also the credential slot name.
const PROVIDER_ID: &str = "e2e_fake";
/// Model name the scripted provider accepts (it ignores it and answers by prompt).
const PROVIDER_MODEL: &str = "e2e-fake-classifier";
/// Largest accepted page when the summary is read back.
const SUMMARY_PAGE_LIMIT: u32 = 200;
/// The four built-in pipeline stages the seed insists on seeing.
const REQUIRED_STAGES: [&str; 4] = [
    "semantic_classification",
    "relation_build",
    "narrative_update",
    "semantic_index",
];

/// Title/body of the seeded memory entry; the scenario asserts the body only
/// appears after opening the entry (the list is a display projection).
const MEMORY_TITLE: &str = "E2E 记忆条目：优先检索工作笔记";
/// The body carries the same `E2E` marker so a leak into the list is visible.
const MEMORY_CONTENT: &str =
    "E2E 夹具：用户写下的一条偏好，用于验收记忆分区的条目列表与「清除行为历史」保留用户条目。";

const USAGE: &str = "用法: cargo run -p inflow-core --example e2e_seed -- \
--data-dir <目录> --provider-base-url <URL> --fixture <JSON>";

/// Everything a stage failure needs to explain itself.
type Failure = String;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("e2e_seed: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> std::result::Result<(), Failure> {
    let args = Args::parse(env::args().skip(1))?;
    let data_dir = args.data_dir.clone();
    let fixture = Fixture::read(&args.fixture)?;
    let base_url = normalize_base_url(&args.provider_base_url)?;

    let core = IwCore::open(Some(&data_dir))
        .map_err(|error| format!("无法打开数据目录 {}: {error}", data_dir.display()))?;
    configure_provider(&core, &base_url)?;

    let mut captured = Vec::with_capacity(fixture.items.len());
    for item in &fixture.items {
        let result = core
            .capture_text(CaptureTextInput {
                text: item.text.clone(),
                title: Some(item.title.clone()),
                item_type: None,
                security_level: None,
                // The scripted E2E provider is remote, and the four pipeline
                // stages must actually run, so the seed opts in explicitly;
                // the product default is `local_only`.
                cloud_policy: Some(CloudPolicy::CloudAllowed),
                source_app: Some("e2e_seed".to_owned()),
                metadata: None,
            })
            .map_err(|error| format!("收入《{}》失败: {error}", item.title))?;
        captured.push((result.item.id, result.item.title));
    }

    let processed = core
        .process_jobs(usize::MAX)
        .map_err(|error| format!("处理任务队列失败: {error}"))?;

    verify_pipelines(&core, &captured, &processed)?;
    seed_memory_entry(&core)?;
    let memory_entries = memory_entry_count(&core)?;

    let items = core
        .list(SUMMARY_PAGE_LIMIT, 0)
        .map_err(|error| format!("读取条目失败: {error}"))?;
    let categories = core
        .desktop_list_categories()
        .map_err(|error| format!("读取分类失败: {error}"))?;
    let narratives = core
        .list_narratives(SUMMARY_PAGE_LIMIT, 0)
        .map_err(|error| format!("读取叙事失败: {error}"))?;

    let classifications: Vec<Value> = items
        .iter()
        .map(|item| {
            json!({
                "itemId": item.id,
                "title": item.title,
                "category": item.category,
                "tags": item.tags,
            })
        })
        .collect();

    let summary = json!({
        "dataDir": data_dir.to_string_lossy(),
        "providerBaseUrl": base_url,
        "items": items.len(),
        "categories": categories.len(),
        "narratives": narratives.len(),
        "processedJobs": processed.len(),
        "memoryEntries": memory_entries,
        "classifications": classifications,
    });
    let encoded =
        serde_json::to_string(&summary).map_err(|error| format!("无法编码摘要: {error}"))?;
    println!("{encoded}");
    Ok(())
}

/// Parse `--data-dir`, `--provider-base-url` and `--fixture`.
struct Args {
    data_dir: PathBuf,
    provider_base_url: String,
    fixture: PathBuf,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> std::result::Result<Self, Failure> {
        let mut data_dir: Option<PathBuf> = None;
        let mut provider_base_url: Option<String> = None;
        let mut fixture: Option<PathBuf> = None;
        let mut arguments = raw;
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--data-dir" => {
                    data_dir = Some(PathBuf::from(next_value(&mut arguments, "--data-dir")?))
                }
                "--provider-base-url" => {
                    provider_base_url = Some(next_value(&mut arguments, "--provider-base-url")?)
                }
                "--fixture" => {
                    fixture = Some(PathBuf::from(next_value(&mut arguments, "--fixture")?))
                }
                "-h" | "--help" => {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                other => return Err(format!("未知参数 {other}\n{USAGE}")),
            }
        }
        let data_dir = data_dir.ok_or_else(|| format!("缺少 --data-dir\n{USAGE}"))?;
        let provider_base_url =
            provider_base_url.ok_or_else(|| format!("缺少 --provider-base-url\n{USAGE}"))?;
        let fixture = fixture.ok_or_else(|| format!("缺少 --fixture\n{USAGE}"))?;
        Ok(Self {
            data_dir,
            provider_base_url,
            fixture,
        })
    }
}

fn next_value(
    arguments: &mut impl Iterator<Item = String>,
    flag: &str,
) -> std::result::Result<String, Failure> {
    arguments
        .next()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{flag} 缺少取值"))
}

/// The fixture file: a list of titled notes.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    items: Vec<FixtureItem>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureItem {
    title: String,
    text: String,
}

impl Fixture {
    fn read(path: &Path) -> std::result::Result<Self, Failure> {
        let raw = fs::read_to_string(path)
            .map_err(|error| format!("无法读取夹具 {}: {error}", path.display()))?;
        let fixture: Self = serde_json::from_str(&raw)
            .map_err(|error| format!("夹具 {} 不是合法 JSON: {error}", path.display()))?;
        if fixture.items.is_empty() {
            return Err("夹具至少需要一条 items".to_owned());
        }
        for item in &fixture.items {
            if item.title.trim().is_empty() || item.text.trim().is_empty() {
                return Err("夹具条目的 title 与 text 都不能为空".to_owned());
            }
        }
        Ok(fixture)
    }
}

/// Save the single loopback provider and make it active.
///
/// The provider has an empty `api_key_env`, so it is configured *and* available
/// without a credential; the scripted server ignores the (absent) bearer token.
fn configure_provider(core: &IwCore, base_url: &str) -> std::result::Result<(), Failure> {
    let patch = json!({
        "providers": [{
            "id": PROVIDER_ID,
            "label": "E2E fake provider",
            "kind": "openai_compatible",
            "model": PROVIDER_MODEL,
            "enabled_models": [PROVIDER_MODEL],
            "base_url": base_url,
            "api_key_env": "",
        }],
        "active_provider": PROVIDER_ID,
    });
    core.save_model_providers(&patch)
        .map_err(|error| format!("保存演示 provider 失败: {error}"))?;
    Ok(())
}

/// Trim the URL and require an HTTP(S) scheme.
fn normalize_base_url(raw: &str) -> std::result::Result<String, Failure> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return Err("--provider-base-url 不能为空".to_owned());
    }
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err(format!(
            "--provider-base-url 必须是 HTTP(S) 地址: {trimmed}"
        ));
    }
    Ok(trimmed.to_owned())
}

/// Fail unless every captured item got a succeeded four-stage pipeline run.
///
/// The check reads the same `get_job_details` projection the desktop task
/// center renders, so a stage that skipped (`model_unavailable`,
/// `cloud_policy_denied`) or failed is reported with its recorded reason.
fn verify_pipelines(
    core: &IwCore,
    captured: &[(String, String)],
    processed: &[inflow_core::Job],
) -> std::result::Result<(), Failure> {
    for (item_id, title) in captured {
        let job_id = processed
            .iter()
            .find(|job| {
                job.job_type().as_str() == "process_pipeline"
                    && job.item_id().map(|id| id.to_string()).as_deref() == Some(item_id.as_str())
            })
            .map(|job| job.id().to_string())
            .ok_or_else(|| format!("《{title}》没有流水线任务（process_jobs 未产生）"))?;

        let details = core
            .desktop_job_details(&job_id)
            .map_err(|error| format!("读取《{title}》流水线详情失败: {error}"))?;
        let pipeline = details
            .pipeline
            .ok_or_else(|| format!("《{title}》的流水线投影为空"))?;

        for required in REQUIRED_STAGES {
            let stage = pipeline
                .stages
                .iter()
                .find(|stage| stage.stage_id == required)
                .ok_or_else(|| {
                    format!(
                        "《{title}》缺少工序 {required}（实际: {:?}）",
                        pipeline
                            .stages
                            .iter()
                            .map(|stage| stage.stage_id.as_str())
                            .collect::<Vec<_>>()
                    )
                })?;
            if stage.status != "succeeded" {
                let reason = stage
                    .result
                    .get("reason")
                    .or_else(|| stage.result.get("outcome"))
                    .and_then(Value::as_str)
                    .unwrap_or("未记录原因");
                return Err(format!(
                    "《{title}》工序 {required} 状态为 {}（{reason}）",
                    stage.status
                ));
            }
        }
    }
    Ok(())
}

/// Write the one fixture memory entry the desktop memory section lists.
///
/// The create also asks the durable queue for one bounded memory rebuild; the
/// queue is drained right away so the desktop never starts with a
/// fixture-owned pending job (the task center would otherwise show it mid-run).
fn seed_memory_entry(core: &IwCore) -> std::result::Result<(), Failure> {
    core.memory_upsert(
        "preference",
        MEMORY_TITLE,
        MEMORY_CONTENT,
        Some("retrieve"),
        None,
        None,
        None,
    )
    .map_err(|error| format!("写入记忆条目失败: {error}"))?;
    core.process_jobs(usize::MAX)
        .map_err(|error| format!("处理记忆重建任务失败: {error}"))?;
    Ok(())
}

/// Read the fixture entry count back through the desktop list projection.
fn memory_entry_count(core: &IwCore) -> std::result::Result<usize, Failure> {
    let payload = core
        .memory_find(&json!({ "limit": 20 }))
        .map_err(|error| format!("读取记忆条目失败: {error}"))?;
    payload
        .get("entries")
        .and_then(Value::as_array)
        .map(Vec::len)
        .ok_or_else(|| "memory_find 返回的 payload 不含 entries".to_owned())
}
