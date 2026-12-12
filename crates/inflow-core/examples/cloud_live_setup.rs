//! Prepare an isolated, real-cloud CLI/MCP acceptance vault.
//!
//! The source vault is never opened directly. Its database and encrypted
//! credential file are copied to an explicit scratch clone, and only that clone
//! is opened through `IwCore`. Non-secret provider settings and the encrypted
//! `secrets.json` are then copied to a fresh target vault containing no user
//! items. An optional synthetic folder is captured but **not processed**: the
//! caller must run the real `inflow process` CLI so model calls are exercised
//! through the CLI/MCP acceptance path.
//!
//! stdout is one JSON object with safe identifiers only. No credential, source
//! path, provider base URL, item content, or model reply is printed.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use inflow_core::dto::{ModelProviderInput, ModelProvidersPatch, PipelineModelInput};
use inflow_core::IwCore;
use serde_json::json;

const USAGE: &str = "cloud_live_setup --source-data-dir <DIR> --source-clone-dir <NEW DIR> \
--target-data-dir <NEW DIR> --folder <SYNTHETIC DIR> [--reasoning-effort <auto|low|medium|high|max>]";

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("cloud_live_setup: {message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args = Args::parse(env::args().skip(1))?;
    let reasoning_override = args
        .reasoning_effort
        .as_deref()
        .map(|raw| {
            inflow_rag::parse_reasoning_effort(raw, "reasoning_effort")
                .map(|effort| effort.as_str().to_owned())
                .map_err(|_| "invalid isolated reasoning effort override".to_owned())
        })
        .transpose()?;
    ensure_new_directory(&args.source_clone_dir, "source clone")?;
    ensure_new_directory(&args.target_data_dir, "target vault")?;
    if !args.folder.is_dir() {
        return Err("--folder must name an existing synthetic directory".to_owned());
    }
    let source = args
        .source_data_dir
        .canonicalize()
        .map_err(|_| "source data directory cannot be resolved".to_owned())?;
    if !source.join("infoworld.db").is_file() {
        return Err("source data directory has no infoworld.db".to_owned());
    }

    fs::create_dir_all(&args.source_clone_dir)
        .map_err(|_| "failed to create the source clone directory".to_owned())?;
    fs::create_dir_all(&args.target_data_dir)
        .map_err(|_| "failed to create the target vault directory".to_owned())?;
    let clone_canonical = args
        .source_clone_dir
        .canonicalize()
        .map_err(|_| "source clone directory cannot be resolved".to_owned())?;
    let target_canonical = args
        .target_data_dir
        .canonicalize()
        .map_err(|_| "target vault directory cannot be resolved".to_owned())?;
    if clone_canonical.starts_with(&source) || target_canonical.starts_with(&source) {
        return Err(
            "scratch and target directories must be outside the real source vault".to_owned(),
        );
    }
    for name in [
        "infoworld.db",
        "infoworld.db-wal",
        "infoworld.db-shm",
        "secrets.json",
    ] {
        copy_if_present(&source, &args.source_clone_dir, name)?;
    }
    if source.join("secrets.json").is_file() {
        fs::copy(
            source.join("secrets.json"),
            args.target_data_dir.join("secrets.json"),
        )
        .map_err(|_| "failed to copy the encrypted credential file".to_owned())?;
    }

    // Opening the clone may migrate the copy, never the real source vault.
    let source_core = IwCore::open(Some(&args.source_clone_dir))
        .map_err(|error| format!("failed to open the source clone: {error}"))?;
    let source_models = source_core
        .desktop_model_settings()
        .map_err(|error| format!("failed to read non-secret provider settings: {error}"))?;
    let pipeline_model = source_core
        .desktop_pipeline_model()
        .map_err(|error| format!("failed to read the pipeline model selection: {error}"))?;
    let active = source_models
        .providers
        .iter()
        .find(|provider| provider.id == source_models.active_provider)
        .ok_or_else(|| "the source clone has no active provider".to_owned())?;
    let provider_id = active.id.clone();
    let model = active.model.clone();
    let source_reasoning_effort = active.reasoning_effort.clone();
    let effective_reasoning_effort = reasoning_override
        .clone()
        .unwrap_or_else(|| source_reasoning_effort.clone());
    let provider_count = source_models.providers.len();

    let provider_inputs: Vec<ModelProviderInput> = source_models
        .providers
        .iter()
        .map(|provider| ModelProviderInput {
            id: provider.id.clone(),
            label: provider.label.clone(),
            kind: provider.kind,
            model: provider.model.clone(),
            enabled_models: provider.enabled_models.clone(),
            base_url: provider.base_url.clone(),
            api_key_env: provider.api_key_env.clone(),
            reasoning_effort: Some(if provider.id == provider_id {
                effective_reasoning_effort.clone()
            } else {
                provider.reasoning_effort.clone()
            }),
            vision_enabled: Some(provider.vision_enabled),
        })
        .collect();

    let target_core = IwCore::open(Some(&args.target_data_dir))
        .map_err(|error| format!("failed to open the isolated target vault: {error}"))?;
    let applied = target_core
        .desktop_save_model_providers(&ModelProvidersPatch {
            providers: provider_inputs,
            active_provider: source_models.active_provider.clone(),
        })
        .map_err(|error| format!("failed to configure the isolated provider: {error}"))?;
    if !applied.available {
        return Err(
            "the isolated provider is unavailable; encrypted credentials could not be reused"
                .to_owned(),
        );
    }
    let pipeline_model_selected = pipeline_model.selected.is_some();
    if let Some(selected) = pipeline_model.selected.as_ref() {
        target_core
            .desktop_update_pipeline_model(&PipelineModelInput {
                provider_id: Some(selected.provider_id.clone()),
                model: Some(selected.model.clone()),
            })
            .map_err(|error| format!("failed to configure the pipeline model: {error}"))?;
    }

    let captured = target_core
        .capture_path(
            &args.folder.to_string_lossy(),
            Some("cloud-live-cli-mcp".to_owned()),
        )
        .map_err(|error| format!("failed to capture the synthetic folder: {error}"))?;
    if captured.kind != "folder" {
        return Err("the synthetic capture did not produce a folder item".to_owned());
    }

    let summary = json!({
        "ok": true,
        "targetDataDir": args.target_data_dir,
        "sourceCloneDir": args.source_clone_dir,
        "folderItemId": captured.item.id,
        "analyzeJobId": captured.job_id,
        "providerId": provider_id,
        "model": model,
        "sourceReasoningEffort": source_reasoning_effort,
        "reasoningEffort": effective_reasoning_effort,
        "providerCount": provider_count,
        "pipelineModelSelected": pipeline_model_selected,
    });
    println!(
        "{}",
        serde_json::to_string(&summary)
            .map_err(|_| "failed to encode the setup summary".to_owned())?
    );
    Ok(())
}

fn copy_if_present(source: &Path, target: &Path, name: &str) -> Result<(), String> {
    let input = source.join(name);
    if input.is_file() {
        fs::copy(&input, target.join(name))
            .map_err(|_| format!("failed to copy a source database file: {name}"))?;
    }
    Ok(())
}

fn ensure_new_directory(path: &Path, label: &str) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "{label} path already exists; refusing to overwrite it"
        ));
    }
    Ok(())
}

struct Args {
    source_data_dir: PathBuf,
    source_clone_dir: PathBuf,
    target_data_dir: PathBuf,
    folder: PathBuf,
    reasoning_effort: Option<String>,
}

impl Args {
    fn parse(raw: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut source_data_dir = None;
        let mut source_clone_dir = None;
        let mut target_data_dir = None;
        let mut folder = None;
        let mut reasoning_effort = None;
        let mut arguments = raw;
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--source-data-dir" => {
                    source_data_dir =
                        Some(PathBuf::from(next(&mut arguments, "--source-data-dir")?))
                }
                "--source-clone-dir" => {
                    source_clone_dir =
                        Some(PathBuf::from(next(&mut arguments, "--source-clone-dir")?))
                }
                "--target-data-dir" => {
                    target_data_dir =
                        Some(PathBuf::from(next(&mut arguments, "--target-data-dir")?))
                }
                "--folder" => folder = Some(PathBuf::from(next(&mut arguments, "--folder")?)),
                "--reasoning-effort" => {
                    reasoning_effort = Some(next(&mut arguments, "--reasoning-effort")?)
                }
                "-h" | "--help" => {
                    println!("{USAGE}");
                    std::process::exit(0);
                }
                other => return Err(format!("unknown argument {other}\n{USAGE}")),
            }
        }
        Ok(Self {
            source_data_dir: source_data_dir
                .ok_or_else(|| format!("missing --source-data-dir\n{USAGE}"))?,
            source_clone_dir: source_clone_dir
                .ok_or_else(|| format!("missing --source-clone-dir\n{USAGE}"))?,
            target_data_dir: target_data_dir
                .ok_or_else(|| format!("missing --target-data-dir\n{USAGE}"))?,
            folder: folder.ok_or_else(|| format!("missing --folder\n{USAGE}"))?,
            reasoning_effort,
        })
    }
}

fn next(arguments: &mut impl Iterator<Item = String>, flag: &str) -> Result<String, String> {
    arguments
        .next()
        .ok_or_else(|| format!("{flag} requires a value\n{USAGE}"))
}
