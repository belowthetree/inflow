//! End-to-end 3D model capture, parsing, snapshot persistence, hydration,
//! hybrid search, presentation grounding, and `resolve_item_snapshot` tests.

use inflow_core::dto::{CaptureFileInput, HybridSearchInput};
use inflow_core::IwCore;
use inflow_domain::enums::{ItemFormat, ItemType};
use inflow_domain::ErrorCode;
use inflow_testkit::TempDataDir;
use serde_json::json;

fn sample_ascii_fbx_cube() -> Vec<u8> {
    br#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
    Creator: "inflow E2E Test Rig"
}
Objects:  {
    Geometry: 100, "Geometry::MechChassis", "Mesh" {
        Vertices: *24 {
            a: -1,-1,1, 1,-1,1, 1,1,1, -1,1,1, -1,-1,-1, 1,-1,-1, 1,1,-1, -1,1,-1
        }
        PolygonVertexIndex: *24 {
            a: 0,1,2,-4, 5,4,7,-7, 4,0,3,-8, 1,5,6,-3, 3,2,6,-8, 4,5,1,-1
        }
    }
    Model: 200, "Model::TitanMech", "Mesh" {
        Version: 232
    }
    Material: 300, "Material::TitaniumCoat", "" {
        Version: 102
        ShadingModel: "phong"
        Properties70:  {
            P: "DiffuseColor", "Color", "", "A",0.22,0.45,0.72
        }
    }
    AnimationStack: 400, "AnimStack::CombatReady", "" {
        Properties70:  {
            P: "LocalStart", "KTime", "Time", "",0
            P: "LocalStop", "KTime", "Time", "",46186158000
        }
    }
}
Connections:  {
    C: "OO",100,200
    C: "OO",300,200
    C: "OO",200,0
}
"#
    .to_vec()
}

#[test]
fn capture_parse_hydrate_search_and_resolve_fbx_snapshot_end_to_end() {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(&dir.join("data"))).expect("open core");

    // Configure 2x2 contact sheet via desktop parsing settings API.
    let mut parsing = core
        .desktop_parsing_settings()
        .expect("read default settings");
    assert_eq!(parsing.model_renderer, "auto");
    assert_eq!(parsing.model_snapshot_size, "640");
    assert_eq!(parsing.model_snapshot_views, "single");
    parsing.model_snapshot_size = "512".to_owned();
    parsing.model_snapshot_views = "sheet".to_owned();
    let updated = core
        .desktop_update_parsing_settings(&parsing)
        .expect("save updated 3d parsing settings");
    assert_eq!(updated.model_snapshot_size, "512");
    assert_eq!(updated.model_snapshot_views, "sheet");

    let status = core.desktop_parsing_status().expect("read parsing status");
    assert_eq!(status.model3d.engine, "builtin-software");
    assert!(status.model3d.available);

    // Capture a real .fbx file on disk.
    let fbx_path = dir.join("titan_mech.fbx");
    std::fs::write(&fbx_path, sample_ascii_fbx_cube()).expect("write fbx fixture");

    let mut input = CaptureFileInput::new(fbx_path.to_string_lossy().into_owned());
    input.enqueue_parse = true;
    let captured = core.capture_file(input).expect("capture fbx file");
    assert_eq!(captured.item.primary_type, ItemType::Model3d);
    assert_eq!(captured.item.format, Some(ItemFormat::Model3d));
    assert_eq!(captured.item.category.as_deref(), Some("3D 模型"));
    assert_eq!(
        captured
            .item
            .asset_preview
            .as_ref()
            .map(|p| p.preview_kind.as_str()),
        Some("model3d")
    );
    assert!(captured.job_id.is_some());

    // Process queued parse/embed/pipeline jobs.
    core.process_jobs(20).expect("process jobs");

    // 1. Detail read hydrates primary snapshot, all snapshots, and 3D summary.
    let item = core
        .get_item(&captured.item.id)
        .expect("get item")
        .expect("item exists");
    assert!(item.content.contains("TitanMech"));
    assert!(item.content.contains("TitaniumCoat"));
    assert!(item.content.contains("CombatReady"));

    let primary = item
        .snapshot_preview
        .as_ref()
        .expect("primary snapshot must be hydrated");
    assert_eq!(primary.role, "primary");
    assert_eq!(primary.kind, "model_3d");
    assert_eq!(primary.mime_type, "image/png");
    assert_eq!(primary.width, 512);
    assert_eq!(primary.height, 512);

    let all_snaps = item.snapshots.as_ref().expect("all snapshots hydrated");
    assert_eq!(all_snaps.len(), 2);
    assert_eq!(all_snaps[0].role, "primary");
    assert_eq!(all_snaps[1].role, "contact_sheet");

    let summary = item.model_summary.as_ref().expect("model_summary hydrated");
    assert_eq!(summary.model_format, "FBX 7.4 (ASCII)");
    assert_eq!(summary.triangle_count, 12);
    assert_eq!(summary.material_count, 1);
    assert_eq!(summary.animation_count, 1);

    // 2. List & FTS search hydrate snapshots in batch.
    let listed = core.list(10, 0).expect("list items");
    assert_eq!(listed.len(), 1);
    assert_eq!(
        listed[0].snapshot_preview.as_ref().map(|s| &s.snapshot_id),
        Some(&primary.snapshot_id)
    );

    let found = core.search("TitaniumCoat", 10).expect("fts search");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].id, captured.item.id);
    assert!(found[0].snapshot_preview.is_some());

    // 3. Desktop hybrid search hydrates `snapshotPreview` & `modelSummary`.
    let hybrid = core
        .desktop_search_hybrid(&HybridSearchInput {
            query: "CombatReady".to_owned(),
            limit: Some(10),
            mode: Some("fts".to_owned()),
            category: None,
            tags: None,
            updated_after: None,
            updated_before: None,
        })
        .expect("desktop hybrid search");
    assert_eq!(hybrid.hits.len(), 1);
    assert_eq!(
        hybrid.hits[0]
            .snapshot_preview
            .as_ref()
            .map(|s| s.snapshot_id.as_str()),
        Some(primary.snapshot_id.as_str())
    );
    assert_eq!(
        hybrid.hits[0]
            .model_summary
            .as_ref()
            .map(|m| m.triangle_count),
        Some(12)
    );

    // 4. Semantic presentation grounding hydrates `snapshotPreview` & `modelSummary` in `itemsById`.
    let presentation_args = json!({
        "title": "3D 模型结果",
        "layout_hint": "cards",
        "sections": [{
            "kind": "cards",
            "items": [{ "item_id": captured.item.id }]
        }]
    })
    .as_object()
    .cloned()
    .expect("json map");
    let grounded = core
        .validate_presentation(&presentation_args)
        .expect("ground presentation");
    let card_item = &grounded["itemsById"][&captured.item.id];
    assert_eq!(
        card_item["snapshotPreview"]["snapshotId"],
        json!(primary.snapshot_id)
    );
    assert_eq!(card_item["modelSummary"]["triangleCount"], json!(12));

    // 5. Controlled snapshot resolution + thumbnail generation.
    let resolved = core
        .resolve_item_snapshot(&captured.item.id, &primary.snapshot_id)
        .expect("resolve primary snapshot");
    assert_eq!(resolved.mime_type, "image/png");
    assert_eq!(resolved.preview_kind, "image");
    assert!(resolved.path.is_file());

    let (thumb_bytes, thumb_mime) = core
        .read_asset_thumbnail(&resolved)
        .expect("generate snapshot thumbnail");
    assert_eq!(thumb_mime, "image/jpeg");
    assert!(thumb_bytes.len() > 200);

    // 6. Security checks: bad UUIDs, wrong ownership, and soft-deleted items are refused.
    let bad_uuid = core
        .resolve_item_snapshot("not-a-uuid", &primary.snapshot_id)
        .expect_err("invalid uuid rejected");
    assert_eq!(bad_uuid.code(), ErrorCode::ValidationError);

    let other_item = core
        .capture_text(inflow_core::dto::CaptureTextInput {
            text: "unrelated note".to_owned(),
            title: Some("Other".to_owned()),
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("capture second item");
    let wrong_owner = core
        .resolve_item_snapshot(&other_item.item.id, &primary.snapshot_id)
        .expect_err("cross-item snapshot access must be rejected");
    assert_eq!(wrong_owner.code(), ErrorCode::ItemNotFound);

    core.desktop_delete_item(&captured.item.id)
        .expect("soft-delete item");
    let deleted = core
        .resolve_item_snapshot(&captured.item.id, &primary.snapshot_id)
        .expect_err("soft-deleted item snapshot must not be served");
    assert_eq!(deleted.code(), ErrorCode::ItemNotFound);
}
