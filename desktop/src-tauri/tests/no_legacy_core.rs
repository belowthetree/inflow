//! Structural invariants for the desktop crate.
//!
//! These tests do not launch a WebView. They prove the two properties that a
//! unit test cannot reach from a command body: the legacy Python/named-pipe
//! executable path is gone from the crate, and the Tauri handler registers
//! exactly the frozen command list (37 data commands incl. the pipeline
//! settings/model, task-detail/narrative and soft-delete commands, plus 2 pure
//! window capabilities), with every data command routed through the blocking
//! pool exactly once.
//!
//! The command layer lives in `src/commands/**`; `src/support.rs` holds the
//! shared helpers and declares no command. The assertions below therefore walk
//! the command modules instead of the removed monolithic `src/bridge.rs`.

use std::path::{Path, PathBuf};

const COMMANDS: [&str; 39] = [
    "agent_ask",
    "agent_cancel",
    "agent_events",
    "agent_start",
    "capture_file",
    "capture_text",
    "cancel_job",
    "cancel_whisper_model_download",
    "delete_item",
    "download_whisper_model",
    "get_agent_session",
    "get_item",
    "get_job_details",
    "get_model_settings",
    "get_parsing_settings",
    "get_pipeline_model",
    "get_pipeline_settings",
    "get_storage_settings",
    "get_whisper_model_status",
    "import_whisper_model",
    "list_agent_sessions",
    "list_jobs",
    "list_models",
    "narratives_for_item",
    "open_main_window",
    "parsing_status",
    "pick_files",
    "job_counts",
    "retry_job",
    "save_model_providers",
    "search_items",
    "set_whisper_model_path",
    "test_model",
    "update_model_provider_key",
    "update_parsing_settings",
    "update_pipeline_model",
    "update_pipeline_settings",
    "update_storage_settings",
    "whisper_model_download_progress",
];

const DATA_COMMANDS: usize = 37;

/// The two pure window capabilities: no core state, no blocking core call.
const WINDOW_COMMANDS: [&str; 2] = ["open_main_window", "pick_files"];

/// Every domain module below `src/commands/`.
const COMMAND_MODULES: [&str; 8] = [
    "agent", "jobs", "library", "models", "pipeline", "settings", "whisper", "window",
];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_source(relative: &str) -> String {
    let path = manifest_dir().join("src").join(relative);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("failed to read {}: {error}", path.display()))
}

/// Every Rust source file below `src/`, recursively.
fn source_files(directory: &Path, files: &mut Vec<PathBuf>) {
    let entries = std::fs::read_dir(directory)
        .unwrap_or_else(|error| panic!("failed to list {}: {error}", directory.display()));
    for entry in entries {
        let path = entry.expect("read a source entry").path();
        if path.is_dir() {
            source_files(&path, files);
        } else if path.extension().and_then(|value| value.to_str()) == Some("rs") {
            files.push(path);
        }
    }
}

/// The production half of a source file: everything before its test modules.
fn production(text: &str) -> &str {
    let cut = [text.find("#[cfg(test)]"), text.find("#[cfg(all(test")]
        .into_iter()
        .flatten()
        .min();
    cut.map_or(text, |position| &text[..position])
}

/// The production half of every file under `src/commands/**`, with its path
/// kept for diagnostics.
fn command_sources() -> Vec<(PathBuf, String)> {
    let mut files = Vec::new();
    source_files(&manifest_dir().join("src").join("commands"), &mut files);
    files.sort();
    files
        .into_iter()
        .map(|file| {
            let text = std::fs::read_to_string(&file)
                .unwrap_or_else(|error| panic!("failed to read {}: {error}", file.display()));
            let body = production(&text).to_owned();
            (file, body)
        })
        .collect()
}

/// One command's signature and body inside the production half of a module.
fn command_block<'a>(source: &'a str, name: &str) -> &'a str {
    let signature = format!("pub async fn {name}(");
    let start = source
        .find(&signature)
        .unwrap_or_else(|| panic!("the {name} command is defined in its command module"));
    let rest = &source[start..];
    let end = rest.find("#[tauri::command]").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn legacy_core_module_and_sidecar_paths_are_absent() {
    let source = manifest_dir().join("src");
    assert!(
        !source.join("core").exists(),
        "the legacy core/** reference module must stay deleted"
    );
    assert!(
        source.join("commands").is_dir(),
        "the command layer lives under src/commands/**"
    );
    assert!(
        !source.join("bridge.rs").exists(),
        "the monolithic src/bridge.rs is gone; its commands moved to src/commands/**"
    );

    let mut files = Vec::new();
    source_files(&source, &mut files);
    assert!(!files.is_empty(), "the desktop crate has sources");

    // Tokens that only ever appeared on the removed executable Python path.
    let forbidden = [
        "CoreManager",
        "CoreConnection",
        "ipc_error",
        "named_pipe",
        "runtime/core.json",
        "core.status",
        "std::process::Command",
        "Command::new",
    ];
    for file in &files {
        let text = std::fs::read_to_string(file)
            .unwrap_or_else(|error| panic!("failed to read {}: {error}", file.display()));
        for token in forbidden {
            assert!(
                !text.contains(token),
                "{} still mentions the removed legacy path token {token}",
                file.display()
            );
        }
    }
}

#[test]
fn the_handler_registers_exactly_the_frozen_commands() {
    let lib = read_source("lib.rs");
    let handler = lib
        .find("generate_handler![")
        .expect("the command handler list exists");
    let tail = &lib[handler..];
    let open = tail.find('[').expect("the handler list opens") + 1;
    let close = tail[open..].find(']').expect("the handler list is closed");
    let list = &tail[open..open + close];

    let mut registered = Vec::new();
    for entry in list.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            // Trailing comma after the last registered command.
            continue;
        }
        let (module_path, name) = entry
            .rsplit_once("::")
            .unwrap_or_else(|| panic!("{entry} is a commands::<module>::<command> path"));
        assert!(
            module_path.starts_with("commands::"),
            "{entry} is registered through its command module, not the removed bridge"
        );
        registered.push(name.to_owned());
    }
    registered.sort();
    let mut expected: Vec<String> = COMMANDS.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(
        registered, expected,
        "the 39-command desktop contract (37 data + 2 window) is frozen"
    );
    assert_eq!(
        COMMANDS.len() - WINDOW_COMMANDS.len(),
        DATA_COMMANDS,
        "the frozen list splits into 37 data commands and 2 window capabilities"
    );

    let sources = command_sources();
    assert!(!sources.is_empty(), "the command layer has source files");
    let mut module_names: Vec<String> = sources
        .iter()
        .filter_map(|(path, _)| {
            path.file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned)
        })
        .collect();
    module_names.sort();
    for module in COMMAND_MODULES {
        assert!(
            module_names.iter().any(|name| name == module),
            "src/commands/{module}.rs declares the {module} commands"
        );
    }

    let declared: usize = sources
        .iter()
        .map(|(_, body)| body.matches("#[tauri::command]").count())
        .sum();
    assert_eq!(
        declared,
        COMMANDS.len(),
        "every registered command is a Tauri command"
    );

    let blocking_total: usize = sources
        .iter()
        .map(|(_, body)| body.matches("run_core_blocking(").count())
        .sum();
    let state_total: usize = sources
        .iter()
        .map(|(_, body)| body.matches("State<'_, Arc<IwCore>>").count())
        .sum();
    assert_eq!(
        blocking_total, DATA_COMMANDS,
        "every data command runs on the blocking pool, and no other command module code does"
    );
    assert_eq!(
        state_total, DATA_COMMANDS,
        "every data command receives the one embedded core, and no other command module code does"
    );

    // Per command, not just in aggregate: one blocking call and one core state
    // for every data command, none for the pure window capabilities.
    for name in COMMANDS {
        let async_signature = format!("pub async fn {name}(");
        let sync_signature = format!("pub fn {name}(");
        let mut found: Vec<(&String, usize)> = Vec::new();
        for (_, body) in &sources {
            if let Some(position) = body
                .find(&async_signature)
                .or_else(|| body.find(&sync_signature))
            {
                found.push((body, position));
            }
        }
        assert_eq!(
            found.len(),
            1,
            "{name} is defined exactly once under src/commands/**"
        );
        let (body, start) = found[0];
        let block_tail = &body[start..];
        let block = &block_tail[..block_tail
            .find("#[tauri::command]")
            .unwrap_or(block_tail.len())];
        let blocking = block.matches("run_core_blocking(").count();
        let state = block.matches("State<'_, Arc<IwCore>>").count();
        if WINDOW_COMMANDS.contains(&name) {
            assert_eq!(
                blocking, 0,
                "{name} is a pure window capability and never runs a core call"
            );
            assert_eq!(
                state, 0,
                "{name} is a pure window capability and never takes the core"
            );
        } else {
            assert_eq!(blocking, 1, "{name} is exactly one blocking core call");
            assert_eq!(state, 1, "{name} receives the one embedded core");
        }
    }

    let production_all: String = sources.iter().map(|(_, body)| body.as_str()).collect();
    assert!(
        !production_all.contains("CoreError"),
        "core commands return the stable iw-core error, not the legacy transport error"
    );
}

#[test]
fn pipeline_and_job_detail_commands_forward_typed_arguments_to_the_core() {
    let pipeline_source = read_source("commands/pipeline.rs");
    let pipeline = production(&pipeline_source);
    let jobs_source = read_source("commands/jobs.rs");
    let jobs = production(&jobs_source);

    let read_settings = command_block(pipeline, "get_pipeline_settings");
    assert!(
        read_settings.contains(") -> Result<PipelineSettingsView, IwError>"),
        "get_pipeline_settings returns the generated PipelineSettingsView"
    );
    assert!(
        read_settings.contains("core.desktop_pipeline_settings()"),
        "get_pipeline_settings reads the core view instead of building its own defaults"
    );

    let write_settings = command_block(pipeline, "update_pipeline_settings");
    assert!(
        write_settings.contains("settings: PipelineSettings,"),
        "update_pipeline_settings takes the complete generated settings draft"
    );
    assert!(
        write_settings.contains(") -> Result<PipelineSettingsView, IwError>"),
        "update_pipeline_settings returns the canonical persisted view"
    );
    assert!(
        write_settings.contains("core.desktop_update_pipeline_settings(&settings)"),
        "update_pipeline_settings forwards the draft unchanged; validation stays in the core"
    );

    let details = command_block(jobs, "get_job_details");
    assert!(
        details.contains("job_id: String,"),
        "get_job_details takes the task id (Tauri exposes it to invoke as jobId)"
    );
    assert!(
        details.contains(") -> Result<JobDetails, IwError>"),
        "get_job_details returns the generated JobDetails"
    );
    assert!(
        details.contains("core.desktop_job_details(&job_id)"),
        "get_job_details forwards the id unchanged; job_not_found comes from the core"
    );

    for (name, block) in [
        ("get_pipeline_settings", read_settings),
        ("update_pipeline_settings", write_settings),
        ("get_job_details", details),
    ] {
        assert!(
            block.contains("core: State<'_, Arc<IwCore>>"),
            "{name} runs against the one embedded core"
        );
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{name} is exactly one blocking core call"
        );
    }
}
