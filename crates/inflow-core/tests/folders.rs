//! End-to-end integration tests for folder capture, L1 scanning, deduplication,
//! incremental fingerprint rescanning, relocation, lazy tree browsing, preview
//! image resolution and child-file promotion.

use std::fs;

use inflow_core::dto::{
    CaptureFileInput, CaptureFolderInput, FolderHealth, ListFolderEntriesInput, ModelProviderInput,
    ModelProvidersPatch, OpenItemLocationInput, PipelineModelInput, PromoteFolderFileInput,
    RelocateFolderInput,
};
use inflow_core::{CloudPolicy, ErrorCode, ItemType, IwCore, StorageMode};
use inflow_domain::enums::{JobStatus, JobType};
use inflow_testkit::TempDataDir;

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open core")
}

/// 1x1 valid PNG bytes for raster preview testing.
fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(4, 4, image::Rgb([66, 133, 244]));
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("encode png");
    out.into_inner()
}

#[test]
fn folder_capture_analyze_search_preview_and_promote_end_to_end() {
    let data_dir = TempDataDir::new();
    let workspace = TempDataDir::new();
    let root = workspace.path().join("AlphaProject");
    fs::create_dir_all(root.join("docs")).expect("mkdir docs");
    fs::create_dir_all(root.join("assets")).expect("mkdir assets");
    fs::create_dir_all(root.join("node_modules/pkg")).expect("mkdir node_modules");
    fs::write(root.join("Cargo.toml"), "[package]\nname = \"alpha\"\n").expect("cargo");
    fs::write(
        root.join("README.md"),
        "# Alpha Project\n这是一个包含量子预算方案的本地项目说明。\n",
    )
    .expect("readme");
    fs::write(
        root.join("docs/spec.md"),
        "# 架构规范\n记录核心设计与接口约定。\n",
    )
    .expect("spec");
    fs::write(root.join(".env"), "API_SECRET=super-secret-value-999\n").expect("env");
    fs::write(root.join("assets/preview.png"), tiny_png()).expect("png");
    fs::write(
        root.join("assets/vector.svg"),
        "<svg><script>alert(1)</script></svg>",
    )
    .expect("svg");
    fs::write(root.join("node_modules/pkg/dep.js"), "export const x = 1;").expect("dep");

    let core = open_core(&data_dir);

    // 1. Existing capture_file contract still rejects directories.
    let file_err = core
        .capture_file(CaptureFileInput::new(root.to_string_lossy().to_string()))
        .expect_err("capture_file must keep rejecting directories");
    assert_eq!(file_err.code(), ErrorCode::DirectoryCaptureUnsupported);

    // 2. Unified capture_path routes directories to capture_folder (cloud_allowed by default!).
    let captured = core
        .capture_path(&root.to_string_lossy(), Some("drag_drop".to_owned()))
        .expect("capture folder via capture_path");
    assert_eq!(captured.kind, "folder");
    assert!(!captured.deduplicated);
    assert_eq!(captured.item.primary_type, ItemType::Folder);
    assert_eq!(captured.item.save_mode, StorageMode::Reference);
    assert_eq!(captured.item.cloud_policy, CloudPolicy::CloudAllowed);
    assert!(captured.job_id.is_some());
    let folder_id = captured.item.id.clone();

    // 3. Before worker pass, snapshot exists as pending (has_snapshot = false) and health = ok.
    let pending = core
        .get_folder_snapshot(&folder_id)
        .expect("pending snapshot");
    assert!(!pending.has_snapshot);
    assert_eq!(pending.health, FolderHealth::Ok);

    // 4. Run explicit worker pass: AnalyzeFolderHandler runs L1 scan, indexes chunks, enqueues derived jobs.
    let processed = core.process_jobs(16).expect("process jobs");
    assert!(processed
        .iter()
        .any(|job| job.job_type().as_str() == "analyze_folder"));

    let snapshot = core
        .get_folder_snapshot(&folder_id)
        .expect("analyzed snapshot");
    assert!(snapshot.has_snapshot);
    assert_eq!(snapshot.health, FolderHealth::Ok);
    assert_eq!(snapshot.folder_kind.as_deref(), Some("code_repo"));
    assert_eq!(snapshot.scan_status.as_deref(), Some("complete"));
    assert_eq!(snapshot.skipped_ignored, 1); // node_modules
    assert_eq!(snapshot.secret_files_skipped, 1); // .env
    assert!(snapshot.tech_signals.contains(&"Rust".to_owned()));
    assert_eq!(snapshot.preview_images.len(), 1);
    assert_eq!(
        snapshot.preview_images[0].relative_path,
        "assets/preview.png"
    );

    // 5. List/get_item carries compact folder_summary for cards, and secret content never enters index.
    let item = core
        .get_item(&folder_id)
        .expect("get_item")
        .expect("present");
    let card_summary = item.folder_summary.expect("folder_summary on LibraryItem");
    assert_eq!(card_summary.folder_kind, "code_repo");
    assert!(card_summary.total_files >= 5);
    assert!(!item.content.contains("super-secret-value-999"));

    // Full-text search matches sampled file text inside the folder!
    let hits = core.search("量子预算方案", 10).expect("fts search");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, folder_id);

    // 6. Preview image asset resolution works for raster PNG and rejects SVG/secret.
    let preview_entry_id = &snapshot.preview_images[0].entry_id;
    let resolved_img = core
        .resolve_folder_entry_asset(&folder_id, preview_entry_id)
        .expect("resolve preview png");
    let (thumb_bytes, thumb_mime) = core
        .read_asset_thumbnail(&resolved_img)
        .expect("generate thumbnail");
    assert_eq!(thumb_mime, "image/jpeg");
    assert!(!thumb_bytes.is_empty());

    // Lazy directory listing (root level: dirs first).
    let root_entries = core
        .list_folder_entries(&ListFolderEntriesInput {
            item_id: folder_id.clone(),
            parent_path: Some(String::new()),
            ..ListFolderEntriesInput::default()
        })
        .expect("root entries");
    assert_eq!(root_entries.entries[0].entry_kind, "dir");

    // Verify SVG entry cannot be previewed via asset protocol.
    let assets_entries = core
        .list_folder_entries(&ListFolderEntriesInput {
            item_id: folder_id.clone(),
            parent_path: Some("assets".to_owned()),
            ..ListFolderEntriesInput::default()
        })
        .expect("assets entries");
    let svg_entry = assets_entries
        .entries
        .iter()
        .find(|e| e.name == "vector.svg")
        .expect("svg row");
    assert!(!svg_entry.is_previewable_image);
    let svg_err = core
        .resolve_folder_entry_asset(&folder_id, &svg_entry.id)
        .expect_err("svg must be denied");
    assert_eq!(svg_err.code(), ErrorCode::SecurityViolation);

    // 7. Re-dropping the same folder deduplicates and short-circuits when fingerprint unchanged.
    let rev_before = item.revision;
    let redrop = core
        .capture_folder(CaptureFolderInput {
            path: root.to_string_lossy().to_string(),
            enqueue_analyze: true,
            ..CaptureFolderInput::default()
        })
        .expect("re-drop folder");
    assert!(redrop.deduplicated);
    assert_eq!(redrop.item.id, folder_id);
    core.process_jobs(8).expect("process unchanged rescan");
    let item_after_unchanged = core.get_item(&folder_id).expect("get").expect("item");
    assert_eq!(
        item_after_unchanged.revision, rev_before,
        "unchanged fingerprint must not bump revision"
    );

    // 8. Modify a file and rescan -> bumps revision and records diff.
    fs::write(
        root.join("docs/new_note.md"),
        "# 新增文档\n测试增量差异。\n",
    )
    .expect("new note");
    core.rescan_folder(&folder_id).expect("rescan");
    core.process_jobs(16).expect("process changed rescan");
    let updated_snap = core.get_folder_snapshot(&folder_id).expect("updated snap");
    assert_eq!(updated_snap.revision, Some(rev_before + 1));
    let diff = updated_snap.diff.expect("diff summary");
    assert_eq!(diff.added_count, 1);

    // 9. Promoting a child file creates a standalone item, links entry & adds relation; secret fails.
    let secret_err = core
        .promote_folder_file(&PromoteFolderFileInput {
            item_id: folder_id.clone(),
            relative_path: ".env".to_owned(),
            storage_mode: None,
        })
        .expect_err("promoting .env must fail");
    assert_eq!(secret_err.code(), ErrorCode::SecurityViolation);

    let promoted = core
        .promote_folder_file(&PromoteFolderFileInput {
            item_id: folder_id.clone(),
            relative_path: "docs/spec.md".to_owned(),
            storage_mode: None,
        })
        .expect("promote spec.md");
    assert!(!promoted.already_promoted);
    assert_ne!(promoted.item.id, folder_id);

    // Promoting the same file again returns the existing promoted item.
    let promoted_again = core
        .promote_folder_file(&PromoteFolderFileInput {
            item_id: folder_id.clone(),
            relative_path: "docs/spec.md".to_owned(),
            storage_mode: None,
        })
        .expect("promote spec.md again");
    assert!(promoted_again.already_promoted);
    assert_eq!(promoted_again.item.id, promoted.item.id);

    // Safe location resolution checks traversal & works for folder & child.
    let traversal_err = core
        .resolve_item_location(&OpenItemLocationInput {
            item_id: folder_id.clone(),
            relative_path: Some("../escape.txt".to_owned()),
        })
        .expect_err("traversal must fail");
    assert_eq!(traversal_err.code(), ErrorCode::SecurityViolation);
    assert!(core
        .resolve_item_location(&OpenItemLocationInput {
            item_id: folder_id.clone(),
            relative_path: Some("docs/spec.md".to_owned()),
        })
        .is_ok());

    // 10. Relocating a moved folder preserves item_id and updates health back to Ok.
    let moved = workspace.path().join("AlphaProjectMoved");
    fs::rename(&root, &moved).expect("rename folder");
    let missing_snap = core.get_folder_snapshot(&folder_id).expect("missing snap");
    assert_eq!(missing_snap.health, FolderHealth::Missing);

    core.relocate_folder(&RelocateFolderInput {
        item_id: folder_id.clone(),
        path: moved.to_string_lossy().to_string(),
    })
    .expect("relocate");
    core.process_jobs(8).expect("process relocated scan");
    let restored = core.get_folder_snapshot(&folder_id).expect("restored snap");
    assert_eq!(restored.health, FolderHealth::Ok);
}

#[test]
fn drive_root_folder_capture_is_rejected_without_path_echo() {
    let data_dir = TempDataDir::new();
    let core = open_core(&data_dir);
    let root = if cfg!(windows) { r"C:\" } else { "/" };
    let error = core
        .capture_folder(CaptureFolderInput {
            path: root.to_owned(),
            enqueue_analyze: true,
            ..CaptureFolderInput::default()
        })
        .expect_err("root folder must be rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        error.details().get("reason").and_then(|v| v.as_str()),
        Some("disallowed_root_or_system_folder")
    );
}

/// Real cloud LLM end-to-end verification (opt-in via `-- --ignored --nocapture`).
///
/// Copies only the active data directory's database (to test real Schema v7->v8
/// upgrade) and DPAPI-encrypted `secrets.json` into isolated temporary directories
/// so the user's real database is never touched and no credentials are ever read
/// or printed.
#[test]
#[ignore = "requires a real configured cloud model provider and network access"]
fn real_cloud_folder_capture_and_l2_synthesis_live() {
    let real_data_dir = inflow_storage::paths::resolve_data_dir(None)
        .expect("resolve active inflow data directory")
        .path()
        .to_path_buf();
    assert!(
        real_data_dir.join("infoworld.db").is_file(),
        "real infoworld.db must exist at {:?}",
        real_data_dir
    );

    // 1. Copy real DB + WAL/SHM + secrets.json into an isolated clone to verify
    //    Schema v7->v8 upgrade and extract non-secret model/pipeline configuration.
    let source_clone = TempDataDir::new();
    for file in [
        "infoworld.db",
        "infoworld.db-wal",
        "infoworld.db-shm",
        "secrets.json",
    ] {
        let src = real_data_dir.join(file);
        if src.is_file() {
            fs::copy(&src, source_clone.path().join(file)).expect("copy file into isolated clone");
        }
    }
    let source_core = open_core(&source_clone);
    let source_models = source_core
        .desktop_model_settings()
        .expect("read model settings from cloned real db");
    let source_pipeline_model = source_core
        .desktop_pipeline_model()
        .expect("read pipeline model from cloned real db");
    let source_pipeline_view = source_core
        .desktop_pipeline_settings()
        .expect("read upgraded pipeline settings from cloned real db");

    println!(
        "[LIVE CLOUD TEST] Cloned DB migrated to Schema v8 OK. Pipeline stages: {:?}",
        source_pipeline_view
            .settings
            .stages
            .iter()
            .map(|s| format!("{}={}", s.id, s.enabled))
            .collect::<Vec<_>>()
    );
    println!(
        "[LIVE CLOUD TEST] Active provider='{}', available={}, pipeline_model={:?}",
        source_models.active_provider,
        source_models.available,
        source_pipeline_model
            .selected
            .as_ref()
            .map(|s| format!("{}/{}", s.provider_id, s.model))
    );
    assert!(
        source_models.available,
        "an available configured cloud provider is required for the live test"
    );
    assert_eq!(
        source_pipeline_view.definitions.len(),
        5,
        "existing DB must cleanly widen to 5 built-in pipeline stages"
    );

    // 2. Build a clean run_dir with an empty job queue + copied DPAPI secrets.json
    //    + replicated non-secret provider & pipeline model config.
    let run_dir = TempDataDir::new();
    if real_data_dir.join("secrets.json").is_file() {
        fs::copy(
            real_data_dir.join("secrets.json"),
            run_dir.path().join("secrets.json"),
        )
        .expect("copy encrypted secrets.json into clean run_dir");
    }
    let core = open_core(&run_dir);
    let provider_inputs: Vec<ModelProviderInput> = source_models
        .providers
        .iter()
        .map(|p| ModelProviderInput {
            id: p.id.clone(),
            label: p.label.clone(),
            kind: p.kind,
            model: p.model.clone(),
            enabled_models: p.enabled_models.clone(),
            base_url: p.base_url.clone(),
            api_key_env: p.api_key_env.clone(),
            reasoning_effort: Some(p.reasoning_effort.clone()),
            vision_enabled: Some(p.vision_enabled),
        })
        .collect();
    let applied_models = core
        .desktop_save_model_providers(&ModelProvidersPatch {
            providers: provider_inputs,
            active_provider: source_models.active_provider.clone(),
        })
        .expect("replicate non-secret provider config");
    assert!(
        applied_models.available,
        "replicated cloud provider must be available via DPAPI secrets.json"
    );
    if let Some(selected) = &source_pipeline_model.selected {
        core.desktop_update_pipeline_model(&PipelineModelInput {
            provider_id: Some(selected.provider_id.clone()),
            model: Some(selected.model.clone()),
        })
        .expect("replicate pipeline model selection");
    }

    // 3. Create a realistic multi-file project folder with code, docs, PNG image,
    //    ignored vendor directory, and a secret sentinel file.
    let workspace = TempDataDir::new();
    let folder = workspace.path().join("PulseMetricsApp");
    fs::create_dir_all(folder.join("src")).expect("mkdir src");
    fs::create_dir_all(folder.join("docs")).expect("mkdir docs");
    fs::create_dir_all(folder.join("assets")).expect("mkdir assets");
    fs::create_dir_all(folder.join("node_modules/noop")).expect("mkdir node_modules");

    fs::write(
        folder.join("Cargo.toml"),
        "[package]\nname = \"pulse-metrics\"\nversion = \"0.4.2\"\nedition = \"2021\"\n\n[dependencies]\ntokio = \"1\"\nserde = \"1\"\n",
    )
    .expect("Cargo.toml");
    fs::write(
        folder.join("README.md"),
        "# PulseMetricsApp\n\n轻量级本机服务指标采集与延迟告警守护程序。\n\n## 核心模块\n- `src/main.rs`: CLI 入口与定时采集循环\n- `src/collector.rs`: HTTP 探针与 P95 延迟统计\n- `docs/architecture.md`: 存储 schema 与告警阈值设计\n",
    )
    .expect("README.md");
    fs::write(
        folder.join("src/main.rs"),
        "mod collector;\n\nfn main() {\n    println!(\"PulseMetrics daemon starting\");\n    collector::collect_once();\n}\n",
    )
    .expect("main.rs");
    fs::write(
        folder.join("src/collector.rs"),
        "pub fn collect_once() -> f64 {\n    // Compute synthetic P95 latency in milliseconds.\n    42.5\n}\n",
    )
    .expect("collector.rs");
    fs::write(
        folder.join("docs/architecture.md"),
        "# 架构说明\n\n采用无锁环形缓冲汇总最近 15 分钟探针数据，并支持本地 SQLite 归档与 Webhook 告警。\n",
    )
    .expect("architecture.md");
    fs::write(folder.join("assets/dashboard.png"), tiny_png()).expect("dashboard.png");
    fs::write(
        folder.join("node_modules/noop/index.js"),
        "module.exports = {};",
    )
    .expect("ignored vendor file");
    let secret_sentinel = "should_never_leave_machine_999";
    fs::write(
        folder.join(".env"),
        format!("LIVE_TEST_DUMMY_SECRET={secret_sentinel}\n"),
    )
    .expect(".env");

    // 4. Capture via unified capture_path and drain L1 + embed + L2 pipeline passes.
    let captured = core
        .capture_path(folder.to_string_lossy().as_ref(), None)
        .expect("capture_path for folder");
    assert_eq!(captured.kind, "folder");
    assert!(!captured.deduplicated);
    assert_eq!(captured.item.cloud_policy, CloudPolicy::CloudAllowed);
    assert_eq!(captured.item.save_mode, StorageMode::Reference);
    let item_id = captured.item.id.clone();

    let mut all_jobs = Vec::new();
    for _pass in 0..4 {
        let batch = core.process_jobs(20).expect("process jobs pass");
        if batch.is_empty() {
            break;
        }
        for job in &batch {
            println!(
                "[LIVE CLOUD TEST] job id={} type={:?} status={:?} err={:?} msg={:?}",
                job.id(),
                job.job_type(),
                job.status(),
                job.error_code(),
                job.error_message()
            );
        }
        all_jobs.extend(batch);
    }

    let analyze_job = all_jobs
        .iter()
        .find(|j| j.job_type() == JobType::AnalyzeFolder)
        .expect("AnalyzeFolder job must have run");
    assert_eq!(analyze_job.status(), JobStatus::Succeeded);

    let pipeline_job = all_jobs
        .iter()
        .find(|j| j.job_type() == JobType::ProcessPipeline)
        .expect("ProcessPipeline job must have run");
    let pipeline_job_id = pipeline_job.id().to_string();
    let details = core
        .desktop_job_details(&pipeline_job_id)
        .expect("pipeline job details");
    let projection = details.pipeline.expect("pipeline projection");
    for stage in &projection.stages {
        println!(
            "[LIVE CLOUD TEST] stage={} status={} duration_ms={:?} result={:?}",
            stage.stage_id, stage.status, stage.duration_ms, stage.result
        );
    }

    let synthesis_stage = projection
        .stages
        .iter()
        .find(|s| s.stage_id == "folder_synthesis")
        .expect("folder_synthesis stage must be recorded");
    assert_eq!(
        synthesis_stage.status, "succeeded",
        "real cloud folder_synthesis stage must succeed; got result={:?}",
        synthesis_stage.result
    );

    // 5. Inspect final FolderSnapshotView and LibraryItem after real cloud L2 synthesis.
    let snapshot = core
        .get_folder_snapshot(&item_id)
        .expect("get_folder_snapshot");
    let item = core
        .get_item(&item_id)
        .expect("get_item")
        .expect("item exists");

    assert!(snapshot.has_snapshot);
    assert_eq!(snapshot.health, FolderHealth::Ok);
    assert_eq!(snapshot.folder_kind.as_deref(), Some("code_repo"));
    assert_eq!(snapshot.secret_files_skipped, 1);
    assert_eq!(snapshot.preview_images.len(), 1);
    assert_eq!(snapshot.preview_images[0].name, "dashboard.png");

    let analysis = snapshot
        .analysis
        .as_ref()
        .expect("real cloud LLM must populate snapshot.analysis");
    assert!(
        !analysis.overview.trim().is_empty(),
        "cloud analysis overview must be non-empty"
    );
    assert!(
        !analysis.purpose.trim().is_empty(),
        "cloud analysis purpose must be non-empty"
    );

    let analysis_json = serde_json::to_string_pretty(analysis).expect("serialize analysis");
    assert!(
        !item.content.contains(secret_sentinel),
        "secret sentinel must never appear in canonical index"
    );
    assert!(
        !analysis_json.contains(secret_sentinel),
        "secret sentinel must never appear in cloud analysis"
    );

    println!(
        "[LIVE CLOUD TEST] Final item category={:?}, tags={:?}",
        item.category, item.tags
    );
    println!("[LIVE CLOUD TEST] Real cloud FolderAnalysisDto:\n{analysis_json}");
}
