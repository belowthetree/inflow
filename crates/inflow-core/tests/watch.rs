//! End-to-end integration tests for power-aware external file & folder watching.

use std::fs;
use std::time::{Duration, Instant};

use inflow_core::dto::{
    CaptureFileInput, CaptureFolderInput, SetItemWatchModeInput, UpdateItemInput,
    WatchAutoPipelineMode, WatchPowerMode, WatchSettings,
};
use inflow_core::watch::{reconcile_targets_once, PowerProfile};
use inflow_core::{IwCore, StorageMode};
use inflow_domain::enums::JobType;
use inflow_jobs::worker::WorkerWakeup;
use inflow_storage::db::Db;
use inflow_storage::objects::ObjectStore;
use inflow_testkit::TempDataDir;

fn open_temp_core() -> (TempDataDir, IwCore) {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open core");
    (dir, core)
}

#[test]
fn watch_settings_and_per_item_mode_persist_and_validate() {
    let (_data, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let file_path = workspace.path().join("notes.txt");
    fs::write(&file_path, "initial watch note").expect("write file");

    let defaults = core.watch_settings().expect("default settings");
    assert!(defaults.enabled);
    assert!(defaults.watch_folders);
    assert!(defaults.watch_reference_files);
    assert!(!defaults.watch_managed_files);
    assert_eq!(defaults.power_mode, WatchPowerMode::Auto);
    assert_eq!(
        defaults.auto_pipeline_mode,
        WatchAutoPipelineMode::OnMeaningfulChange
    );

    let updated = core
        .update_watch_settings(&WatchSettings {
            debounce_seconds: 8,
            power_mode: WatchPowerMode::Eco,
            auto_pipeline_mode: WatchAutoPipelineMode::LocalOnly,
            extra_ignore_patterns: vec!["*.bak".to_owned()],
            ..defaults
        })
        .expect("update settings");
    assert_eq!(updated.debounce_seconds, 8);
    assert_eq!(updated.power_mode, WatchPowerMode::Eco);
    assert_eq!(updated.auto_pipeline_mode, WatchAutoPipelineMode::LocalOnly);
    assert_eq!(updated.extra_ignore_patterns, vec!["*.bak".to_owned()]);

    // Capture a managed file (Scheme A: inherit => effective_enabled = false by default).
    let captured = core
        .capture_file(CaptureFileInput {
            path: file_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Managed),
            enqueue_parse: false,
            ..CaptureFileInput::default()
        })
        .expect("capture managed file");
    let ws = captured
        .item
        .watch_status
        .as_ref()
        .expect("managed file has watch_status");
    assert_eq!(ws.watch_mode, "inherit");
    assert!(!ws.effective_enabled);

    // Explicitly enable watching for this single managed item.
    let enabled_item = core
        .set_item_watch_mode(&SetItemWatchModeInput {
            item_id: captured.item.id.clone(),
            watch_mode: "enabled".to_owned(),
        })
        .expect("enable single item watch");
    let ws_enabled = enabled_item
        .watch_status
        .as_ref()
        .expect("updated watch_status");
    assert_eq!(ws_enabled.watch_mode, "enabled");
    assert!(ws_enabled.effective_enabled);

    // Invalid mode is rejected with validation_error.
    let err = core
        .set_item_watch_mode(&SetItemWatchModeInput {
            item_id: captured.item.id,
            watch_mode: "invalid_mode".to_owned(),
        })
        .unwrap_err();
    assert_eq!(err.code(), inflow_core::ErrorCode::ValidationError);
}

#[test]
fn reference_file_external_edit_appends_asset_reparses_and_preserves_user_metadata() {
    let (_data, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let file_path = workspace.path().join("spec.md");
    fs::write(&file_path, "# Spec v1\nalpha token one").expect("write v1");

    // Local-only auto pipeline so test asserts deterministic local refresh without LLM calls.
    let mut settings = core.watch_settings().expect("settings");
    settings.auto_pipeline_mode = WatchAutoPipelineMode::LocalOnly;
    core.update_watch_settings(&settings)
        .expect("save settings");

    let captured = core
        .capture_file(CaptureFileInput {
            path: file_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture reference file");
    assert!(captured
        .item
        .watch_status
        .as_ref()
        .is_some_and(|w| w.effective_enabled));

    // Initial parse pass.
    let jobs = core.process_jobs(10).expect("initial process");
    assert!(!jobs.is_empty());

    // User manually curates title and tags; external re-sync must preserve both.
    let loaded = core
        .get_item(&captured.item.id)
        .expect("get")
        .expect("present");
    let edited_meta = core
        .desktop_update_item(&UpdateItemInput {
            item_id: loaded.id.clone(),
            expected_revision: loaded.revision,
            title: Some("Custom Architecture Spec".to_owned()),
            summary: None,
            category: Some("work".to_owned()),
            tags: Some(vec!["curated-tag".to_owned()]),
            cloud_policy: None,
        })
        .expect("update user metadata");
    // Drain jobs created by metadata update.
    let _ = core.process_jobs(10).expect("drain metadata jobs");

    // Reconcile without modifying bytes -> unchanged, 0 files enqueued.
    let noop = core.reconcile_watched_now().expect("reconcile noop");
    assert_eq!(noop.checked_targets, 1);
    assert_eq!(noop.enqueued_files, 0);
    assert_eq!(noop.unchanged_skipped, 1);

    // Rewrite with identical bytes (touch) -> SHA-256 short-circuit skips re-parse!
    fs::write(&file_path, "# Spec v1\nalpha token one").expect("rewrite identical");
    let touch = core.reconcile_watched_now().expect("reconcile touch");
    assert_eq!(touch.enqueued_files, 0);
    assert_eq!(touch.unchanged_skipped, 1);

    // Modify file externally -> reconcile appends Asset, bumps revision, enqueues ParseDocument(-5).
    fs::write(&file_path, "# Spec v2\nbeta revised content zeta").expect("write v2");
    let changed = core.reconcile_watched_now().expect("reconcile changed");
    assert_eq!(changed.enqueued_files, 1);

    let ran = core.process_jobs(10).expect("process watch jobs");
    assert!(
        ran.iter().any(|j| j.job_type() == JobType::ParseDocument),
        "expected ParseDocument to run"
    );
    // `auto_pipeline_mode = local_only` must prevent watch-triggered ProcessPipeline jobs!
    assert!(
        !ran.iter().any(|j| j.job_type() == JobType::ProcessPipeline),
        "local_only auto_pipeline_mode must skip ProcessPipeline on watch refresh"
    );

    let refreshed = core
        .get_item(&captured.item.id)
        .expect("get refreshed")
        .expect("present");
    assert!(
        refreshed.content.contains("beta revised content zeta"),
        "expected refreshed canonical text, got: {}",
        refreshed.content
    );
    assert_eq!(refreshed.title, "Custom Architecture Spec");
    assert_eq!(refreshed.category.as_deref(), Some("work"));
    assert!(refreshed.tags.iter().any(|t| t == "curated-tag"));
    assert!(refreshed.revision > edited_meta.revision);

    // Search index immediately reflects the new content.
    let hits = core.search("zeta", 10).expect("search updated token");
    assert!(hits.iter().any(|item| item.id == captured.item.id));
}

#[test]
fn managed_file_respects_scheme_a_and_external_delete_marks_missing_without_deleting_item() {
    let (_data, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let file_path = workspace.path().join("report.txt");
    fs::write(&file_path, "managed version 1").expect("write v1");

    let captured = core
        .capture_file(CaptureFileInput {
            path: file_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Managed),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture managed");
    let _ = core.process_jobs(10).expect("initial parse");

    // Edit external file while `watch_managed_files = false` (Scheme A default):
    // reconciliation ignores managed files unless opted in.
    fs::write(&file_path, "managed version 2").expect("write v2");
    let skipped = core.reconcile_watched_now().expect("reconcile default");
    assert_eq!(skipped.checked_targets, 0);
    assert_eq!(skipped.enqueued_files, 0);

    // Opt in globally for managed files.
    let mut settings = core.watch_settings().expect("settings");
    settings.watch_managed_files = true;
    settings.auto_pipeline_mode = WatchAutoPipelineMode::LocalOnly;
    core.update_watch_settings(&settings).expect("save");

    let synced = core.reconcile_watched_now().expect("reconcile opt-in");
    assert_eq!(synced.checked_targets, 1);
    assert_eq!(synced.enqueued_files, 1);
    let _ = core.process_jobs(10).expect("parse v2");

    let after_v2 = core
        .get_item(&captured.item.id)
        .expect("get v2")
        .expect("present");
    assert!(after_v2.content.contains("managed version 2"));

    // Delete the external file: inflow must NEVER delete the library item or
    // managed bytes — it only marks `watch_status.status = "missing"`.
    fs::remove_file(&file_path).expect("delete external file");
    let after_del = core
        .reconcile_watched_now()
        .expect("reconcile after delete");
    assert_eq!(after_del.missing_detected, 1);

    let still_present = core
        .get_item(&captured.item.id)
        .expect("get after external delete")
        .expect("item must remain in library");
    assert_eq!(
        still_present
            .watch_status
            .as_ref()
            .map(|w| w.status.as_str()),
        Some("missing")
    );
    assert!(still_present.content.contains("managed version 2"));
}

#[test]
fn folder_external_change_updates_snapshot_and_unchanged_rescan_short_circuits() {
    let (_data, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let project_dir = workspace.path().join("alpha-project");
    fs::create_dir_all(&project_dir).expect("mkdir");
    fs::write(project_dir.join("README.md"), "# Alpha\ninitial overview").expect("readme");

    let mut settings = core.watch_settings().expect("settings");
    settings.auto_pipeline_mode = WatchAutoPipelineMode::LocalOnly;
    core.update_watch_settings(&settings).expect("save");

    let captured = core
        .capture_folder(CaptureFolderInput {
            path: project_dir.to_string_lossy().into_owned(),
            enqueue_analyze: true,
            ..CaptureFolderInput::default()
        })
        .expect("capture folder");
    let _ = core.process_jobs(10).expect("initial analyze");
    let snap1 = core.get_folder_snapshot(&captured.item.id).expect("snap1");
    assert!(snap1.has_snapshot);
    assert_eq!(snap1.total_files, 1);
    let fp1 = snap1.fingerprint.clone().expect("fingerprint 1");

    // Reconcile when nothing changed -> AnalyzeFolder runs and short-circuits on matching fingerprint!
    let _ = core.reconcile_watched_now().expect("reconcile unchanged");
    let _ = core.process_jobs(10).expect("process unchanged");
    let snap_same = core
        .get_folder_snapshot(&captured.item.id)
        .expect("snap same");
    assert_eq!(snap_same.fingerprint.as_deref(), Some(fp1.as_str()));
    assert_eq!(snap_same.snapshot_id, snap1.snapshot_id);

    // Add a new file inside the folder -> incremental rescan creates a new snapshot with diff!
    fs::write(project_dir.join("design.md"), "# Design\nnew architecture").expect("design");
    let rec = core.reconcile_watched_now().expect("reconcile folder");
    assert_eq!(rec.enqueued_folders, 1);
    let _ = core.process_jobs(10).expect("process changed folder");

    let snap2 = core.get_folder_snapshot(&captured.item.id).expect("snap2");
    assert_eq!(snap2.total_files, 2);
    assert_ne!(snap2.fingerprint.as_deref(), Some(fp1.as_str()));
    assert_eq!(snap2.diff.as_ref().map(|d| d.added_count), Some(1));
}

#[test]
fn ecosaver_profile_defers_reconciliation_without_enqueuing_jobs() {
    let (data_dir, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let file_path = workspace.path().join("battery_doc.txt");
    fs::write(&file_path, "before battery saver").expect("write v1");

    let captured = core
        .capture_file(CaptureFileInput {
            path: file_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture");
    let _ = core.process_jobs(10).expect("initial parse");

    fs::write(&file_path, "edited while on low battery").expect("write v2");

    // Simulate non-forced background reconciliation under EcoSaver power profile.
    let db = Db::open(data_dir.path().join("infoworld.db")).expect("open db");
    let objects = ObjectStore::new(data_dir.path().join("objects"));
    let settings = core.watch_settings().expect("settings");
    let wakeup = WorkerWakeup::new();
    let stats = reconcile_targets_once(
        &db,
        &objects,
        &wakeup,
        &settings,
        PowerProfile::EcoSaver,
        false,
    )
    .expect("ecosaver reconcile");
    assert_eq!(stats.deferred_by_power, 1);
    assert_eq!(stats.enqueued_files, 0);

    let item = core
        .get_item(&captured.item.id)
        .expect("get")
        .expect("present");
    let ws = item.watch_status.as_ref().expect("watch status");
    assert_eq!(ws.status, "paused_power");
    assert_eq!(ws.deferred_reason.as_deref(), Some("power_saver"));
}

#[test]
fn live_watch_service_detects_real_filesystem_edit_and_wakes_worker_pool() {
    let (_data, core) = open_temp_core();
    let workspace = TempDataDir::new();
    let file_path = workspace.path().join("live_watch.txt");
    fs::write(&file_path, "live initial text").expect("write initial");

    let mut settings = core.watch_settings().expect("settings");
    settings.debounce_seconds = 1;
    settings.power_mode = WatchPowerMode::Performance;
    settings.auto_pipeline_mode = WatchAutoPipelineMode::LocalOnly;
    core.update_watch_settings(&settings)
        .expect("update fast debounce");

    let captured = core
        .capture_file(CaptureFileInput {
            path: file_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture reference");

    core.start_worker().expect("start worker + watch service");

    // Wait for initial parse job to complete via event-driven worker wakeup.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let item = core
            .get_item(&captured.item.id)
            .expect("get")
            .expect("present");
        if item.content.contains("live initial text") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "initial parse did not finish in time"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    // Verify watch runtime telemetry reports running with >= 1 OS handle.
    let status = core.watch_status().expect("watch status");
    assert!(status.running);
    assert!(status.enabled);
    assert!(status.os_handle_count >= 1);
    assert!(status.active_targets >= 1);

    // Modify the external file on disk; OS notify + 1s debounce + WorkerPool must
    // automatically sync and re-parse without any manual reconcile call!
    fs::write(&file_path, "live updated external payload 9981").expect("write edit");

    let sync_deadline = Instant::now() + Duration::from_secs(12);
    loop {
        let item = core
            .get_item(&captured.item.id)
            .expect("get")
            .expect("present");
        if item.content.contains("live updated external payload 9981") {
            break;
        }
        assert!(
            Instant::now() < sync_deadline,
            "live watcher did not auto-resync file in time; current content: {:?}",
            item.content
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    core.stop_worker().expect("stop worker + watch service");
    let stopped_status = core.watch_status().expect("stopped status");
    assert!(!stopped_status.running);
    assert_eq!(stopped_status.os_handle_count, 0);
}
