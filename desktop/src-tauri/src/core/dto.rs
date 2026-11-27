//! Mapping from the core's snake_case JSON payloads to the desktop DTOs.
//!
//! The desktop shape is defined in `desktop/src/bridge/types.ts`.  Missing
//! values are represented honestly: an item without a document has empty
//! content, tags are always empty until the core implements classification, and
//! no placeholder text or synthetic items are created.

use super::error::{CoreError, CoreResult};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub primary_type: String,
    pub content: String,
    pub tags: Vec<String>,
    pub category: Option<String>,
    pub source: ItemSource,
    pub security_level: String,
    pub save_mode: String,
    pub created_at: String,
    pub updated_at: String,
    pub revision: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ItemSource {
    pub kind: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFileResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchItemsResult {
    pub items: Vec<LibraryItem>,
    pub total: usize,
    pub query: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJob {
    pub id: String,
    pub item_id: String,
    pub item_title: Option<String>,
    #[serde(rename = "type")]
    pub job_type: String,
    pub status: String,
    pub progress: u8,
    pub attempts: u32,
    pub max_attempts: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub next_attempt_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobCounts {
    pub queued: u64,
    pub running: u64,
    pub retry_wait: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub cancelled: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingSettings {
    pub ocr_engine: String,
    pub tesseract_path: String,
    pub ocr_languages: String,
    pub windows_ocr_language: String,
    pub asr_engine: String,
    pub asr_command: String,
    pub asr_model: String,
    pub asr_language: String,
    pub faster_whisper_model: String,
}

impl Default for ParsingSettings {
    fn default() -> Self {
        Self {
            ocr_engine: "auto".to_string(),
            tesseract_path: String::new(),
            ocr_languages: "chi_sim+eng".to_string(),
            windows_ocr_language: String::new(),
            asr_engine: "auto".to_string(),
            asr_command: String::new(),
            asr_model: String::new(),
            asr_language: "zh".to_string(),
            faster_whisper_model: "base".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingEngineStatus {
    pub mode: String,
    pub engine: String,
    pub available: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsingStatus {
    pub settings: ParsingSettings,
    pub ocr: ParsingEngineStatus,
    pub asr: ParsingEngineStatus,
}

/// Map an `ApplicationAPI.get` detail payload.
pub fn map_detail(detail: &Value) -> CoreResult<LibraryItem> {
    let content = latest_document_text(detail);
    let source = source_from(detail);
    let save_mode = save_mode_from(detail);
    build_item(detail, content, source, save_mode)
}

/// Map the `item` part of a `capture_text` result while a follow-up `get` is
/// unavailable.  `capture_text` stores the exact input as the first document, so
/// the supplied text is the real canonical content rather than a placeholder.
pub fn map_captured_text_item(item: &Value, text: &str) -> CoreResult<LibraryItem> {
    let id = required_str(item, "id")?;
    let source = ItemSource {
        kind: "text".to_string(),
        label: "手动输入".to_string(),
        // The core stores text sources as `inline:<item_id>`.
        location: Some(format!("inline:{}", id)),
    };
    build_item(item, text.to_string(), source, "inline".to_string())
}

/// Map the `item` part of a `capture_file` result when a follow-up `get` is
/// unavailable.  The canonical text is empty until the background parser
/// finishes, and the source is the exact user-selected path.
pub fn map_captured_file_item(item: &Value, path: &str) -> CoreResult<LibraryItem> {
    let source = ItemSource {
        kind: "file".to_string(),
        label: file_name(path).unwrap_or_else(|| "本地文件".to_string()),
        location: Some(path.to_string()),
    };
    build_item(item, String::new(), source, "managed".to_string())
}

/// Map a `jobs` payload from the core's task-center response.
pub fn map_job(value: &Value) -> CoreResult<BackgroundJob> {
    let id = required_str(value, "id")?;
    let item_id = required_str(value, "item_id")?;
    let status = required_str(value, "status")?;
    let job_type = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("parse_document");
    let progress = value
        .get("progress")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(100) as u8;
    let attempts = value
        .get("attempts")
        .and_then(Value::as_u64)
        .unwrap_or(0) as u32;
    let max_attempts = value
        .get("max_attempts")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as u32;

    Ok(BackgroundJob {
        id: id.to_string(),
        item_id: item_id.to_string(),
        item_title: optional_text(value, "item_title"),
        job_type: job_type.to_string(),
        status: status.to_string(),
        progress,
        attempts,
        max_attempts,
        error_code: optional_text(value, "error_code"),
        error_message: optional_text(value, "error_message"),
        created_at: required_str(value, "created_at")?.to_string(),
        updated_at: required_str(value, "updated_at")?.to_string(),
        started_at: optional_text(value, "started_at"),
        finished_at: optional_text(value, "finished_at"),
        next_attempt_at: optional_text(value, "next_attempt_at"),
    })
}

/// Map the core's exact per-status job counts.
pub fn map_job_counts(value: &Value) -> JobCounts {
    let count = |field: &str| value.get(field).and_then(Value::as_u64).unwrap_or(0);
    JobCounts {
        queued: count("queued"),
        running: count("running"),
        retry_wait: count("retry_wait"),
        succeeded: count("succeeded"),
        failed: count("failed"),
        cancelled: count("cancelled"),
    }
}

/// Map the core's snake_case parsing settings to the desktop camelCase DTO.
pub fn map_parsing_settings(value: &Value) -> CoreResult<ParsingSettings> {
    if !value.is_object() {
        return Err(CoreError::ipc("本地核心返回的解析设置不是对象。"));
    }
    Ok(ParsingSettings {
        ocr_engine: text_or(value, "ocr_engine", "auto"),
        tesseract_path: text_or(value, "tesseract_path", ""),
        ocr_languages: text_or(value, "ocr_languages", "chi_sim+eng"),
        windows_ocr_language: text_or(value, "windows_ocr_language", ""),
        asr_engine: text_or(value, "asr_engine", "auto"),
        asr_command: text_or(value, "asr_command", ""),
        asr_model: text_or(value, "asr_model", ""),
        asr_language: text_or(value, "asr_language", "zh"),
        faster_whisper_model: text_or(value, "faster_whisper_model", "base"),
    })
}

/// Convert desktop settings back to the core's snake_case request shape.
pub fn parsing_settings_to_core(settings: &ParsingSettings) -> Value {
    serde_json::json!({
        "ocr_engine": settings.ocr_engine,
        "tesseract_path": settings.tesseract_path,
        "ocr_languages": settings.ocr_languages,
        "windows_ocr_language": settings.windows_ocr_language,
        "asr_engine": settings.asr_engine,
        "asr_command": settings.asr_command,
        "asr_model": settings.asr_model,
        "asr_language": settings.asr_language,
        "faster_whisper_model": settings.faster_whisper_model,
    })
}

pub fn map_parsing_status(value: &Value) -> CoreResult<ParsingStatus> {
    let settings = map_parsing_settings(
        value.get("settings").unwrap_or(&Value::Null),
    )?;
    Ok(ParsingStatus {
        settings,
        ocr: map_engine_status(value.get("ocr"), "ocr")?,
        asr: map_engine_status(value.get("asr"), "asr")?,
    })
}

fn map_engine_status(value: Option<&Value>, label: &str) -> CoreResult<ParsingEngineStatus> {
    let Some(value) = value.filter(|value| value.is_object()) else {
        return Err(CoreError::ipc(format!(
            "本地核心返回的 {} 状态缺失。",
            label
        )));
    };
    Ok(ParsingEngineStatus {
        mode: text_or(value, "mode", "auto"),
        engine: text_or(value, "engine", "unknown"),
        available: value
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        detail: text_or(value, "detail", ""),
    })
}

fn text_or(value: &Value, field: &str, default: &str) -> String {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| default.to_string())
}

fn optional_text(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn build_item(
    item: &Value,
    content: String,
    source: ItemSource,
    save_mode: String,
) -> CoreResult<LibraryItem> {
    let id = required_str(item, "id")?;
    let title = required_str(item, "title")?;
    let created_at = required_str(item, "created_at")?;
    let updated_at = required_str(item, "updated_at")?;

    let primary_type = item
        .get("primary_type")
        .and_then(Value::as_str)
        .map(normalize_item_type)
        .unwrap_or("other");
    let security_level = item
        .get("security_level")
        .and_then(Value::as_str)
        .map(normalize_security_level)
        .unwrap_or("normal");
    let revision = item
        .get("current_revision")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let tags = item
        .get("tags")
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .filter(|tag| !tag.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Ok(LibraryItem {
        id: id.to_string(),
        title: title.to_string(),
        primary_type: primary_type.to_string(),
        content,
        tags,
        category: optional_text(item, "category"),
        source,
        security_level: security_level.to_string(),
        save_mode,
        created_at: created_at.to_string(),
        updated_at: updated_at.to_string(),
        revision,
    })
}

fn latest_document_text(item: &Value) -> String {
    let Some(documents) = item.get("documents").and_then(Value::as_array) else {
        return String::new();
    };

    let mut latest: Option<(u64, &str)> = None;
    for document in documents {
        let revision = document
            .get("revision")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let Some(text) = document.get("canonical_text").and_then(Value::as_str) else {
            continue;
        };
        if latest
            .as_ref()
            .map(|(current, _)| revision >= *current)
            .unwrap_or(true)
        {
            latest = Some((revision, text));
        }
    }
    latest
        .map(|(_, text)| text.to_string())
        .unwrap_or_default()
}

fn save_mode_from(item: &Value) -> String {
    item.get("assets")
        .and_then(Value::as_array)
        .and_then(|assets| assets.first())
        .and_then(|asset| asset.get("storage_mode"))
        .and_then(Value::as_str)
        .map(normalize_save_mode)
        .unwrap_or("inline")
        .to_string()
}

fn source_from(item: &Value) -> ItemSource {
    let Some(source) = item
        .get("sources")
        .and_then(Value::as_array)
        .and_then(|sources| sources.first())
    else {
        return ItemSource {
            kind: "text".to_string(),
            label: "未知来源".to_string(),
            location: None,
        };
    };

    let kind = match source.get("kind").and_then(Value::as_str) {
        Some("file") => "file",
        Some("url") => "url",
        _ => "text",
    };
    let uri = source
        .get("uri")
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty());

    let label = match kind {
        "file" => item
            .get("assets")
            .and_then(Value::as_array)
            .and_then(|assets| assets.first())
            .and_then(|asset| asset.get("original_name"))
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| uri.and_then(file_name))
            .unwrap_or_else(|| "本地文件".to_string()),
        "url" => uri
            .map(url_label)
            .unwrap_or_else(|| "网页链接".to_string()),
        _ => "手动输入".to_string(),
    };

    ItemSource {
        kind: kind.to_string(),
        label,
        location: uri.map(str::to_string),
    }
}

fn required_str<'a>(value: &'a Value, field: &str) -> CoreResult<&'a str> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| CoreError::ipc(format!("本地核心返回的条目缺少字段：{}。", field)))
}

fn normalize_item_type(value: &str) -> &'static str {
    match value {
        "note" => "note",
        "document" => "document",
        "webpage" => "webpage",
        "image" => "image",
        "audio" => "audio",
        "video" => "video",
        "file" => "file",
        _ => "other",
    }
}

fn normalize_security_level(value: &str) -> &'static str {
    match value {
        "normal" => "normal",
        "private" => "private",
        // Unknown future levels must fail closed rather than being displayed
        // as ordinary content. The core still decides whether to return text.
        _ => "secret",
    }
}

fn normalize_save_mode(value: &str) -> &'static str {
    match value {
        "managed" => "managed",
        "reference" => "reference",
        _ => "inline",
    }
}

fn file_name(uri: &str) -> Option<String> {
    uri.rsplit(|character| character == '\\' || character == '/')
        .find(|segment| !segment.is_empty())
        .map(str::to_string)
}

fn url_label(uri: &str) -> String {
    let without_scheme = uri.split_once("://").map(|(_, rest)| rest).unwrap_or(uri);
    let host = without_scheme
        .split(|character| character == '/' || character == '?' || character == '#')
        .next()
        .unwrap_or(without_scheme);
    if host.is_empty() {
        "网页链接".to_string()
    } else {
        host.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn detail() -> Value {
        json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "title": "Alpha",
            "primary_type": "note",
            "security_level": "normal",
            "current_revision": 2,
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:01:00.000000+00:00",
            "sources": [{"kind": "text", "uri": "inline:1111"}],
            "assets": [],
            "documents": [
                {"revision": 1, "canonical_text": "old"},
                {"revision": 2, "canonical_text": "new"}
            ],
            "revisions": []
        })
    }

    #[test]
    fn maps_latest_document_and_text_source() {
        let item = map_detail(&detail()).expect("detail must map");

        assert_eq!(item.content, "new");
        assert_eq!(item.revision, 2);
        assert_eq!(item.primary_type, "note");
        assert_eq!(item.source.kind, "text");
        assert_eq!(item.source.location.as_deref(), Some("inline:1111"));
        assert_eq!(item.save_mode, "inline");
        assert!(item.tags.is_empty());
        assert_eq!(item.category, None);
    }

    #[test]
    fn maps_classification_fields_when_present() {
        let mut payload = detail();
        payload["category"] = json!("文档");
        payload["tags"] = json!(["PDF", "报告"]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.category.as_deref(), Some("文档"));
        assert_eq!(item.tags, vec!["PDF", "报告"]);
    }

    #[test]
    fn maps_managed_file_source() {
        let mut payload = detail();
        payload["primary_type"] = json!("document");
        payload["sources"] = json!([{"kind": "file", "uri": "C:\\tmp\\report.pdf"}]);
        payload["assets"] = json!([
            {"storage_mode": "managed", "original_name": "report.pdf"}
        ]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.source.kind, "file");
        assert_eq!(item.source.label, "report.pdf");
        assert_eq!(item.save_mode, "managed");
        assert_eq!(item.primary_type, "document");
    }

    #[test]
    fn unknown_security_level_fails_closed() {
        let mut payload = detail();
        payload["security_level"] = json!("confidential");

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.security_level, "secret");
    }

    #[test]
    fn item_without_documents_has_empty_content() {
        let mut payload = detail();
        payload["documents"] = json!([]);

        let item = map_detail(&payload).expect("detail must map");
        assert_eq!(item.content, "");
    }

    #[test]
    fn maps_captured_file_item_before_parsing_finishes() {
        let payload = json!({
            "id": "11111111-1111-1111-1111-111111111111",
            "title": "report.docx",
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:00:00.000000+00:00"
        });

        let item = map_captured_file_item(&payload, "C:\\docs\\report.docx")
            .expect("fallback mapping must succeed");

        assert_eq!(item.content, "");
        assert_eq!(item.source.kind, "file");
        assert_eq!(item.source.label, "report.docx");
        assert_eq!(
            item.source.location.as_deref(),
            Some("C:\\docs\\report.docx")
        );
        assert_eq!(item.save_mode, "managed");
    }

    #[test]
    fn maps_parsing_settings_and_status() {
        let settings = map_parsing_settings(&json!({
            "ocr_engine": "auto",
            "tesseract_path": "",
            "ocr_languages": "chi_sim+eng",
            "windows_ocr_language": "",
            "asr_engine": "auto",
            "asr_command": "",
            "asr_model": "",
            "asr_language": "zh",
            "faster_whisper_model": "base"
        }))
        .expect("settings must map");
        assert_eq!(settings.ocr_engine, "auto");
        assert_eq!(settings.asr_language, "zh");

        let core = parsing_settings_to_core(&settings);
        assert_eq!(core["ocr_engine"], "auto");
        assert_eq!(core["ocr_languages"], "chi_sim+eng");

        let status = map_parsing_status(&json!({
            "settings": {
                "ocr_engine": "auto",
                "asr_engine": "auto",
                "ocr_languages": "chi_sim+eng",
                "asr_language": "zh"
            },
            "ocr": {
                "mode": "auto",
                "engine": "windows-ocr",
                "available": true,
                "detail": "中文(简体，中国)"
            },
            "asr": {
                "mode": "auto",
                "engine": "null",
                "available": false,
                "detail": "未检测到可用的语音转写引擎"
            }
        }))
        .expect("status must map");
        assert_eq!(status.ocr.engine, "windows-ocr");
        assert!(status.ocr.available);
        assert!(!status.asr.available);
    }

    #[test]
    fn maps_task_center_job_and_counts() {
        let payload = json!({
            "id": "33333333-3333-3333-3333-333333333333",
            "item_id": "11111111-1111-1111-1111-111111111111",
            "item_title": "季度报告.docx",
            "type": "parse_document",
            "status": "failed",
            "progress": 70,
            "attempts": 3,
            "max_attempts": 3,
            "error_code": "unsupported_format",
            "error_message": "no parser supports this input format",
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:00:01.000000+00:00",
            "started_at": "2026-11-26T12:00:00.500000+00:00",
            "finished_at": "2026-11-26T12:00:01.000000+00:00",
            "next_attempt_at": null
        });

        let job = map_job(&payload).expect("job must map");
        assert_eq!(job.job_type, "parse_document");
        assert_eq!(job.item_title.as_deref(), Some("季度报告.docx"));
        assert_eq!(job.status, "failed");
        assert_eq!(job.progress, 70);
        assert_eq!(job.error_code.as_deref(), Some("unsupported_format"));

        let counts = map_job_counts(&json!({"queued": 2, "running": 1, "failed": 4}));
        assert_eq!(counts.queued, 2);
        assert_eq!(counts.running, 1);
        assert_eq!(counts.failed, 4);
        assert_eq!(counts.succeeded, 0);
    }
}
