//! Structural invariants for the desktop crate.
//!
//! These tests do not launch a WebView. They prove the two properties that a
//! unit test cannot reach from a command body: the legacy Python/named-pipe
//! executable path is gone from the crate, and the Tauri handler registers
//! exactly the frozen command list (37 data commands incl. the pipeline
//! settings/model, task-detail/narrative and soft-delete commands, plus 2 pure
//! window capabilities), with every data command routed through the blocking
//! pool.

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

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_source(name: &str) -> String {
    let path = manifest_dir().join("src").join(name);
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

#[test]
fn legacy_core_module_and_sidecar_paths_are_absent() {
    let source = manifest_dir().join("src");
    assert!(
        !source.join("core").exists(),
        "the legacy core/** reference module must stay deleted"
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
    let start = lib
        .find("generate_handler![")
        .expect("the command handler list exists");
    let tail = &lib[start..];
    let end = tail.find(']').expect("the handler list is closed");
    let list = &tail[..end];

    let mut registered = Vec::new();
    let mut rest = list;
    while let Some(position) = rest.find("bridge::") {
        let after = &rest[position + "bridge::".len()..];
        let length = after
            .find(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
            .unwrap_or(after.len());
        registered.push(after[..length].to_owned());
        rest = &after[length..];
    }
    registered.sort();
    let mut expected: Vec<String> = COMMANDS.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(
        registered, expected,
        "the 39-command desktop contract (37 data + 2 window) is frozen"
    );

    let bridge = read_source("bridge.rs");
    // Only the production half: test modules legitimately call the helpers too.
    let production = bridge
        .find("#[cfg(all(test")
        .map_or(bridge.as_str(), |position| &bridge[..position]);
    assert_eq!(
        production.matches("#[tauri::command]").count(),
        COMMANDS.len(),
        "every registered command is a Tauri command"
    );
    assert_eq!(
        production.matches("run_core_blocking(").count(),
        DATA_COMMANDS,
        "every data command runs on the blocking pool"
    );
    let state_core = production.matches("State<'_, Arc<IwCore>>").count();
    assert_eq!(
        state_core, DATA_COMMANDS,
        "every data command receives the one embedded core"
    );
    assert!(
        !production.contains("CoreError"),
        "core commands return the stable iw-core error, not the legacy transport error"
    );
}

/// One command's signature and body inside the production half of `bridge.rs`.
fn command_block<'a>(bridge: &'a str, name: &str) -> &'a str {
    let signature = format!("pub async fn {name}(");
    let start = bridge
        .find(&signature)
        .unwrap_or_else(|| panic!("the {name} command is defined in bridge.rs"));
    let rest = &bridge[start..];
    let end = rest.find("#[tauri::command]").unwrap_or(rest.len());
    &rest[..end]
}

#[test]
fn pipeline_and_job_detail_commands_forward_typed_arguments_to_the_core() {
    let bridge = read_source("bridge.rs");
    let production = bridge
        .find("#[cfg(all(test")
        .map_or(bridge.as_str(), |position| &bridge[..position]);

    let read_settings = command_block(production, "get_pipeline_settings");
    assert!(
        read_settings.contains(") -> Result<PipelineSettingsView, IwError>"),
        "get_pipeline_settings returns the generated PipelineSettingsView"
    );
    assert!(
        read_settings.contains("core.desktop_pipeline_settings()"),
        "get_pipeline_settings reads the core view instead of building its own defaults"
    );

    let write_settings = command_block(production, "update_pipeline_settings");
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

    let details = command_block(production, "get_job_details");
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
