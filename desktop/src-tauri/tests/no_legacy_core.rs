//! Structural invariants for the desktop crate.
//!
//! These tests do not launch a WebView. They prove the two properties that a
//! unit test cannot reach from a command body: the legacy Python/named-pipe
//! executable path is gone from the crate, and the Tauri handler registers
//! exactly the frozen command list (63 data commands incl. the pipeline
//! settings/model, task-detail, narrative and relation reads, the category list,
//! soft-delete, hybrid/entity retrieval, metadata correction, the password
//! vault captures/updates/reveals, embedding/vector commands and the memory
//! settings/confirmation/entry commands, plus 2 pure window capabilities), with
//! every data command routed through the blocking pool exactly once.
//!
//! The command layer lives in `src/commands/**`; `src/support.rs` holds the
//! shared helpers and declares no command. The assertions below therefore walk
//! the command modules instead of the removed monolithic `src/bridge.rs`.

use std::path::{Path, PathBuf};

const COMMANDS: [&str; 144] = [
    "agent_ask",
    "agent_cancel",
    "agent_events",
    "agent_start",
    "capture_file",
    "capture_folder",
    "capture_path",
    "capture_secret",
    "capture_text",
    "capture_url",
    "cancel_embedding_model_download",
    "cancel_job",
    "cancel_update_download",
    "cancel_whisper_model_download",
    "check_for_updates",
    "clear_jobs",
    "clear_search_history",
    "confirm_selection_capture",
    "create_subscription",
    "create_subscription_digest",
    "delete_embedding_model",
    "delete_item",
    "delete_job",
    "delete_search_history",
    "delete_subscription",
    "delete_subscription_digest",
    "discover_feeds",
    "dismiss_capture_overlay",
    "download_embedding_model",
    "download_update",
    "download_whisper_model",
    "embedding_model_download_progress",
    "exclude_selection_app",
    "export_opml",
    "get_agent_session",
    "get_autostart_settings",
    "get_browser_bridge_settings",
    "get_context_menu_settings",
    "get_embedding_page",
    "get_folder_snapshot",
    "get_item",
    "get_job_details",
    "get_locale_settings",
    "get_memory_settings",
    "get_model_settings",
    "get_parsing_settings",
    "get_pipeline_model",
    "get_pipeline_settings",
    "get_quick_search_settings",
    "get_selection_capture_settings",
    "get_storage_settings",
    "get_subscription_runtime_status",
    "get_subscription_settings",
    "get_update_settings",
    "get_update_status",
    "get_vector_rebuild_progress",
    "get_vector_status",
    "get_watch_settings",
    "get_watch_status",
    "get_web_tools_settings",
    "get_whisper_model_status",
    "handoff_quick_search_to_main",
    "hide_quick_search",
    "import_opml",
    "import_whisper_model",
    "install_update_and_restart",
    "job_counts",
    "list_agent_sessions",
    "list_categories",
    "list_folder_entries",
    "list_jobs",
    "list_models",
    "list_narratives",
    "list_search_history",
    "list_subscription_digest_runs",
    "list_subscription_digests",
    "list_subscription_runs",
    "list_subscriptions",
    "memory_clear_behavior_history",
    "memory_feedback",
    "memory_find",
    "memory_read",
    "memory_request_confirmation",
    "narratives_for_item",
    "open_browser_extension_folder",
    "open_captured_item_in_main",
    "open_item_location",
    "open_item_url",
    "open_item_with_default_app",
    "open_main_window",
    "open_selection_accessibility_settings",
    "open_update_release_page",
    "parsing_status",
    "pick_files",
    "pick_folder",
    "pin_search_history",
    "promote_folder_file",
    "reanalyze_item",
    "rebuild_vector_index",
    "reconcile_watched_now",
    "record_search_history",
    "relations_for_item",
    "relocate_folder",
    "rescan_folder",
    "resize_quick_search",
    "retry_job",
    "reveal_item_in_file_manager",
    "reveal_secret",
    "run_subscription_digest_now",
    "save_embedding_settings",
    "save_model_providers",
    "search_hybrid",
    "search_items",
    "semantic_entity_search",
    "set_capture_overlay_hover",
    "set_item_watch_mode",
    "set_whisper_model_path",
    "sync_all_subscriptions",
    "sync_subscription_now",
    "test_model",
    "test_subscription_connection",
    "test_web_tools",
    "update_autostart_settings",
    "update_browser_bridge_settings",
    "update_context_menu_settings",
    "update_item",
    "update_locale_settings",
    "update_memory_settings",
    "update_model_provider_key",
    "update_parsing_settings",
    "update_pipeline_model",
    "update_pipeline_settings",
    "update_quick_search_settings",
    "update_secret",
    "update_selection_capture_settings",
    "update_storage_settings",
    "update_subscription",
    "update_subscription_digest",
    "update_subscription_settings",
    "update_update_settings",
    "update_watch_settings",
    "update_web_tools_settings",
    "verify_embedding_model",
    "whisper_model_download_progress",
];

const DATA_COMMANDS: usize = 114;

/// The thirty pure window/shell capabilities: no core state, no blocking core call.
const WINDOW_COMMANDS: [&str; 30] = [
    "cancel_update_download",
    "check_for_updates",
    "dismiss_capture_overlay",
    "download_update",
    "exclude_selection_app",
    "get_autostart_settings",
    "get_browser_bridge_settings",
    "get_context_menu_settings",
    "get_quick_search_settings",
    "get_selection_capture_settings",
    "get_update_settings",
    "get_update_status",
    "handoff_quick_search_to_main",
    "hide_quick_search",
    "install_update_and_restart",
    "open_browser_extension_folder",
    "open_captured_item_in_main",
    "open_main_window",
    "open_selection_accessibility_settings",
    "open_update_release_page",
    "pick_files",
    "pick_folder",
    "resize_quick_search",
    "set_capture_overlay_hover",
    "update_autostart_settings",
    "update_browser_bridge_settings",
    "update_context_menu_settings",
    "update_quick_search_settings",
    "update_selection_capture_settings",
    "update_update_settings",
];

/// Every domain module below `src/commands/`.
const COMMAND_MODULES: [&str; 14] = [
    "agent",
    "embedding",
    "folder",
    "history",
    "jobs",
    "library",
    "memory",
    "models",
    "pipeline",
    "settings",
    "updater",
    "watch",
    "whisper",
    "window",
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
        "the 70-command desktop contract (68 data + 2 window) is frozen"
    );
    assert_eq!(
        COMMANDS.len() - WINDOW_COMMANDS.len(),
        DATA_COMMANDS,
        "the frozen list splits into 68 data commands and 2 window capabilities"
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
        "core commands return the stable inflow-core error, not the legacy transport error"
    );
}

#[test]
fn library_and_narrative_commands_expose_the_frozen_parameter_shapes() {
    let library_source = read_source("commands/library.rs");
    let library = production(&library_source);
    let jobs_source = read_source("commands/jobs.rs");
    let jobs = production(&jobs_source);

    // `search_items` gained the optional category and tags: the legacy
    // parameters keep their names/positions and both filters stay optional, so
    // an older frontend that omits them keeps the unfiltered behaviour.
    let search = command_block(library, "search_items");
    assert!(
        search.contains("query: String,"),
        "search_items keeps the positional query string"
    );
    assert!(
        search.contains("limit: Option<u32>,"),
        "search_items keeps the optional limit"
    );
    assert!(
        search.contains("category: Option<String>,"),
        "search_items accepts the optional category filter"
    );
    assert!(
        search.contains("tags: Option<Vec<String>>,"),
        "search_items accepts the optional tag filter after the category"
    );
    assert!(
        search.contains(") -> Result<SearchItemsResult, IwError>"),
        "search_items returns the frozen SearchItemsResult"
    );
    assert!(
        search.contains("search_page(")
            && search.contains("category.as_deref()")
            && search.contains("tags.as_deref()"),
        "search_items delegates the page (clamps, category/tag routing) to support::search_page"
    );

    let categories = command_block(library, "list_categories");
    assert!(
        categories.contains("core: State<'_, Arc<IwCore>>,"),
        "list_categories takes no other argument"
    );
    assert!(
        categories.contains(") -> Result<Vec<CategorySummary>, IwError>"),
        "list_categories returns the generated CategorySummary list"
    );
    assert!(
        categories.contains("core.desktop_list_categories()"),
        "list_categories reads the core snapshot instead of counting in the shell"
    );

    // `list_narratives` pages with the desktop defaults (50/0) and leaves the
    // 1–200 range validation to the core.
    let narratives = command_block(jobs, "list_narratives");
    assert!(
        narratives.contains("limit: Option<u32>,") && narratives.contains("offset: Option<u32>,"),
        "list_narratives takes optional limit/offset"
    );
    assert!(
        narratives.contains(") -> Result<Vec<NarrativeSummary>, IwError>"),
        "list_narratives reuses the frozen NarrativeSummary"
    );
    assert!(
        narratives.contains("limit.unwrap_or(DEFAULT_NARRATIVE_LIMIT)"),
        "list_narratives defaults the page size to 50"
    );
    assert!(
        narratives.contains("offset.unwrap_or(DEFAULT_NARRATIVE_OFFSET)"),
        "list_narratives defaults the offset to 0"
    );
    assert!(
        narratives.contains("core.desktop_list_narratives(limit, offset)"),
        "list_narratives forwards the page unchanged; the core validates 1–200"
    );

    for (name, block) in [
        ("search_items", search),
        ("list_categories", categories),
        ("list_narratives", narratives),
    ] {
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{name} is exactly one blocking core call"
        );
    }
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

#[test]
fn hybrid_entity_and_correction_commands_forward_typed_inputs_to_the_core() {
    let library_source = read_source("commands/library.rs");
    let library = production(&library_source);

    let hybrid = command_block(library, "search_hybrid");
    assert!(
        hybrid.contains("input: HybridSearchInput,"),
        "search_hybrid takes the generated request DTO"
    );
    assert!(
        hybrid.contains(") -> Result<HybridSearchResult, IwError>"),
        "search_hybrid returns the generated result DTO"
    );
    assert!(
        hybrid.contains("core.desktop_search_hybrid(&input)"),
        "search_hybrid forwards the request unchanged; validation stays in the core"
    );

    let entity = command_block(library, "semantic_entity_search");
    assert!(
        entity.contains("input: EntitySearchInput,"),
        "semantic_entity_search takes the generated request DTO"
    );
    assert!(
        entity.contains(") -> Result<EntitySearchResult, IwError>"),
        "semantic_entity_search returns the generated result DTO"
    );
    assert!(
        entity.contains("core.desktop_semantic_entity_search(&input)"),
        "semantic_entity_search forwards the request unchanged; kind/limit stay in the core"
    );

    let update = command_block(library, "update_item");
    assert!(
        update.contains("input: UpdateItemInput,"),
        "update_item takes the generated correction DTO"
    );
    assert!(
        update.contains(") -> Result<LibraryItem, IwError>"),
        "update_item returns the read-back LibraryItem"
    );
    assert!(
        update.contains("core.desktop_update_item(&input)"),
        "update_item forwards the patch unchanged; the revision guard stays in the core"
    );

    // The detail page's relation read is a plain id + typed list, one snapshot.
    let relations = command_block(library, "relations_for_item");
    assert!(
        relations.contains("item_id: String,"),
        "relations_for_item takes the item id (Tauri exposes it to invoke as itemId)"
    );
    assert!(
        relations.contains(") -> Result<Vec<ItemRelationSummary>, IwError>"),
        "relations_for_item returns the generated ItemRelationSummary list"
    );
    assert!(
        relations.contains("core.desktop_relations_for_item(&item_id)"),
        "relations_for_item forwards the id unchanged; ordering/projection stay in the core"
    );

    for (name, block) in [
        ("search_hybrid", hybrid),
        ("semantic_entity_search", entity),
        ("update_item", update),
        ("relations_for_item", relations),
    ] {
        assert!(
            block.contains("core: State<'_, Arc<IwCore>>,"),
            "{name} runs against the one embedded core"
        );
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{name} is exactly one blocking core call"
        );
    }
}

#[test]
fn secret_commands_take_typed_inputs_and_return_typed_dtos() {
    let library_source = read_source("commands/library.rs");
    let library = production(&library_source);

    let capture = command_block(library, "capture_secret");
    assert!(
        capture.contains("input: CaptureSecretInput,"),
        "capture_secret takes the generated password-capture DTO"
    );
    assert!(
        capture.contains(") -> Result<CaptureSecretResult, IwError>"),
        "capture_secret returns the generated description item + job id"
    );
    assert!(
        capture.contains("core.desktop_capture_secret(&input)"),
        "capture_secret forwards the pair unchanged; validation and the vault stay in the core"
    );

    let update = command_block(library, "update_secret");
    assert!(
        update.contains("input: UpdateSecretInput,"),
        "update_secret takes the generated change DTO"
    );
    assert!(
        update.contains(") -> Result<LibraryItem, IwError>"),
        "update_secret returns the read-back LibraryItem with hasSecret"
    );
    assert!(
        update.contains("core.desktop_update_secret(&input)"),
        "update_secret forwards the change unchanged; the revision guard stays in the core"
    );

    let reveal = command_block(library, "reveal_secret");
    assert!(
        reveal.contains("item_id: String,"),
        "reveal_secret takes the item id (Tauri exposes it to invoke as itemId)"
    );
    assert!(
        reveal.contains(") -> Result<RevealSecretResult, IwError>"),
        "reveal_secret returns the single-field plaintext DTO"
    );
    assert!(
        reveal.contains("core.desktop_reveal_secret(&item_id)"),
        "reveal_secret forwards the id unchanged; decryption stays in the core"
    );

    for (name, block) in [
        ("capture_secret", capture),
        ("update_secret", update),
        ("reveal_secret", reveal),
    ] {
        assert!(
            block.contains("core: State<'_, Arc<IwCore>>,"),
            "{name} runs against the one embedded core"
        );
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{name} is exactly one blocking core call"
        );
    }
}

/// The T5.5a memory commands take the generated DTOs and forward them unchanged.
///
/// The settings patch, limit range, operation whitelist, one-time token
/// consumption and revision guard all stay in the core facade; the commands are
/// one typed argument and exactly one blocking call each.
#[test]
fn memory_commands_take_typed_inputs_and_forward_to_the_core() {
    let source = read_source("commands/memory.rs");
    let memory = production(&source);

    let settings = command_block(memory, "get_memory_settings");
    assert!(
        settings.contains("core: State<'_, Arc<IwCore>>,"),
        "get_memory_settings takes no other argument"
    );
    assert!(
        settings.contains(") -> Result<MemorySettingsView, IwError>"),
        "get_memory_settings returns the generated settings view"
    );
    assert!(
        settings.contains("core.desktop_memory_settings()"),
        "get_memory_settings reads the core view instead of building defaults"
    );

    let update = command_block(memory, "update_memory_settings");
    assert!(
        update.contains("input: MemorySettingsInput,"),
        "update_memory_settings takes the generated partial settings DTO"
    );
    assert!(
        update.contains(") -> Result<MemorySettingsView, IwError>"),
        "update_memory_settings returns the saved view"
    );
    assert!(
        update.contains("core.desktop_update_memory_settings(&input)"),
        "update_memory_settings forwards the patch unchanged; the empty-patch guard stays in the core"
    );

    // The two-step confirmation: the request returns the one-time token and the
    // clear consumes it; both take the generated DTOs.
    let request = command_block(memory, "memory_request_confirmation");
    assert!(
        request.contains("input: MemoryConfirmationInput,"),
        "memory_request_confirmation takes the generated confirmation DTO"
    );
    assert!(
        request.contains(") -> Result<MemoryConfirmationResult, IwError>"),
        "memory_request_confirmation returns the single-use token result"
    );
    assert!(
        request.contains("core.desktop_memory_request_confirmation(&input)"),
        "memory_request_confirmation forwards the request unchanged; the operation whitelist stays in the core"
    );

    let clear = command_block(memory, "memory_clear_behavior_history");
    assert!(
        clear.contains("input: MemoryClearBehaviorHistoryInput,"),
        "memory_clear_behavior_history takes the generated token DTO"
    );
    assert!(
        clear.contains(") -> Result<MemoryClearBehaviorHistoryResult, IwError>"),
        "memory_clear_behavior_history returns the cleared counts"
    );
    assert!(
        clear.contains("core.desktop_memory_clear_behavior_history(&input)"),
        "memory_clear_behavior_history forwards the token unchanged; consumption stays in the core"
    );

    // Browsing: camelCase `limit` / `cursor` parameters and the `reference` read.
    let find = command_block(memory, "memory_find");
    assert!(
        find.contains("limit: Option<u32>,") && find.contains("cursor: Option<String>,"),
        "memory_find takes the optional limit/cursor page arguments"
    );
    assert!(
        find.contains(") -> Result<MemoryEntryPage, IwError>"),
        "memory_find returns the generated entry page"
    );
    assert!(
        find.contains("core.desktop_memory_find(limit, cursor.as_deref())"),
        "memory_find forwards the page; the 1-100 range stays in the core"
    );

    let read = command_block(memory, "memory_read");
    assert!(
        read.contains("reference: String,") && read.contains("offset: Option<u32>,"),
        "memory_read takes the revision-bound reference plus the optional content offset"
    );
    assert!(
        read.contains(") -> Result<MemoryEntryDetail, IwError>"),
        "memory_read returns the generated entry detail"
    );
    assert!(
        read.contains("core.desktop_memory_read(&reference, offset)"),
        "memory_read forwards the reference and offset unchanged; revision checks stay in the core"
    );

    let feedback = command_block(memory, "memory_feedback");
    assert!(
        feedback.contains("input: MemoryFeedbackInput,"),
        "memory_feedback takes the generated action DTO"
    );
    assert!(
        feedback.contains(") -> Result<MemoryEntrySummary, IwError>"),
        "memory_feedback returns the updated entry summary"
    );
    assert!(
        feedback.contains("core.desktop_memory_feedback(&input)"),
        "memory_feedback forwards the action; the revision guard stays in the core"
    );

    for (name, block) in [
        ("get_memory_settings", settings),
        ("update_memory_settings", update),
        ("memory_request_confirmation", request),
        ("memory_clear_behavior_history", clear),
        ("memory_find", find),
        ("memory_read", read),
        ("memory_feedback", feedback),
    ] {
        assert!(
            block.contains("core: State<'_, Arc<IwCore>>,"),
            "{name} runs against the one embedded core"
        );
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{name} is exactly one blocking core call"
        );
    }
}

#[test]
fn watch_commands_take_typed_inputs_and_forward_to_the_core() {
    let source = read_source("commands/watch.rs");
    let watch = production(&source);

    let get_settings = command_block(watch, "get_watch_settings");
    assert!(get_settings.contains(") -> Result<WatchSettings, IwError>"));
    assert!(get_settings.contains("core.watch_settings()"));

    let update_settings = command_block(watch, "update_watch_settings");
    assert!(update_settings.contains("settings: WatchSettings,"));
    assert!(update_settings.contains(") -> Result<WatchSettings, IwError>"));
    assert!(update_settings.contains("core.update_watch_settings(&settings)"));

    let get_status = command_block(watch, "get_watch_status");
    assert!(get_status.contains(") -> Result<WatchRuntimeStatus, IwError>"));
    assert!(get_status.contains("core.watch_status()"));

    let set_mode = command_block(watch, "set_item_watch_mode");
    assert!(set_mode.contains("input: SetItemWatchModeInput,"));
    assert!(set_mode.contains(") -> Result<LibraryItem, IwError>"));
    assert!(set_mode.contains("core.set_item_watch_mode(&input)"));

    let reconcile = command_block(watch, "reconcile_watched_now");
    assert!(reconcile.contains(") -> Result<WatchReconcileResult, IwError>"));
    assert!(reconcile.contains("core.reconcile_watched_now()"));

    for (name, block) in [
        ("get_watch_settings", get_settings),
        ("update_watch_settings", update_settings),
        ("get_watch_status", get_status),
        ("set_item_watch_mode", set_mode),
        ("reconcile_watched_now", reconcile),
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

#[test]
fn delete_and_clear_job_commands_forward_to_the_core() {
    let source = read_source("commands/jobs.rs");
    let jobs = production(&source);

    let delete_cmd = command_block(jobs, "delete_job");
    assert!(delete_cmd.contains("job_id: String,"));
    assert!(delete_cmd.contains(") -> Result<DeleteJobResult, IwError>"));
    assert!(delete_cmd.contains("core.desktop_delete_job(&job_id)"));

    let clear_cmd = command_block(jobs, "clear_jobs");
    assert!(clear_cmd.contains("core: State<'_, Arc<IwCore>>"));
    assert!(clear_cmd.contains(") -> Result<ClearJobsResult, IwError>"));
    assert!(clear_cmd.contains("core.desktop_clear_jobs()"));

    for (name, block) in [("delete_job", delete_cmd), ("clear_jobs", clear_cmd)] {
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

#[test]
fn web_tools_commands_forward_typed_inputs_to_the_core() {
    let source = read_source("commands/settings.rs");
    let settings = production(&source);

    let get_wt = command_block(settings, "get_web_tools_settings");
    assert!(get_wt.contains(") -> Result<WebToolsSettings, IwError>"));
    assert!(get_wt.contains("core.desktop_web_tools_settings()"));

    let update_wt = command_block(settings, "update_web_tools_settings");
    assert!(update_wt.contains("input: UpdateWebToolsSettingsInput,"));
    assert!(update_wt.contains(") -> Result<WebToolsSettings, IwError>"));
    assert!(update_wt.contains("core.desktop_update_web_tools_settings(&input)"));

    let test_wt = command_block(settings, "test_web_tools");
    assert!(test_wt.contains("input: TestWebToolsInput,"));
    assert!(test_wt.contains(") -> Result<TestWebToolsResult, IwError>"));
    assert!(test_wt.contains("core.desktop_test_web_tools(&input)"));

    for (name, block) in [
        ("get_web_tools_settings", get_wt),
        ("update_web_tools_settings", update_wt),
        ("test_web_tools", test_wt),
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

#[test]
fn locale_commands_forward_to_the_core_and_shell() {
    let source = read_source("commands/settings.rs");
    let settings = production(&source);

    let get_locale = command_block(settings, "get_locale_settings");
    assert!(get_locale.contains(") -> Result<LocaleSettingsView, IwError>"));
    assert!(get_locale.contains("core.desktop_language_settings()"));

    let update_locale = command_block(settings, "update_locale_settings");
    assert!(update_locale.contains("input: LocaleSettingsInput,"));
    assert!(update_locale.contains(") -> Result<LocaleSettingsView, IwError>"));
    assert!(update_locale.contains("core.desktop_apply_language_settings("));
    assert!(update_locale.contains("EVENT_LOCALE_CHANGED"));

    for (name, block) in [
        ("get_locale_settings", get_locale),
        ("update_locale_settings", update_locale),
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

#[test]
fn subscription_commands_forward_to_the_core() {
    let source = read_source("commands/subscriptions.rs");
    let subs = production(&source);

    for (cmd_name, core_call) in [
        (
            "get_subscription_settings",
            "core.get_subscription_settings()",
        ),
        (
            "update_subscription_settings",
            "core.update_subscription_settings(settings)",
        ),
        (
            "get_subscription_runtime_status",
            "core.get_subscription_runtime_status()",
        ),
        ("list_subscriptions", "core.list_subscriptions()"),
        ("discover_feeds", "core.discover_feeds(input)"),
        (
            "test_subscription_connection",
            "core.test_subscription_connection(input)",
        ),
        ("create_subscription", "core.create_subscription(input)"),
        ("update_subscription", "core.update_subscription(input)"),
        ("delete_subscription", "core.delete_subscription(input)"),
        ("sync_subscription_now", "core.sync_subscription_now(&id)"),
        ("sync_all_subscriptions", "core.sync_all_subscriptions()"),
        (
            "list_subscription_runs",
            "core.list_subscription_runs(input)",
        ),
        ("import_opml", "core.import_opml(input)"),
        ("export_opml", "core.export_opml()"),
        (
            "list_subscription_digests",
            "core.list_subscription_digests()",
        ),
        (
            "create_subscription_digest",
            "core.create_subscription_digest(input)",
        ),
        (
            "update_subscription_digest",
            "core.update_subscription_digest(input)",
        ),
        (
            "delete_subscription_digest",
            "core.delete_subscription_digest(input)",
        ),
        (
            "run_subscription_digest_now",
            "core.run_subscription_digest_now(input)",
        ),
        (
            "list_subscription_digest_runs",
            "core.list_subscription_digest_runs(input)",
        ),
    ] {
        let block = command_block(subs, cmd_name);
        assert!(
            block.contains(core_call),
            "{cmd_name} must forward directly to {core_call}"
        );
        assert!(
            block.contains("core: State<'_, Arc<IwCore>>"),
            "{cmd_name} runs against the one embedded core"
        );
        assert_eq!(
            block.matches("run_core_blocking(").count(),
            1,
            "{cmd_name} is exactly one blocking core call"
        );
    }

    let lib_source = read_source("lib.rs");
    let lib_prod = production(&lib_source);
    assert!(
        lib_prod.contains("set_library_mutated_hook("),
        "lib.rs must wire IwCore::set_library_mutated_hook for background subscription syncs"
    );
    assert!(
        lib_prod.contains("EVENT_LIBRARY_MUTATED"),
        "set_library_mutated_hook must emit EVENT_LIBRARY_MUTATED"
    );
}
