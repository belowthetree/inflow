//! Reproducible before/after fixture for entity vectors.
//!
//! This is an opt-in demo generator, not a normal test: it loads the real
//! `bge-m3` ONNX model, seeds a throw-away database with a small realistic
//! catalog, indexes category/tag/narrative vectors and writes the before/after
//! comparison as JSON for the static HTML report.
//!
//! ```text
//! $env:INFOWORLD_ENTITY_DEMO = "1"
//! $env:INFOWORLD_GPU_MODEL_DIR = "<data>\models\embeddings\bge-m3"
//! cargo test -p inflow-core --test entity_demo -- --ignored --nocapture
//! ```
//!
//! Output: `target/entity-demo/result.json` (override with
//! `INFOWORLD_ENTITY_DEMO_OUT`).

#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;

use chrono::Utc;
use inflow_rag::settings::EmbeddingDevice;
use inflow_rag::{build_embedding_provider_with_models, EmbeddingProviderKind, EmbeddingSettings};
use inflow_storage::db::Db;
use inflow_storage::entity_vectors::{self, EntityEntry, EntityKind};
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

const CATALOG_LIMIT: usize = 4;

fn uuid(prefix: u8, index: u8) -> String {
    format!(
        "{:02x}{:02x}{:02x}{:02x}-1111-4111-8111-{:012x}",
        prefix, index, index, index, index
    )
}

fn main_data() -> Vec<(String, String, String, Vec<String>)> {
    let rows = [
        (1u8, "季度预算表", "预算管理", &["成本控制", "现金流"][..]),
        (2, "采购成本复盘", "预算管理", &["成本控制", "复盘"][..]),
        (3, "年度财务规划", "财务规划", &["费用优化", "现金流"][..]),
        (4, "项目复盘记录", "项目复盘", &["复盘", "里程碑"][..]),
        (5, "版本发布复盘", "项目复盘", &["复盘", "里程碑"][..]),
        (6, "欧洲旅行路线", "旅行计划", &["旅行", "预算"][..]),
        (7, "读书与课程计划", "学习方法", &["阅读", "成长"][..]),
        (8, "每周运动安排", "健康管理", &["运动"][..]),
    ];
    rows.iter()
        .map(|(index, title, category, tags)| {
            let mut all = vec![(*category).to_owned()];
            all.extend(tags.iter().map(|tag| (*tag).to_owned()));
            (
                uuid(1, *index),
                (*title).to_owned(),
                (*category).to_owned(),
                all,
            )
        })
        .collect()
}

fn narrative_rows() -> Vec<(String, String, String, Vec<String>)> {
    vec![
        (
            uuid(2, 1),
            "项目预算与成本控制".to_owned(),
            "控制研发预算与采购成本".to_owned(),
            vec![uuid(1, 1), uuid(1, 2)],
        ),
        (
            uuid(2, 2),
            "年度财务规划".to_owned(),
            "制定收入、支出与现金流计划".to_owned(),
            vec![uuid(1, 3)],
        ),
        (
            uuid(2, 3),
            "欧洲旅行路线".to_owned(),
            "规划城市、交通与住宿".to_owned(),
            vec![uuid(1, 6)],
        ),
        (
            uuid(2, 4),
            "阅读与学习计划".to_owned(),
            "安排读书与课程，记录成长".to_owned(),
            vec![uuid(1, 7)],
        ),
        (
            uuid(2, 5),
            "运动与健康管理".to_owned(),
            "安排每周运动、睡眠与体检".to_owned(),
            vec![uuid(1, 8)],
        ),
    ]
}

fn catalog() -> Vec<EntityEntry> {
    let mut entries = Vec::new();
    let mut categories: Vec<String> = Vec::new();
    let mut tags: Vec<String> = Vec::new();
    for (_, _, category, all) in main_data() {
        if !categories.contains(&category) {
            categories.push(category);
        }
        for tag in all.into_iter().skip(1) {
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
    }
    for category in categories {
        entries.push(EntityEntry {
            kind: EntityKind::Category,
            key: category.clone(),
            text: category,
        });
    }
    for tag in tags {
        entries.push(EntityEntry {
            kind: EntityKind::Tag,
            key: tag.clone(),
            text: tag,
        });
    }
    for (id, title, summary, _) in narrative_rows() {
        entries.push(EntityEntry {
            kind: EntityKind::Narrative,
            key: id,
            text: format!("{title}\n{summary}"),
        });
    }
    entries
}

fn seed(db: &Db) -> inflow_domain::Result<()> {
    let now = Utc::now().timestamp_micros();
    db.write(|transaction| {
        for (index, (id, title, category, all)) in main_data().into_iter().enumerate() {
            let tags: Vec<Value> = all.iter().skip(1).cloned().map(Value::String).collect();
            transaction
                .execute(
                    "INSERT INTO items (id, title, primary_type, security_level, cloud_policy,
                                        current_revision, created_at, updated_at, category, tags_json)
                     VALUES (?1, ?2, 'note', 'normal', 'cloud_allowed', 1, ?3, ?3, ?4, ?5)",
                    (
                        id,
                        title,
                        now + index as i64,
                        category,
                        serde_json::to_string(&tags).unwrap_or_else(|_| "[]".to_owned()),
                    ),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        }
        for (index, (id, title, summary, members)) in narrative_rows().into_iter().enumerate() {
            transaction
                .execute(
                    "INSERT INTO narratives (id, title, purpose_key, purpose, summary, status,
                                             origin, algorithm_version, revision, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, 'active', 'agent', 1, 1, ?6, ?6)",
                    (
                        id.clone(),
                        title,
                        format!("purpose-{index}"),
                        "项目/财务/旅行/学习",
                        summary,
                        now,
                    ),
                )
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            for member in members {
                transaction
                    .execute(
                        "INSERT INTO narrative_items (narrative_id, item_id, added_at)
                         VALUES (?1, ?2, ?3)",
                        (id.clone(), member, now),
                    )
                    .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            }
        }
        Ok(())
    })
}

fn run() {
    if std::env::var("INFOWORLD_ENTITY_DEMO").as_deref() != Ok("1") {
        eprintln!("skipped: set INFOWORLD_ENTITY_DEMO=1 to generate the before/after fixture");
        return;
    }
    let Some(model_dir) = std::env::var_os("INFOWORLD_GPU_MODEL_DIR").map(PathBuf::from) else {
        panic!("set INFOWORLD_GPU_MODEL_DIR to the downloaded bge-m3 directory");
    };
    let Some(models_root) = model_dir.parent() else {
        panic!("the model directory must be <models>/embeddings/bge-m3");
    };
    assert!(
        model_dir.join("onnx/model_int8.onnx").is_file(),
        "missing model weights at {}",
        model_dir.display()
    );

    let settings = EmbeddingSettings::from_parts(
        EmbeddingProviderKind::BuiltinOnnx,
        "bge-m3",
        1024,
        "",
        "",
        30.0,
        EmbeddingDevice::Auto,
    )
    .expect("valid built-in embedding settings");
    let embedder = build_embedding_provider_with_models(&settings, Some(models_root))
        .expect("load the built-in embedding provider");
    assert!(embedder.available(), "the bge-m3 model is not complete");

    let dir = TempDataDir::new();
    let db = Db::open(dir.path().join("infoworld.db")).expect("open the demo database");
    seed(&db).expect("seed the demo catalog");
    let entries = catalog();
    let written =
        entity_vectors::index_entities(&db, embedder.as_ref(), &entries).expect("index entities");
    assert_eq!(written, entries.len());

    let queries = ["预算", "省钱", "出行安排", "读书学习", "运动健康"];
    let mut before_after = Vec::new();
    let narrative_titles: std::collections::BTreeMap<String, String> = narrative_rows()
        .into_iter()
        .map(|(id, title, _, _)| (id, title))
        .collect();
    for query in queries {
        let mut before = serde_json::Map::new();
        let mut after = serde_json::Map::new();
        for kind in EntityKind::ALL {
            let before_hits = keyword_hits(&db, kind, query).expect("keyword hits");
            let after_hits = entity_vectors::search_entities(
                &db,
                embedder.as_ref(),
                query,
                kind,
                CATALOG_LIMIT as u32,
            )
            .expect("semantic hits");
            before.insert(
                kind.as_str().to_owned(),
                Value::Array(before_hits.into_iter().collect()),
            );
            after.insert(
                kind.as_str().to_owned(),
                Value::Array(
                    after_hits
                        .into_iter()
                        .map(|hit| {
                            let label = match kind {
                                EntityKind::Narrative => narrative_titles
                                    .get(&hit.key)
                                    .cloned()
                                    .unwrap_or_else(|| hit.key.clone()),
                                _ => hit.key.clone(),
                            };
                            json!({
                                "key": hit.key,
                                "label": label,
                                "score": (hit.score * 1000.0).round() / 1000.0,
                            })
                        })
                        .collect(),
                ),
            );
        }
        before_after.push(json!({
            "query": query,
            "before": before,
            "after": after,
        }));
    }

    let report = json!({
        "generated_at": Utc::now().to_rfc3339(),
        "model": {
            "provider": embedder.provider_id(),
            "name": embedder.model(),
            "dimensions": embedder.dimensions(),
            "device": embedder.device_report().and_then(|report| report.active).unwrap_or("unknown"),
        },
        "catalog": {
            "categories": entries.iter().filter(|entry| entry.kind == EntityKind::Category).count(),
            "tags": entries.iter().filter(|entry| entry.kind == EntityKind::Tag).count(),
            "narratives": entries.iter().filter(|entry| entry.kind == EntityKind::Narrative).count(),
        },
        "queries": before_after,
    });

    let output = std::env::var_os("INFOWORLD_ENTITY_DEMO_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/entity-demo/result.json")
        });
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent).expect("create the demo output directory");
    }
    std::fs::write(
        &output,
        serde_json::to_string_pretty(&report).expect("encode report"),
    )
    .expect("write the demo report");
    println!("DEMO_OUTPUT={}", output.display());
}

fn keyword_hits(db: &Db, kind: EntityKind, query: &str) -> inflow_domain::Result<Vec<Value>> {
    db.read(|connection| {
        let sql = match kind {
            EntityKind::Category => {
                "SELECT DISTINCT category FROM items
                 WHERE category IS NOT NULL AND instr(lower(category), lower(?1)) > 0
                   AND deleted_at IS NULL AND security_level <> 'secret'
                 ORDER BY category"
            }
            EntityKind::Tag => {
                "SELECT DISTINCT tag.value FROM items, json_each(items.tags_json) AS tag
                 WHERE instr(lower(tag.value), lower(?1)) > 0
                   AND items.deleted_at IS NULL AND items.security_level <> 'secret'
                 ORDER BY tag.value"
            }
            EntityKind::Narrative => {
                "SELECT id, title FROM narratives
                 WHERE instr(lower(title), lower(?1)) > 0
                    OR instr(lower(summary), lower(?1)) > 0
                 ORDER BY title"
            }
        };
        let mut statement = connection
            .prepare(sql)
            .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
        let mut hits = Vec::new();
        if kind == EntityKind::Narrative {
            let rows = statement
                .query_map([query], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            for row in rows {
                let (key, label) =
                    row.map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
                hits.push(json!({"key": key, "label": label, "match": "关键词"}));
            }
        } else {
            let rows = statement
                .query_map([query], |row| row.get::<_, String>(0))
                .map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
            for row in rows {
                let label =
                    row.map_err(|error| inflow_domain::IwError::storage(error.to_string()))?;
                hits.push(json!({"key": label, "label": label, "match": "关键词"}));
            }
        }
        Ok(hits)
    })
}

/// Opt-in: it needs the downloaded bge-m3 model and writes a JSON report, so it
/// is ignored by the normal gate instead of passing without doing anything.
#[test]
#[ignore = "opt-in demo generator: set INFOWORLD_ENTITY_DEMO=1 and INFOWORLD_GPU_MODEL_DIR"]
fn generate_entity_vector_before_after_demo() {
    run();
}
