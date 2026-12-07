//! Integration tests for the L2 `folder_synthesis` pipeline stage.

use std::sync::{Arc, Mutex};

use chrono::Utc;
use iw_domain::enums::{CloudPolicy, ItemFormat, ItemType, JobType, SecurityLevel, SourceKind};
use iw_domain::ids::{DocumentId, ItemId, SourceId};
use iw_domain::models::{Document, Item, JsonMap, Source};
use iw_domain::validate::utc_now;
use iw_jobs::JobQueue;
use iw_pipeline::folder_synthesis::FolderSynthesisStage;
use iw_pipeline::registry::PipelineRegistry;
use iw_pipeline::runner::{PipelineOutcome, PipelineRunner};
use iw_pipeline::settings::default_settings;
use iw_rag::{ChatProvider, ChatReply};
use iw_storage::db::Db;
use iw_storage::folders::{
    self, FolderKind, FolderScanStatus, NewFolderSnapshot,
};
use iw_storage::repositories;
use iw_testkit::TempDataDir;

struct RecordingChatProvider {
    reply: String,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ChatProvider for RecordingChatProvider {
    fn provider_id(&self) -> &str {
        "fake-cloud"
    }

    fn model(&self) -> &str {
        "fake-model"
    }

    fn supports_tools(&self) -> bool {
        false
    }

    fn available(&self) -> bool {
        true
    }

    fn chat(
        &self,
        messages: &[JsonMap],
        _tools: Option<&[JsonMap]>,
    ) -> iw_domain::Result<ChatReply> {
        let combined = messages
            .iter()
            .filter_map(|m| m.get("content").and_then(|v| v.as_str()))
            .collect::<Vec<_>>()
            .join("\n");
        self.prompts.lock().expect("lock").push(combined);
        Ok(ChatReply {
            text: Some(self.reply.clone()),
            tool_calls: Vec::new(),
        })
    }
}

fn seed_folder_with_snapshot(db: &Db, cloud_policy: CloudPolicy, root_path: &str) -> ItemId {
    let now = utc_now();
    let item_id = ItemId::new_v7();
    let item = Item::from_parts(
        item_id,
        "DemoRepo",
        ItemType::Folder,
        SecurityLevel::Normal,
        cloud_policy,
        1,
        now,
        now,
        Some("L1 规则摘要"),
        None,
        Some("文件夹"),
        &[],
        Some(ItemFormat::Folder.as_str()),
    )
    .expect("item");
    let source = Source::new(SourceId::new_v7(), item_id, SourceKind::Folder, root_path)
        .expect("source");
    let doc = Document::from_parts(
        DocumentId::new_v7(),
        item_id,
        1,
        "# DemoRepo\n\n## [文件] README.md\nRust 桌面应用。",
        "core.folder",
        "1",
        &"a".repeat(64),
        now,
        Some("folder:DemoRepo"),
    )
    .expect("doc");

    db.write(|tx| {
        repositories::insert_item(tx, &item)?;
        repositories::add_source(tx, &source)?;
        repositories::add_document(tx, &doc, item.title())?;
        folders::upsert_snapshot_with_entries(
            tx,
            &NewFolderSnapshot {
                item_id,
                revision: 1,
                root_path: root_path.to_owned(),
                fingerprint: "b".repeat(64),
                folder_kind: FolderKind::CodeRepo,
                scan_status: FolderScanStatus::Complete,
                total_files: 12,
                total_dirs: 3,
                total_bytes: 12_000,
                indexed_files: 12,
                sampled_files: 2,
                skipped_ignored: 1,
                skipped_unreadable: 0,
                max_depth_reached: 2,
                latest_mtime: Some(now),
                stats_json: r#"{"tech_signals":["Rust"]}"#.to_owned(),
                analysis_json: None,
                diff_json: None,
                scanned_at: now,
            },
            &[],
        )?;
        Ok(())
    })
    .expect("seed folder");
    item_id
}

#[test]
fn folder_synthesis_runs_for_cloud_allowed_folder_without_sending_root_path() {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("db"));
    let queue = JobQueue::new(Arc::clone(&db));

    let secret_root = r"C:\Users\TopSecretUser\PrivateWorkspace\DemoRepo";
    let item_id = seed_folder_with_snapshot(&db, CloudPolicy::CloudAllowed, secret_root);

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let provider: Arc<dyn ChatProvider> = Arc::new(RecordingChatProvider {
        reply: r#"{
            "overview": "这是一个基于 Rust 的本地优先桌面应用代码库。",
            "purpose": "桌面客户端开发与构建",
            "structureNotes": [{"path": "crates/", "role": "核心后端"}],
            "keyFindings": ["使用 SQLite 持久化"],
            "recommendedFiles": [{"path": "README.md", "reason": "项目总览"}]
        }"#
        .to_owned(),
        prompts: Arc::clone(&prompts),
    });

    let mut registry = PipelineRegistry::new();
    registry.register(FolderSynthesisStage::new()).expect("register");
    let settings = default_settings(&registry.definitions());
    let runner = PipelineRunner::new(Arc::clone(&db), registry, settings, Some(provider), true);

    queue
        .enqueue(item_id, JobType::ProcessPipeline, 0, 3, None, Utc::now())
        .expect("enqueue");
    let job = queue
        .claim_next(Utc::now(), 300, None)
        .expect("claim")
        .expect("job");

    let outcome = runner.execute(&job).expect("run stage");
    assert_eq!(outcome, PipelineOutcome::Completed);

    // Prompt MUST NOT contain the absolute root path or host username.
    let sent = prompts.lock().expect("lock");
    assert_eq!(sent.len(), 1);
    assert!(!sent[0].contains("TopSecretUser"));
    assert!(!sent[0].contains("PrivateWorkspace"));

    // Snapshot analysis_json and item summary MUST be persisted.
    let (snap, item) = db
        .read(|conn| {
            Ok((
                folders::latest_snapshot_for_item(conn, item_id)?,
                repositories::get_item(conn, item_id, false)?,
            ))
        })
        .expect("read back");
    let analysis_raw = snap.expect("snap").analysis_json.expect("analysis_json");
    assert!(analysis_raw.contains("本地优先桌面应用"));
    assert_eq!(
        item.expect("item").summary(),
        Some("这是一个基于 Rust 的本地优先桌面应用代码库。")
    );
}

#[test]
fn folder_synthesis_skips_local_only_folder_and_non_folder_items() {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.path().join("infoworld.db")).expect("db"));
    let queue = JobQueue::new(Arc::clone(&db));

    let local_folder =
        seed_folder_with_snapshot(&db, CloudPolicy::LocalOnly, r"E:\LocalOnlyFolder");
    let note_id = ItemId::new_v7();
    let note = Item::new(note_id, "普通笔记").expect("note");
    db.write(|tx| repositories::insert_item(tx, &note))
        .expect("insert note");

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let provider: Arc<dyn ChatProvider> = Arc::new(RecordingChatProvider {
        reply: "{}".to_owned(),
        prompts: Arc::clone(&prompts),
    });

    let mut registry = PipelineRegistry::new();
    registry.register(FolderSynthesisStage::new()).expect("register");
    let settings = default_settings(&registry.definitions());
    let runner = PipelineRunner::new(Arc::clone(&db), registry, settings, Some(provider), true);

    for (target, expected_reason) in [
        (local_folder, "cloud_policy_denied"),
        (note_id, "not_a_folder"),
    ] {
        queue
            .enqueue(target, JobType::ProcessPipeline, 0, 3, None, Utc::now())
            .expect("enqueue");
        let job = queue
            .claim_next(Utc::now(), 300, None)
            .expect("claim")
            .expect("job");
        let outcome = runner.execute(&job).expect("run");
        assert_eq!(outcome, PipelineOutcome::Completed);
        let snap = db
            .read(|conn| iw_pipeline::store::load_snapshot(conn, &job.id().to_string()))
            .expect("read snapshot")
            .expect("snapshot");
        assert_eq!(snap.stage_runs.len(), 1);
        assert_eq!(snap.stage_runs[0].status, "skipped");
        assert_eq!(
            snap.stage_runs[0]
                .result
                .get("reason")
                .and_then(|v| v.as_str()),
            Some(expected_reason)
        );
    }

    assert!(
        prompts.lock().expect("lock").is_empty(),
        "neither local_only folder nor plain note may invoke remote provider"
    );
}
