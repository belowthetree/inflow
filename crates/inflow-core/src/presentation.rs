//! Semantic agent presentation validation and SQLite grounding (`ui_present`).
//!
//! The agent supplies semantic content, verified references and lightweight
//! display preferences (`auto`, `cards`/`card`, `text`, `media`, `compare`,
//! `timeline`); the core grounds all `item_id`s and `folder_entry_id`s against
//! SQLite, masks secret plaintext, and lets the desktop application decide the
//! concrete layout by surface (`main` vs `quick-search`), item types and counts.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use chrono::SecondsFormat;
use inflow_agent::PresentationPort;
use inflow_domain::enums::{ItemType, SecurityLevel, SourceKind};
use inflow_domain::ids::ItemId;
use inflow_domain::models::JsonMap;
use inflow_domain::{IwError, Locale, Result};
use inflow_storage::db::Db;
use inflow_storage::folders::{
    self, FolderEntryKind, FolderEntryQuery, FolderEntryRecord, FolderEntrySort, FolderSampleStatus,
};
use inflow_storage::{repositories, vault};
use serde_json::{json, Value};

use crate::asset_preview::{
    best_asset_preview_for_item, model_summary_from_snapshot, safe_source_label,
    snapshot_preview_from_row,
};
use crate::folder::folder_card_summary_from_snapshot;

pub const MAX_SECTIONS_PER_PRESENTATION: usize = 12;
pub const MAX_ITEMS_PER_SECTION: usize = 20;
pub const MAX_EXPANDED_FOLDER_ENTRIES: usize = 6;
pub const MAX_FOLLOWUPS: usize = 6;

const LAYOUT_HINTS: [&str; 6] = ["auto", "cards", "text", "media", "compare", "timeline"];
const ITEM_DISPLAY_HINTS: [&str; 5] = ["auto", "card", "text", "media", "compact"];
const SECTION_KINDS: [&str; 9] = [
    "summary",
    "highlights",
    "cards",
    "text_list",
    "media",
    "compare",
    "timeline",
    "relations",
    "followups",
];

/// Desktop presentation port backed by the embedded SQLite database.
pub(crate) struct CorePresentationPort {
    db: Arc<Db>,
}

impl CorePresentationPort {
    #[must_use]
    pub(crate) fn new(db: Arc<Db>) -> Self {
        Self { db }
    }
}

impl crate::core::IwCore {
    /// Validate and ground a semantic presentation payload against this core's database.
    pub fn validate_presentation(&self, arguments: &JsonMap) -> Result<Value> {
        validate_declarative_presentation(self.db(), arguments)
    }
}

impl PresentationPort for CorePresentationPort {
    fn validate_presentation(&self, arguments: &JsonMap) -> Result<Value> {
        validate_declarative_presentation(&self.db, arguments)
    }
}

/// Hydrate a batch of item ids into safe, non-secret `VerifiedItemSummary` JSON objects.
///
/// Unknown, malformed or soft-deleted item ids are omitted silently so a model
/// hallucination can never fabricate a clickable card or leak deleted items.
pub(crate) fn hydrate_verified_items(
    db: &Db,
    raw_ids: &[String],
) -> Result<HashMap<String, Value>> {
    let mut parsed_ids = Vec::new();
    let mut seen = BTreeSet::new();
    for raw in raw_ids {
        if let Ok(id) = ItemId::parse(raw, "item_id") {
            if seen.insert(id) {
                parsed_ids.push(id);
            }
        }
    }
    if parsed_ids.is_empty() {
        return Ok(HashMap::new());
    }

    db.snapshot(|conn| {
        let items = repositories::items_by_ids(conn, &parsed_ids, false)?;
        let active_ids: Vec<ItemId> = items.iter().map(|item| item.id()).collect();
        let sources_map = repositories::sources_for_items(conn, &active_ids)?;
        let assets_map = repositories::assets_for_items(conn, &active_ids)?;
        let secret_ids = vault::items_with_secret(conn, &active_ids)?;
        let non_secret_ids: Vec<ItemId> = items
            .iter()
            .filter(|item| {
                item.security_level() != SecurityLevel::Secret && !secret_ids.contains(&item.id())
            })
            .map(inflow_domain::models::Item::id)
            .collect();
        let mut linked_map = crate::webpage::hydrate_linked_webpages_map(conn, &non_secret_ids)?;
        let item_snaps =
            inflow_storage::snapshots::latest_primary_snapshots_for_items(conn, &active_ids)?;

        let mut hydrated = HashMap::with_capacity(items.len());
        for item in items {
            let id = item.id();
            let id_str = id.to_string();
            let sources = sources_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            let source_kind = sources
                .first()
                .map_or("text", |source| source.kind().as_str());
            let source_url = sources.first().and_then(|source| {
                if source.kind() == SourceKind::Url {
                    Some(source.uri().to_owned())
                } else {
                    None
                }
            });
            let source_location = safe_source_label(&item, sources);
            let assets = assets_map.get(&id).map(Vec::as_slice).unwrap_or(&[]);
            let asset_preview = best_asset_preview_for_item(item.primary_type(), assets);
            let snapshot_preview = item_snaps.get(&id).map(snapshot_preview_from_row);
            let model_summary = item_snaps.get(&id).and_then(model_summary_from_snapshot);
            let has_secret = secret_ids.contains(&id);
            let linked_webpages = if !has_secret && item.security_level() != SecurityLevel::Secret {
                linked_map.remove(&id).filter(|list| !list.is_empty())
            } else {
                None
            };
            let folder_summary = if item.primary_type() == ItemType::Folder
                && !has_secret
                && item.security_level() != SecurityLevel::Secret
            {
                folders::latest_snapshot_for_item(conn, id)?
                    .map(|snap| folder_card_summary_from_snapshot(&snap, item.summary()))
            } else {
                None
            };

            hydrated.insert(
                id_str.clone(),
                json!({
                    "itemId": id_str,
                    "title": item.title(),
                    "primaryType": item.primary_type().as_str(),
                    "format": item.format().map(|format| format.as_str()),
                    "category": item.category(),
                    "tags": item.tags(),
                    "sourceKind": source_kind,
                    "sourceLocation": source_location,
                    "sourceUrl": source_url,
                    "hasSecret": has_secret,
                    "cloudPolicy": item.cloud_policy().as_str(),
                    "securityLevel": item.security_level().as_str(),
                    "updatedAt": item.updated_at().to_rfc3339_opts(SecondsFormat::Micros, false),
                    "assetPreview": asset_preview,
                    "snapshotPreview": snapshot_preview,
                    "modelSummary": model_summary,
                    "folderSummary": folder_summary,
                    "linkedWebpages": linked_webpages,
                }),
            );
        }
        Ok(hydrated)
    })
}

type HydratedFolderEntries = (HashMap<String, Value>, HashMap<String, Vec<String>>);

/// Hydrate verified folder entry references (`folder_entry_ids` + `expand_children`)
/// bounded to real, non-secret folder entries belonging to verified `item_id`s.
fn hydrate_verified_folder_entries(
    db: &Db,
    verified_items: &HashMap<String, Value>,
    requested_entries: &[(String, String)],
    expand_parent_ids: &[String],
) -> Result<HydratedFolderEntries> {
    let mut entries_by_id: HashMap<String, Value> = HashMap::new();
    let mut expanded_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    if requested_entries.is_empty() && expand_parent_ids.is_empty() {
        return Ok((entries_by_id, expanded_by_parent));
    }

    db.snapshot(|conn| {
        for (parent_item_id, raw_entry_id) in requested_entries {
            let Some(item_meta) = verified_items.get(parent_item_id) else {
                continue;
            };
            if is_secret_verified(item_meta) {
                continue;
            }
            let Ok(entry_uuid) = uuid::Uuid::parse_str(raw_entry_id.trim()) else {
                continue;
            };
            let canonical_eid = entry_uuid.hyphenated().to_string();
            let Some(record) = folders::get_entry_by_id(conn, &canonical_eid)? else {
                continue;
            };
            if record.item_id.to_string() != *parent_item_id {
                continue;
            }
            entries_by_id.insert(canonical_eid, folder_entry_json(parent_item_id, &record));
        }

        let mut seen_parents = BTreeSet::new();
        for parent_id in expand_parent_ids {
            if !seen_parents.insert(parent_id.clone()) {
                continue;
            }
            let Some(item_meta) = verified_items.get(parent_id) else {
                continue;
            };
            if is_secret_verified(item_meta)
                || item_meta.get("primaryType").and_then(Value::as_str) != Some("folder")
            {
                continue;
            }
            let Ok(parsed_id) = ItemId::parse(parent_id, "item_id") else {
                continue;
            };
            let Some(snap) = folders::latest_snapshot_for_item(conn, parsed_id)? else {
                continue;
            };
            let page = folders::list_entries(
                conn,
                &snap.id,
                &FolderEntryQuery {
                    parent_path: None,
                    search: None,
                    format_family: None,
                    entry_kind: Some(FolderEntryKind::File),
                    sort: FolderEntrySort::Importance,
                    limit: MAX_EXPANDED_FOLDER_ENTRIES as u32,
                    offset: 0,
                },
            )?;
            let mut ids_for_parent = Vec::new();
            for record in page.entries {
                if record.sample_status == FolderSampleStatus::SkippedSecret {
                    continue;
                }
                let eid = record.id.clone();
                entries_by_id
                    .entry(eid.clone())
                    .or_insert_with(|| folder_entry_json(parent_id, &record));
                ids_for_parent.push(eid);
            }
            if !ids_for_parent.is_empty() {
                expanded_by_parent.insert(parent_id.clone(), ids_for_parent);
            }
        }
        Ok((entries_by_id, expanded_by_parent))
    })
}

fn is_secret_verified(meta: &Value) -> bool {
    meta.get("hasSecret").and_then(Value::as_bool) == Some(true)
        || meta.get("securityLevel").and_then(Value::as_str) == Some("secret")
}

fn folder_entry_json(parent_item_id: &str, record: &FolderEntryRecord) -> Value {
    let is_secret_entry = record.sample_status == FolderSampleStatus::SkippedSecret;
    let kind = if record.entry_kind == FolderEntryKind::Dir {
        "directory"
    } else {
        record.format_family.as_str()
    };
    let has_preview = !is_secret_entry
        && matches!(
            record
                .extension
                .as_deref()
                .map(str::to_ascii_lowercase)
                .as_deref(),
            Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp")
        );
    let excerpt = if is_secret_entry {
        None
    } else {
        record
            .excerpt
            .as_deref()
            .map(|text| clip_str(text, 160))
            .filter(|s| !s.is_empty())
    };
    json!({
        "entryId": record.id,
        "itemId": parent_item_id,
        "path": record.relative_path,
        "name": record.name,
        "kind": kind,
        "extension": record.extension,
        "sizeBytes": record.size_bytes,
        "excerpt": excerpt,
        "hasPreview": has_preview,
    })
}

/// Validate and hydrate a semantic `AgentPresentation` (schema v2).
///
/// Accepts semantic v2 payloads (`title`, `summary`, `layout_hint`/`layoutHint`,
/// `items`, `sections`, `followups`) as well as legacy v1 `blocks` payloads,
/// dropping any historical `widget_slot` blocks and hallucinated ids.
pub fn validate_declarative_presentation(db: &Db, arguments: &JsonMap) -> Result<Value> {
    let title = optional_clipped(arguments.get("title"), 200);
    let summary = optional_clipped(
        arguments
            .get("summary")
            .or_else(|| arguments.get("subtitle")),
        1_000,
    );
    let layout_hint = parse_layout_hint(
        arguments
            .get("layout_hint")
            .or_else(|| arguments.get("layoutHint"))
            .or_else(|| arguments.get("layout")),
    )?;

    let mut raw_sections: Vec<Value> = Vec::new();
    let mut top_followups: Vec<Value> = Vec::new();

    if let Some(sections) = arguments.get("sections").and_then(Value::as_array) {
        if sections.len() > MAX_SECTIONS_PER_PRESENTATION {
            return Err(IwError::validation(
                "sections",
                format!("sections must contain at most {MAX_SECTIONS_PER_PRESENTATION} items"),
            ));
        }
        raw_sections.extend(sections.iter().cloned());
    } else if let Some(blocks) = arguments.get("blocks").and_then(Value::as_array) {
        if blocks.len() > MAX_SECTIONS_PER_PRESENTATION {
            return Err(IwError::validation(
                "blocks",
                format!("blocks must contain at most {MAX_SECTIONS_PER_PRESENTATION} items"),
            ));
        }
        for block in blocks {
            if block.get("type").and_then(Value::as_str) == Some("followup_queries") {
                if let Some(queries) = block.get("queries").and_then(Value::as_array) {
                    top_followups.extend(queries.iter().cloned());
                }
                continue;
            }
            if let Some(converted) = convert_v1_block_to_section(block) {
                raw_sections.push(converted);
            }
        }
    }

    if raw_sections.is_empty() {
        if let Some(items) = arguments.get("items").and_then(Value::as_array) {
            if !items.is_empty() {
                raw_sections.push(json!({
                    "kind": if layout_hint == "media" { "media" } else if layout_hint == "text" { "text_list" } else { "cards" },
                    "displayHint": normalize_item_display_hint(Some(&Value::String(layout_hint.clone()))),
                    "items": items,
                }));
            }
        }
    }

    if let Some(followups) = arguments.get("followups").and_then(Value::as_array) {
        top_followups.extend(followups.iter().cloned());
    }

    // Collect every candidate item id across top-level shortcut items + sections.
    let mut candidate_ids = Vec::new();
    for section in &raw_sections {
        collect_item_ids_from_section(section, &mut candidate_ids);
    }
    if candidate_ids.is_empty() && raw_sections.is_empty() && summary.is_none() {
        return Err(IwError::validation(
            "sections",
            "presentation must provide summary, items, or sections",
        ));
    }

    let verified = hydrate_verified_items(db, &candidate_ids)?;
    let (requested_entries, expand_parents) = collect_folder_requests(&raw_sections, &verified);
    let (folder_entries_by_id, expanded_by_parent) =
        hydrate_verified_folder_entries(db, &verified, &requested_entries, &expand_parents)?;

    let mut clean_sections = Vec::with_capacity(raw_sections.len() + 1);
    for (index, raw_section) in raw_sections.iter().enumerate() {
        if let Some(section) = sanitize_section(
            raw_section,
            index,
            &verified,
            &folder_entries_by_id,
            &expanded_by_parent,
        )? {
            clean_sections.push(section);
        }
    }

    let clean_followups = sanitize_followups(&top_followups);
    if clean_sections.is_empty() && summary.is_none() && clean_followups.is_empty() {
        return Err(IwError::validation(
            "sections",
            "presentation contained no valid sections or items after verification",
        ));
    }

    let items_by_id: JsonMap = verified.into_iter().collect();
    let entries_map: JsonMap = folder_entries_by_id.into_iter().collect();

    let mut out = JsonMap::new();
    out.insert("schemaVersion".to_owned(), json!(2));
    if let Some(title) = title {
        out.insert("title".to_owned(), Value::String(title));
    }
    if let Some(summary) = summary {
        out.insert("summary".to_owned(), Value::String(summary));
    }
    out.insert("layoutHint".to_owned(), Value::String(layout_hint));
    out.insert("sections".to_owned(), Value::Array(clean_sections));
    if !clean_followups.is_empty() {
        out.insert("followups".to_owned(), Value::Array(clean_followups));
    }
    out.insert("itemsById".to_owned(), Value::Object(items_by_id));
    if !entries_map.is_empty() {
        out.insert("folderEntriesById".to_owned(), Value::Object(entries_map));
    }
    Ok(Value::Object(out))
}

/// Grounded fallback item ids, snippets, and folder child entry ids harvested
/// from tool outputs when the model finishes without calling `ui_present`.
#[derive(Debug, Default, Clone)]
pub(crate) struct FallbackEvidence {
    pub(crate) item_ids: Vec<String>,
    pub(crate) snippets: HashMap<String, String>,
    pub(crate) folder_entry_ids: HashMap<String, Vec<String>>,
}

/// Deterministic fallback when a run produces answers with grounded citations or
/// retrieved tool evidence (or deterministic mode) without calling `ui_present`.
pub(crate) fn build_fallback_presentation(
    db: &Db,
    query: &str,
    citations: &[JsonMap],
    evidence: &FallbackEvidence,
    live_hit_ids: &[String],
    locale: Locale,
) -> Option<Value> {
    const MAX_FALLBACK_ITEMS: usize = 8;

    let mut item_ids = Vec::new();
    let mut seen_items = BTreeSet::new();
    let mut snippets: HashMap<String, String> = HashMap::new();
    let mut push_item = |raw_id: &str, raw_snippet: Option<&str>| {
        let Ok(parsed) = ItemId::parse(raw_id, "item_id") else {
            return;
        };
        let canonical = parsed.to_string();
        if seen_items.insert(canonical.clone()) {
            if item_ids.len() >= MAX_FALLBACK_ITEMS {
                return;
            }
            item_ids.push(canonical.clone());
        }
        if let Some(text) = raw_snippet {
            let trimmed: String = text.trim().chars().take(220).collect();
            if !trimmed.is_empty() {
                snippets.entry(canonical).or_insert(trimmed);
            }
        }
    };

    for citation in citations {
        if let Some(id) = citation.get("item_id").and_then(Value::as_str) {
            push_item(id, citation.get("snippet").and_then(Value::as_str));
        }
    }
    for id in &evidence.item_ids {
        let snippet = evidence.snippets.get(id).map(String::as_str).or_else(|| {
            ItemId::parse(id, "item_id")
                .ok()
                .and_then(|parsed| evidence.snippets.get(&parsed.to_string()))
                .map(String::as_str)
        });
        push_item(id, snippet);
    }
    if item_ids.is_empty() {
        return None;
    }

    let mut evidence_entries_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for (parent_raw, eids) in &evidence.folder_entry_ids {
        let Ok(parsed) = ItemId::parse(parent_raw, "item_id") else {
            continue;
        };
        let canonical = parsed.to_string();
        let bucket = evidence_entries_by_parent.entry(canonical).or_default();
        for eid in eids {
            if bucket.len() >= MAX_EXPANDED_FOLDER_ENTRIES {
                break;
            }
            if !bucket.contains(eid) {
                bucket.push(eid.clone());
            }
        }
    }

    let verified = hydrate_verified_items(db, &item_ids).ok()?;
    let live_set: BTreeSet<&str> = live_hit_ids.iter().map(String::as_str).collect();
    let mut cards = Vec::new();
    let mut explicit_entry_pairs: Vec<(String, String)> = Vec::new();
    let mut expand_parents = Vec::new();
    let mut folders_with_explicit = Vec::new();
    for id in &item_ids {
        if let Some(meta) = verified.get(id) {
            let is_new = !live_set.is_empty() && !live_set.contains(id.as_str());
            let is_folder = meta.get("primaryType").and_then(Value::as_str) == Some("folder");
            if is_folder {
                if let Some(explicit) = evidence_entries_by_parent.get(id).filter(|v| !v.is_empty())
                {
                    folders_with_explicit.push(id.clone());
                    for eid in explicit.iter().take(MAX_EXPANDED_FOLDER_ENTRIES) {
                        explicit_entry_pairs.push((id.clone(), eid.clone()));
                    }
                } else {
                    expand_parents.push(id.clone());
                }
            }
            let mut highlights = Vec::new();
            if let Some(snippet) = snippets.get(id).filter(|s| !s.is_empty()) {
                highlights.push(Value::String(snippet.clone()));
            }
            let reason = match (locale, is_new) {
                (Locale::ZhCn, true) => "Agent 补充发现的直接依据",
                (Locale::ZhCn, false) => "关键命中依据",
                (Locale::En, true) => "Additional evidence found by Agent",
                (Locale::En, false) => "Key matching evidence",
            };
            cards.push(json!({
                "itemId": id,
                "reason": reason,
                "displayHint": "auto",
                "highlights": highlights,
                "expandChildren": is_folder,
            }));
        }
    }
    if cards.is_empty() {
        return None;
    }

    let (mut folder_entries_by_id, mut expanded_by_parent) =
        hydrate_verified_folder_entries(db, &verified, &explicit_entry_pairs, &expand_parents)
            .ok()?;

    // If explicit folder entry ids failed verification, fall back to expanding default top entries.
    let mut fallback_expand = Vec::new();
    for parent_id in folders_with_explicit {
        let has_surviving = evidence_entries_by_parent
            .get(&parent_id)
            .is_some_and(|eids| {
                eids.iter()
                    .any(|eid| folder_entries_by_id.contains_key(eid))
            });
        if !has_surviving {
            fallback_expand.push(parent_id);
        }
    }
    if !fallback_expand.is_empty() {
        if let Ok((extra_entries, extra_expanded)) =
            hydrate_verified_folder_entries(db, &verified, &[], &fallback_expand)
        {
            folder_entries_by_id.extend(extra_entries);
            expanded_by_parent.extend(extra_expanded);
        }
    }

    for card in &mut cards {
        if let Some(obj) = card.as_object_mut() {
            let id = obj.get("itemId").and_then(Value::as_str).unwrap_or("");
            let mut attached: Vec<String> = evidence_entries_by_parent
                .get(id)
                .map(|eids| {
                    eids.iter()
                        .filter(|eid| folder_entries_by_id.contains_key(eid.as_str()))
                        .take(MAX_EXPANDED_FOLDER_ENTRIES)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if attached.is_empty() {
                if let Some(child_ids) = expanded_by_parent.get(id) {
                    attached.extend(child_ids.iter().cloned());
                }
            }
            if !attached.is_empty() {
                obj.insert(
                    "folderEntryIds".to_owned(),
                    Value::Array(attached.into_iter().map(Value::String).collect()),
                );
            }
        }
    }

    let trimmed = query.trim();
    let (section_title, followups) = match locale {
        Locale::ZhCn => (
            "Agent 推荐结果",
            vec![
                json!({
                    "label": "按时间线梳理",
                    "query": format!("把「{trimmed}」相关资料按时间顺序整理并标出关键节点"),
                    "intent": "expand"
                }),
                json!({
                    "label": "对比异同与结论",
                    "query": format!("对比分析「{trimmed}」相关的条目差异并给出结论"),
                    "intent": "compare"
                }),
                json!({
                    "label": "查找关联叙事",
                    "query": format!("与「{trimmed}」相关的项目背景、叙事和关联信息有哪些？"),
                    "intent": "refine"
                }),
            ],
        ),
        Locale::En => (
            "Agent recommendations",
            vec![
                json!({
                    "label": "Build a timeline",
                    "query": format!("Organize everything related to \"{trimmed}\" chronologically and highlight key milestones"),
                    "intent": "expand"
                }),
                json!({
                    "label": "Compare & conclude",
                    "query": format!("Compare the differences across items related to \"{trimmed}\" and summarize conclusions"),
                    "intent": "compare"
                }),
                json!({
                    "label": "Find related narratives",
                    "query": format!("What project background, narratives, and related items connect to \"{trimmed}\"?"),
                    "intent": "refine"
                }),
            ],
        ),
    };

    let items_by_id: JsonMap = verified.into_iter().collect();
    let mut out = JsonMap::new();
    out.insert("schemaVersion".to_owned(), json!(2));
    out.insert("layoutHint".to_owned(), Value::String("auto".to_owned()));
    out.insert(
        "sections".to_owned(),
        json!([{
            "id": "sec-fallback-items",
            "kind": "cards",
            "title": section_title,
            "displayHint": "auto",
            "items": cards,
        }]),
    );
    out.insert("followups".to_owned(), Value::Array(followups));
    out.insert("itemsById".to_owned(), Value::Object(items_by_id));
    if !folder_entries_by_id.is_empty() {
        out.insert(
            "folderEntriesById".to_owned(),
            Value::Object(folder_entries_by_id.into_iter().collect()),
        );
    }
    Some(Value::Object(out))
}

fn parse_layout_hint(raw: Option<&Value>) -> Result<String> {
    let Some(text) = raw.and_then(Value::as_str) else {
        return Ok("auto".to_owned());
    };
    let cleaned = text.trim().to_ascii_lowercase();
    match cleaned.as_str() {
        "" | "auto" | "stack" | "split" => Ok("auto".to_owned()),
        "cards" | "card" | "grid" => Ok("cards".to_owned()),
        "list" | "text" => Ok("text".to_owned()),
        _ if LAYOUT_HINTS.contains(&cleaned.as_str()) => Ok(cleaned),
        _ => Err(IwError::validation(
            "layout_hint",
            "layout_hint must be one of: auto, cards, text, media, compare, timeline",
        )),
    }
}

fn normalize_item_display_hint(raw: Option<&Value>) -> String {
    let Some(text) = raw.and_then(Value::as_str) else {
        return "auto".to_owned();
    };
    let cleaned = text.trim().to_ascii_lowercase();
    match cleaned.as_str() {
        "cards" | "card" => "card".to_owned(),
        "list" | "text" => "text".to_owned(),
        "gallery" | "media" => "media".to_owned(),
        "compact" => "compact".to_owned(),
        _ if ITEM_DISPLAY_HINTS.contains(&cleaned.as_str()) => cleaned,
        _ => "auto".to_owned(),
    }
}

fn convert_v1_block_to_section(block: &Value) -> Option<Value> {
    let obj = block.as_object()?;
    let btype = obj.get("type").and_then(Value::as_str)?.trim();
    match btype {
        "widget_slot" => None,
        "answer_lead" => Some(json!({
            "kind": "summary",
            "title": obj.get("heading"),
            "body": obj.get("summary"),
            "bullets": obj.get("bullets"),
            "item_ids": obj.get("citationItemIds"),
        })),
        "item_cards" => {
            let display = obj.get("display").and_then(Value::as_str).unwrap_or("auto");
            let kind = if display == "list" {
                "text_list"
            } else {
                "cards"
            };
            Some(json!({
                "kind": kind,
                "title": obj.get("heading"),
                "displayHint": normalize_item_display_hint(Some(&Value::String(display.to_owned()))),
                "items": obj.get("items"),
            }))
        }
        "gallery" => Some(json!({
            "kind": "media",
            "title": obj.get("heading"),
            "displayHint": "media",
            "items": obj.get("items"),
        })),
        "comparison_table" => Some(json!({
            "kind": "compare",
            "title": obj.get("heading"),
            "compare_fields": obj.get("columns"),
            "items": obj.get("rows"),
        })),
        "timeline" => Some(json!({
            "kind": "timeline",
            "title": obj.get("heading"),
            "events": obj.get("events"),
        })),
        "narrative_cluster" => Some(json!({
            "kind": "text_list",
            "title": obj.get("heading"),
            "items": obj.get("clusters"),
        })),
        "relation_map" => Some(json!({
            "kind": "relations",
            "title": obj.get("heading"),
            "relations": obj.get("edges"),
            "item_ids": obj.get("nodes"),
        })),
        "metric_strip" => {
            let bullets: Vec<Value> = obj
                .get("metrics")
                .and_then(Value::as_array)
                .map(|metrics| {
                    metrics
                        .iter()
                        .filter_map(|m| {
                            let label = m.get("label")?.as_str()?;
                            let val = m.get("value")?.as_str()?;
                            Some(Value::String(format!("{label}: {val}")))
                        })
                        .collect()
                })
                .unwrap_or_default();
            Some(json!({
                "kind": "highlights",
                "title": obj.get("heading"),
                "bullets": bullets,
            }))
        }
        _ => None,
    }
}

fn collect_item_ids_from_section(section: &Value, out: &mut Vec<String>) {
    let Some(obj) = section.as_object() else {
        return;
    };
    if let Some(arr) = obj
        .get("item_ids")
        .or_else(|| obj.get("itemIds"))
        .and_then(Value::as_array)
    {
        for raw in arr {
            if let Some(id) = raw.as_str().or_else(|| {
                raw.get("itemId")
                    .or_else(|| raw.get("item_id"))
                    .and_then(Value::as_str)
            }) {
                out.push(id.to_owned());
            }
        }
    }
    if let Some(items) = obj.get("items").and_then(Value::as_array) {
        for item in items {
            if let Some(id) = item
                .get("item_id")
                .or_else(|| item.get("itemId"))
                .and_then(Value::as_str)
            {
                out.push(id.to_owned());
            }
            if let Some(arr) = item.get("itemIds").and_then(Value::as_array) {
                for raw in arr {
                    if let Some(id) = raw.as_str() {
                        out.push(id.to_owned());
                    }
                }
            }
        }
    }
    if let Some(events) = obj.get("events").and_then(Value::as_array) {
        for event in events {
            if let Some(id) = event
                .get("item_id")
                .or_else(|| event.get("itemId"))
                .and_then(Value::as_str)
            {
                out.push(id.to_owned());
            }
        }
    }
    if let Some(rels) = obj.get("relations").and_then(Value::as_array) {
        for rel in rels {
            for k in [
                "from_item_id",
                "fromItemId",
                "to_item_id",
                "toItemId",
                "from",
                "to",
            ] {
                if let Some(id) = rel.get(k).and_then(Value::as_str) {
                    out.push(id.to_owned());
                }
            }
        }
    }
}

fn collect_folder_requests(
    sections: &[Value],
    verified: &HashMap<String, Value>,
) -> (Vec<(String, String)>, Vec<String>) {
    let mut entry_pairs = Vec::new();
    let mut expand_parents = Vec::new();
    for section in sections {
        let Some(items) = section.get("items").and_then(Value::as_array) else {
            continue;
        };
        for item in items {
            let Some(raw_id) = item
                .get("item_id")
                .or_else(|| item.get("itemId"))
                .and_then(Value::as_str)
            else {
                continue;
            };
            let Ok(parsed) = ItemId::parse(raw_id, "item_id") else {
                continue;
            };
            let canonical_id = parsed.to_string();
            if !verified.contains_key(&canonical_id) {
                continue;
            }
            if let Some(eids) = item
                .get("folder_entry_ids")
                .or_else(|| item.get("folderEntryIds"))
                .and_then(Value::as_array)
            {
                for eid in eids
                    .iter()
                    .filter_map(Value::as_str)
                    .take(MAX_EXPANDED_FOLDER_ENTRIES)
                {
                    entry_pairs.push((canonical_id.clone(), eid.to_owned()));
                }
            }
            let expand = item
                .get("expand_children")
                .or_else(|| item.get("expandChildren"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if expand {
                expand_parents.push(canonical_id);
            }
        }
    }
    (entry_pairs, expand_parents)
}

fn sanitize_section(
    raw: &Value,
    index: usize,
    verified: &HashMap<String, Value>,
    folder_entries: &HashMap<String, Value>,
    expanded_by_parent: &HashMap<String, Vec<String>>,
) -> Result<Option<Value>> {
    let Some(obj) = raw.as_object() else {
        return Ok(None);
    };
    let raw_kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("cards")
        .trim()
        .to_ascii_lowercase();
    let kind = if SECTION_KINDS.contains(&raw_kind.as_str()) {
        raw_kind
    } else {
        "cards".to_owned()
    };

    let display_hint =
        normalize_item_display_hint(obj.get("display_hint").or_else(|| obj.get("displayHint")));
    let title = optional_clipped(obj.get("title"), 160);
    let body = optional_clipped(obj.get("body"), 1_200);

    let bullets: Vec<Value> = obj
        .get("bullets")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|v| optional_clipped(Some(v), 240))
                .take(8)
                .map(Value::String)
                .collect()
        })
        .unwrap_or_default();

    let mut clean_items: Vec<Value> = Vec::new();
    if let Some(items) = obj.get("items").and_then(Value::as_array) {
        for item in items.iter().take(MAX_ITEMS_PER_SECTION) {
            if let Some(item_obj) = item.as_object() {
                if let Some(raw_id) = item_obj
                    .get("item_id")
                    .or_else(|| item_obj.get("itemId"))
                    .and_then(Value::as_str)
                {
                    if let Ok(parsed) = ItemId::parse(raw_id, "item_id") {
                        let canonical = parsed.to_string();
                        if !verified.contains_key(&canonical) {
                            continue;
                        }
                        let mut entry_ids: Vec<String> = item_obj
                            .get("folder_entry_ids")
                            .or_else(|| item_obj.get("folderEntryIds"))
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(Value::as_str)
                                    .filter(|eid| folder_entries.contains_key(*eid))
                                    .map(ToOwned::to_owned)
                                    .collect()
                            })
                            .unwrap_or_default();
                        if let Some(expanded) = expanded_by_parent.get(&canonical) {
                            for eid in expanded {
                                if !entry_ids.contains(eid)
                                    && entry_ids.len() < MAX_EXPANDED_FOLDER_ENTRIES
                                {
                                    entry_ids.push(eid.clone());
                                }
                            }
                        }
                        let highlights: Vec<String> = item_obj
                            .get("highlights")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| optional_clipped(Some(v), 240))
                                    .take(4)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let cells: Vec<String> = item_obj
                            .get("cells")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| optional_clipped(Some(v), 160))
                                    .take(8)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let mut ref_obj = JsonMap::new();
                        ref_obj.insert("itemId".to_owned(), Value::String(canonical));
                        if let Some(reason) = optional_clipped(
                            item_obj.get("reason").or_else(|| item_obj.get("highlight")),
                            240,
                        ) {
                            ref_obj.insert("reason".to_owned(), Value::String(reason));
                        }
                        let item_hint = normalize_item_display_hint(
                            item_obj
                                .get("display_hint")
                                .or_else(|| item_obj.get("displayHint")),
                        );
                        if item_hint != "auto" {
                            ref_obj.insert("displayHint".to_owned(), Value::String(item_hint));
                        }
                        if !highlights.is_empty() {
                            ref_obj.insert(
                                "highlights".to_owned(),
                                Value::Array(highlights.into_iter().map(Value::String).collect()),
                            );
                        }
                        if !cells.is_empty() {
                            ref_obj.insert(
                                "cells".to_owned(),
                                Value::Array(cells.into_iter().map(Value::String).collect()),
                            );
                        }
                        if !entry_ids.is_empty() {
                            ref_obj.insert(
                                "folderEntryIds".to_owned(),
                                Value::Array(entry_ids.into_iter().map(Value::String).collect()),
                            );
                        }
                        if item_obj
                            .get("expand_children")
                            .or_else(|| item_obj.get("expandChildren"))
                            .and_then(Value::as_bool)
                            == Some(true)
                        {
                            ref_obj.insert("expandChildren".to_owned(), Value::Bool(true));
                        }
                        clean_items.push(Value::Object(ref_obj));
                    }
                }
            }
        }
    }
    if let Some(ids) = obj
        .get("item_ids")
        .or_else(|| obj.get("itemIds"))
        .and_then(Value::as_array)
    {
        for raw_id in ids.iter().take(MAX_ITEMS_PER_SECTION) {
            if let Some(id_str) = raw_id.as_str() {
                if let Ok(parsed) = ItemId::parse(id_str, "item_id") {
                    let canonical = parsed.to_string();
                    if verified.contains_key(&canonical)
                        && !clean_items
                            .iter()
                            .any(|it| it.get("itemId").and_then(Value::as_str) == Some(&canonical))
                    {
                        clean_items.push(json!({ "itemId": canonical }));
                    }
                }
            }
        }
    }

    let compare_fields: Vec<Value> = obj
        .get("compare_fields")
        .or_else(|| obj.get("compareFields"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| optional_clipped(Some(v), 48))
                .take(8)
                .map(Value::String)
                .collect()
        })
        .unwrap_or_default();

    let clean_events: Vec<Value> = obj
        .get("events")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|ev| {
                    let date = optional_clipped(ev.get("date"), 48)?;
                    let label = optional_clipped(ev.get("label"), 160)?;
                    let mut out_ev = JsonMap::new();
                    out_ev.insert("date".to_owned(), Value::String(date));
                    out_ev.insert("label".to_owned(), Value::String(label));
                    if let Some(note) = optional_clipped(ev.get("note"), 240) {
                        out_ev.insert("note".to_owned(), Value::String(note));
                    }
                    if let Some(raw_id) = ev
                        .get("item_id")
                        .or_else(|| ev.get("itemId"))
                        .and_then(Value::as_str)
                    {
                        if let Ok(parsed) = ItemId::parse(raw_id, "item_id") {
                            let canonical = parsed.to_string();
                            if verified.contains_key(&canonical) {
                                out_ev.insert("itemId".to_owned(), Value::String(canonical));
                            }
                        }
                    }
                    Some(Value::Object(out_ev))
                })
                .take(MAX_ITEMS_PER_SECTION)
                .collect()
        })
        .unwrap_or_default();

    let clean_relations: Vec<Value> = obj
        .get("relations")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|rel| {
                    let from_raw = rel
                        .get("from_item_id")
                        .or_else(|| rel.get("fromItemId"))
                        .or_else(|| rel.get("from"))
                        .and_then(Value::as_str)?;
                    let to_raw = rel
                        .get("to_item_id")
                        .or_else(|| rel.get("toItemId"))
                        .or_else(|| rel.get("to"))
                        .and_then(Value::as_str)?;
                    let from_id = ItemId::parse(from_raw, "from_item_id").ok()?.to_string();
                    let to_id = ItemId::parse(to_raw, "to_item_id").ok()?.to_string();
                    if !verified.contains_key(&from_id) || !verified.contains_key(&to_id) {
                        return None;
                    }
                    let mut out_rel = JsonMap::new();
                    out_rel.insert("fromItemId".to_owned(), Value::String(from_id));
                    out_rel.insert("toItemId".to_owned(), Value::String(to_id));
                    if let Some(rk) = optional_clipped(rel.get("kind"), 64) {
                        out_rel.insert("kind".to_owned(), Value::String(rk));
                    }
                    if let Some(note) = optional_clipped(rel.get("note"), 200) {
                        out_rel.insert("note".to_owned(), Value::String(note));
                    }
                    Some(Value::Object(out_rel))
                })
                .take(MAX_ITEMS_PER_SECTION)
                .collect()
        })
        .unwrap_or_default();

    if body.is_none()
        && bullets.is_empty()
        && clean_items.is_empty()
        && clean_events.is_empty()
        && clean_relations.is_empty()
    {
        return Ok(None);
    }

    let mut out = JsonMap::new();
    out.insert(
        "id".to_owned(),
        Value::String(
            optional_clipped(obj.get("id"), 64).unwrap_or_else(|| format!("sec-{}", index + 1)),
        ),
    );
    out.insert("kind".to_owned(), Value::String(kind));
    if let Some(title) = title {
        out.insert("title".to_owned(), Value::String(title));
    }
    if display_hint != "auto" {
        out.insert("displayHint".to_owned(), Value::String(display_hint));
    }
    if let Some(body) = body {
        out.insert("body".to_owned(), Value::String(body));
    }
    if !bullets.is_empty() {
        out.insert("bullets".to_owned(), Value::Array(bullets));
    }
    if !clean_items.is_empty() {
        out.insert("items".to_owned(), Value::Array(clean_items));
    }
    if !compare_fields.is_empty() {
        out.insert("compareFields".to_owned(), Value::Array(compare_fields));
    }
    if !clean_events.is_empty() {
        out.insert("events".to_owned(), Value::Array(clean_events));
    }
    if !clean_relations.is_empty() {
        out.insert("relations".to_owned(), Value::Array(clean_relations));
    }
    Ok(Some(Value::Object(out)))
}

fn sanitize_followups(raw: &[Value]) -> Vec<Value> {
    let mut followups = Vec::new();
    for item in raw.iter().take(MAX_FOLLOWUPS) {
        let Some(label) = optional_clipped(item.get("label"), 64) else {
            continue;
        };
        let Some(query) = optional_clipped(item.get("query"), 300) else {
            continue;
        };
        let intent = match item.get("intent").and_then(Value::as_str) {
            Some("expand") => "expand",
            Some("compare") => "compare",
            _ => "refine",
        };
        followups.push(json!({
            "label": label,
            "query": query,
            "intent": intent,
        }));
    }
    followups
}

fn clip_str(text: &str, max_chars: usize) -> String {
    text.trim().chars().take(max_chars).collect()
}

fn optional_clipped(value: Option<&Value>, max_chars: usize) -> Option<String> {
    value
        .and_then(Value::as_str)
        .map(|s| clip_str(s, max_chars))
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_domain::enums::{CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind};
    use inflow_domain::ids::{ItemId, SourceId};
    use inflow_domain::models::{Item, Source};
    use inflow_storage::db::Db;
    use inflow_testkit::TempDataDir;

    fn seed_item(db: &Db, title: &str, format: Option<ItemFormat>) -> ItemId {
        let now = inflow_domain::validate::utc_now();
        let item = Item::from_parts(
            ItemId::new_v7(),
            title,
            ItemType::Note,
            SecurityLevel::Normal,
            CloudPolicy::LocalOnly,
            1,
            now,
            now,
            None,
            None,
            Some("架构"),
            &[],
            format.map(|f| f.as_str()),
        )
        .expect("item");
        let id = item.id();
        let source =
            Source::new(SourceId::new_v7(), id, SourceKind::Text, "inline:test").expect("source");
        db.write(|tx| {
            repositories::insert_item(tx, &item)?;
            repositories::add_source(tx, &source)?;
            Ok(())
        })
        .expect("seed item");
        id
    }

    #[test]
    fn semantic_presentation_v2_hydrates_verified_items_and_skips_hallucinations() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let real_id = seed_item(&db, "架构评审纪要", Some(ItemFormat::Markdown));

        let mut args = JsonMap::new();
        args.insert("layout_hint".to_owned(), json!("cards"));
        args.insert(
            "summary".to_owned(),
            json!("本次架构评审共整理 1 份核心文档。"),
        );
        args.insert(
            "sections".to_owned(),
            json!([
                {
                    "kind": "cards",
                    "display_hint": "card",
                    "items": [
                        { "item_id": real_id.to_string(), "reason": "直接相关", "highlights": ["关键决定：使用 SQLite"] },
                        { "item_id": "00000000-0000-4000-8000-000000000099", "reason": "幻觉" }
                    ]
                }
            ]),
        );
        args.insert(
            "followups".to_owned(),
            json!([{ "label": "按时间线查看", "query": "架构评审时间线" }]),
        );

        let validated = validate_declarative_presentation(&db, &args).expect("validate");
        assert_eq!(validated["schemaVersion"], 2);
        assert_eq!(validated["layoutHint"], "cards");
        let cards = validated["sections"][0]["items"].as_array().expect("cards");
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0]["itemId"], real_id.to_string());
        let resolved = &validated["itemsById"][real_id.to_string()];
        assert_eq!(resolved["title"], "架构评审纪要");
        assert_eq!(resolved["format"], "markdown");
        assert_eq!(resolved["hasSecret"], false);
        assert_eq!(validated["followups"][0]["label"], "按时间线查看");
    }

    #[test]
    fn legacy_v1_blocks_convert_to_v2_and_drop_widget_slot() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let real_id = seed_item(&db, "预算数据表", Some(ItemFormat::Excel));
        let mut args = JsonMap::new();
        args.insert(
            "blocks".to_owned(),
            json!([
                { "type": "widget_slot", "title": "旧沙箱" },
                { "type": "item_cards", "display": "list", "items": [{ "itemId": real_id.to_string() }] },
                { "type": "followup_queries", "queries": [{ "label": "继续", "query": "预算明细" }] }
            ]),
        );

        let result = validate_declarative_presentation(&db, &args).expect("convert v1");
        assert_eq!(result["schemaVersion"], 2);
        assert_eq!(result["sections"].as_array().expect("sections").len(), 1);
        assert_eq!(result["sections"][0]["kind"], "text_list");
        assert_eq!(result["followups"][0]["label"], "继续");
    }

    #[test]
    fn fallback_presentation_localizes_section_reasons_and_followups() {
        let dir = TempDataDir::new();
        let db = Db::open(dir.path().join("infoworld.db")).expect("open db");
        let first = seed_item(&db, "Budget Plan", Some(ItemFormat::Markdown));
        let second = seed_item(&db, "Vendor Quotes", Some(ItemFormat::Markdown));
        let evidence = FallbackEvidence {
            item_ids: vec![first.to_string(), second.to_string()],
            snippets: HashMap::new(),
            folder_entry_ids: HashMap::new(),
        };
        let live_hits = vec![first.to_string()];

        let zh = build_fallback_presentation(&db, "预算", &[], &evidence, &live_hits, Locale::ZhCn)
            .expect("zh fallback");
        assert_eq!(zh["sections"][0]["title"], "Agent 推荐结果");
        assert_eq!(zh["sections"][0]["items"][0]["reason"], "关键命中依据");
        assert_eq!(
            zh["sections"][0]["items"][1]["reason"],
            "Agent 补充发现的直接依据"
        );
        assert_eq!(zh["followups"][0]["label"], "按时间线梳理");

        let en = build_fallback_presentation(&db, "budget", &[], &evidence, &live_hits, Locale::En)
            .expect("en fallback");
        assert_eq!(en["sections"][0]["title"], "Agent recommendations");
        assert_eq!(
            en["sections"][0]["items"][0]["reason"],
            "Key matching evidence"
        );
        assert_eq!(
            en["sections"][0]["items"][1]["reason"],
            "Additional evidence found by Agent"
        );
        assert_eq!(en["followups"][0]["label"], "Build a timeline");
    }
}
