//! End-to-end integration tests for manual per-item re-analysis (`IwCore::reanalyze_item`)
//! across text notes, password descriptions, managed & reference files, folders and error paths.

use std::fs;

use inflow_core::dto::{
    BackgroundJob, CaptureFileInput, CaptureFolderInput, CaptureSecretInput, CaptureTextInput,
    JobStatus, UpdateItemInput,
};
use inflow_core::{ErrorCode, IwCore, StorageMode};
use inflow_testkit::TempDataDir;

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open core")
}

fn drain_jobs(core: &IwCore) {
    for _ in 0..8 {
        if core.process_jobs(32).expect("process jobs").is_empty() {
            break;
        }
    }
}

fn jobs_for_item(core: &IwCore, item_id: &str) -> Vec<BackgroundJob> {
    core.desktop_list_jobs(None, 100)
        .expect("list desktop jobs")
        .into_iter()
        .filter(|job| job.item_id == item_id)
        .collect()
}

#[test]
fn reanalyze_text_and_secret_items_enqueues_fresh_embed_and_pipeline_and_dedupes_active() {
    let data_dir = TempDataDir::new();
    let core = open_core(&data_dir);

    let captured = core
        .capture_text(CaptureTextInput {
            text: "这是一段需要重新分析的普通文本笔记。".to_owned(),
            title: Some("重分析笔记".to_owned()),
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("capture text");
    drain_jobs(&core);

    assert_eq!(
        jobs_for_item(&core, &captured.item.id).len(),
        2,
        "initial capture creates embed + pipeline jobs"
    );

    // First manual re-analysis creates fresh embed + pipeline jobs.
    let first = core
        .reanalyze_item(&captured.item.id)
        .expect("reanalyze text item");
    assert_eq!(first.item.id, captured.item.id);
    assert_eq!(first.job_type, "process_pipeline");
    assert!(!first.already_active);

    // Second immediate call while still queued reuses the active pipeline job.
    let second = core
        .reanalyze_item(&captured.item.id)
        .expect("reanalyze active text item");
    assert!(second.already_active);
    assert_eq!(second.job_id, first.job_id);
    assert_eq!(second.job_type, "process_pipeline");

    drain_jobs(&core);
    let settled = jobs_for_item(&core, &captured.item.id);
    assert_eq!(
        settled.len(),
        4,
        "manual re-analysis adds one fresh embed and one fresh pipeline job"
    );
    assert!(settled.iter().all(|job| job.status == JobStatus::Succeeded));

    // Password-description items also support re-analysis without exposing plaintext.
    let secret = core
        .capture_secret(CaptureSecretInput {
            description: "用于内网发布平台的登录说明".to_owned(),
            secret: "SuperSecret!9981".to_owned(),
            title: Some("发布平台账号".to_owned()),
            security_level: None,
            cloud_policy: None,
        })
        .expect("capture secret");
    drain_jobs(&core);

    let reanalyzed_secret = core
        .reanalyze_item(&secret.item.id)
        .expect("reanalyze secret item");
    assert!(reanalyzed_secret.item.has_secret);
    assert_eq!(reanalyzed_secret.job_type, "process_pipeline");
    assert!(!reanalyzed_secret.already_active);
    let wire = serde_json::to_string(&reanalyzed_secret).expect("serialize reanalyze result");
    assert!(
        !wire.contains("SuperSecret!9981"),
        "reanalyze result must never leak secret plaintext"
    );
    drain_jobs(&core);
}

#[test]
fn reanalyze_reference_and_managed_files_reparse_atomically_without_dropping_visibility() {
    let data_dir = TempDataDir::new();
    let workspace = TempDataDir::new();
    let ref_path = workspace.path().join("release-notes.txt");
    fs::write(&ref_path, "旧版本发布说明：包含旧代号 AlphaOne。").expect("write reference file");

    let managed_path = workspace.path().join("managed-doc.md");
    fs::write(&managed_path, "# 托管文档\n初始正文内容。\n").expect("write managed file");

    let core = open_core(&data_dir);

    let ref_captured = core
        .capture_file(CaptureFileInput {
            path: ref_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Reference),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture reference file");
    let managed_captured = core
        .capture_file(CaptureFileInput {
            path: managed_path.to_string_lossy().into_owned(),
            storage_mode: Some(StorageMode::Managed),
            enqueue_parse: true,
            ..CaptureFileInput::default()
        })
        .expect("capture managed file");
    drain_jobs(&core);

    // Modify reference file on disk, then trigger manual re-analysis.
    fs::write(&ref_path, "新版本发布说明：已升级为新代号 BetaTwo。")
        .expect("update reference file");

    let triggered = core
        .reanalyze_item(&ref_captured.item.id)
        .expect("reanalyze reference file");
    assert_eq!(triggered.job_type, "parse_document");
    assert!(!triggered.already_active);
    assert_eq!(
        triggered.item.revision, 1,
        "enqueue must not bump revision prematurely"
    );

    // Before the worker runs, the old revision stays fully searchable.
    let before_hits = core.search("AlphaOne", 10).expect("search before reparse");
    assert!(
        before_hits
            .iter()
            .any(|item| item.id == ref_captured.item.id),
        "existing parsed content must stay searchable while re-parse is queued"
    );

    // Repeated click while parse is queued reuses the same parse job.
    let deduped = core
        .reanalyze_item(&ref_captured.item.id)
        .expect("reanalyze queued file");
    assert!(deduped.already_active);
    assert_eq!(deduped.job_id, triggered.job_id);

    drain_jobs(&core);

    let refreshed = core
        .get_item(&ref_captured.item.id)
        .expect("read refreshed item")
        .expect("refreshed item exists");
    assert_eq!(refreshed.revision, 2);
    assert!(refreshed.content.contains("BetaTwo"));
    let after_hits = core.search("BetaTwo", 10).expect("search after reparse");
    assert!(after_hits
        .iter()
        .any(|item| item.id == ref_captured.item.id));

    // Managed file re-analysis also re-parses from ObjectStore, advances revision
    // and chains embed + pipeline.
    let managed_re = core
        .reanalyze_item(&managed_captured.item.id)
        .expect("reanalyze managed file");
    assert_eq!(managed_re.job_type, "parse_document");
    assert!(!managed_re.already_active);
    drain_jobs(&core);

    let managed_after = core
        .get_item(&managed_captured.item.id)
        .expect("get managed item")
        .expect("managed item exists");
    assert_eq!(managed_after.revision, 2);
    let managed_jobs = jobs_for_item(&core, &managed_captured.item.id);
    assert_eq!(
        managed_jobs
            .iter()
            .filter(|job| job.job_type == "process_pipeline" && job.status == JobStatus::Succeeded)
            .count(),
        2,
        "managed file re-analysis runs a second pipeline pass for revision 2"
    );
}

#[test]
fn reanalyze_unchanged_folder_still_runs_fresh_embed_and_pipeline() {
    let data_dir = TempDataDir::new();
    let workspace = TempDataDir::new();
    let folder = workspace.path().join("DesignRepo");
    fs::create_dir_all(&folder).expect("mkdir");
    fs::write(
        folder.join("README.md"),
        "# Design Repo\n规范与设计稿说明。\n",
    )
    .expect("write readme");

    let core = open_core(&data_dir);
    let captured = core
        .capture_folder(CaptureFolderInput {
            path: folder.to_string_lossy().into_owned(),
            enqueue_analyze: true,
            ..CaptureFolderInput::default()
        })
        .expect("capture folder");
    drain_jobs(&core);

    let pipeline_count_before = jobs_for_item(&core, &captured.item.id)
        .into_iter()
        .filter(|job| job.job_type == "process_pipeline")
        .count();
    assert_eq!(pipeline_count_before, 1);

    // Do NOT touch any file on disk — trigger manual re-analysis.
    let re = core
        .reanalyze_item(&captured.item.id)
        .expect("reanalyze unchanged folder");
    assert_eq!(re.job_type, "analyze_folder");
    assert!(!re.already_active);

    drain_jobs(&core);

    let folder_jobs = jobs_for_item(&core, &captured.item.id);
    let pipeline_count_after = folder_jobs
        .iter()
        .filter(|job| job.job_type == "process_pipeline")
        .count();
    let embed_count_after = folder_jobs
        .iter()
        .filter(|job| job.job_type == "embed_document")
        .count();
    assert_eq!(
        pipeline_count_after, 2,
        "manual folder re-analysis must still run a fresh pipeline even when disk is unchanged"
    );
    assert_eq!(embed_count_after, 2);
    assert!(folder_jobs
        .iter()
        .all(|job| job.status == JobStatus::Succeeded));
}

#[test]
fn reanalyze_rejects_invalid_missing_and_deleted_items_and_respects_manual_category() {
    let data_dir = TempDataDir::new();
    let core = open_core(&data_dir);

    let bad = core
        .reanalyze_item("not-a-uuid")
        .expect_err("invalid id must fail");
    assert_eq!(bad.code(), ErrorCode::ValidationError);

    let missing = core
        .reanalyze_item(&uuid::Uuid::now_v7().to_string())
        .expect_err("unknown id must fail");
    assert_eq!(missing.code(), ErrorCode::ItemNotFound);

    let captured = core
        .capture_text(CaptureTextInput {
            text: "人工纠错后的条目正文。".to_owned(),
            title: Some("人工纠错条目".to_owned()),
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("capture");
    let corrected = core
        .desktop_update_item(&UpdateItemInput {
            item_id: captured.item.id.clone(),
            expected_revision: captured.item.revision,
            title: None,
            summary: None,
            category: Some("自定分类".to_owned()),
            tags: Some(vec!["人工标签".to_owned()]),
            cloud_policy: None,
        })
        .expect("correct metadata");
    assert_eq!(corrected.category.as_deref(), Some("自定分类"));
    drain_jobs(&core);

    core.reanalyze_item(&captured.item.id)
        .expect("reanalyze corrected item");
    drain_jobs(&core);
    let after = core
        .get_item(&captured.item.id)
        .expect("read after reanalyze")
        .expect("exists");
    assert_eq!(after.category.as_deref(), Some("自定分类"));
    assert_eq!(after.tags, vec!["人工标签".to_owned()]);

    core.desktop_delete_item(&captured.item.id)
        .expect("soft delete");
    let deleted = core
        .reanalyze_item(&captured.item.id)
        .expect_err("deleted item must fail");
    assert_eq!(deleted.code(), ErrorCode::ItemNotFound);
}
