use super::messages::pick;
use crate::contracts::{pending_job_hint_for, success_envelope};
use chrono::SecondsFormat;
use inflow_core::dto::{
    LibraryItem, WhisperModelOrigin, WhisperModelProfileInfo, WhisperModelStatus,
};
use inflow_core::{IwError, Locale};
use serde_json::{json, Value};
use std::io::Write;

pub(super) fn emit_capture(
    out: &mut dyn Write,
    json: bool,
    locale: Locale,
    item: &LibraryItem,
    job_id: Option<&str>,
) {
    let pending = job_id.is_some();
    let hint = pending_job_hint_for(pending, locale);
    if json {
        let data = json!({
            "item_id": item.id,
            "item": item,
            "job_id": job_id,
            "pending": pending,
            "hint": hint,
        });
        print_json(out, &success_envelope(data));
        return;
    }
    let _ = writeln!(
        out,
        "{} {}: {}",
        pick(locale, "已收入", "Captured"),
        item.id,
        item.title
    );
    let _ = writeln!(
        out,
        "  {}: {}",
        pick(locale, "类型", "type"),
        item.primary_type.as_str()
    );
    let _ = writeln!(
        out,
        "  {}: {}",
        pick(locale, "创建时间", "created"),
        item.created_at.to_rfc3339_opts(SecondsFormat::Secs, true)
    );
    if let Some(job_id) = job_id {
        let _ = writeln!(out, "  {}: {job_id}", pick(locale, "任务", "job"));
    }
    if let Some(hint) = hint {
        let _ = writeln!(out, "{hint}");
    }
}

pub(super) fn print_search(payload: Value, locale: Locale, out: &mut dyn Write) {
    let hits = payload
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if hits.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "无结果。", "No results."));
        if payload
            .get("degraded")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            let _ = writeln!(
                out,
                "  {}: {}",
                pick(locale, "说明", "note"),
                text_field(&payload, "degraded_reason")
            );
        }
        return;
    }
    if payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let reason = text_field(&payload, "degraded_reason");
        match locale {
            Locale::ZhCn => {
                let _ = writeln!(out, "说明: 向量通道已降级（{reason}）");
            }
            Locale::En => {
                let _ = writeln!(out, "note: vector channel degraded ({reason})");
            }
        }
    }
    for (index, hit) in hits.iter().enumerate() {
        let mut channels: Vec<&str> = Vec::new();
        if !hit.get("fts_rank").is_none_or(Value::is_null) {
            channels.push("fts");
        }
        if !hit.get("vector_rank").is_none_or(Value::is_null) {
            channels.push("vector");
        }
        let channel = if channels.is_empty() {
            "n/a".to_owned()
        } else {
            channels.join("/")
        };
        let score = hit.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        let _ = writeln!(
            out,
            "{}. {score:.6}  {}  [{}]  ({channel})",
            index + 1,
            text_field(hit, "title"),
            text_field(hit, "primary_type")
        );
        let _ = writeln!(out, "   {}", text_field(hit, "item_id"));
        if let Some(locator) = hit.get("source_locator").and_then(Value::as_str) {
            let _ = writeln!(out, "   locator: {locator}");
        }
        let snippet = hit
            .get("snippet")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !snippet.is_empty() {
            let _ = writeln!(out, "   {snippet}");
        }
    }
}

pub(super) fn print_answer(payload: &Value, locale: Locale, out: &mut dyn Write) {
    if let Some(answer) = payload.get("answer").and_then(Value::as_str) {
        if !answer.is_empty() {
            let _ = writeln!(out, "{answer}");
        }
    }
    for citation in payload
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let locator = citation
            .get("source_locator")
            .and_then(Value::as_str)
            .map(|locator| format!("  locator={locator}"))
            .unwrap_or_default();
        let _ = writeln!(
            out,
            "[{}] {} ({}){locator}",
            text_field(citation, "index"),
            text_field(citation, "title"),
            text_field(citation, "item_id")
        );
    }
    let _ = writeln!(
        out,
        "\nmode={} status={} grounded={}",
        text_field(payload, "mode"),
        text_field(payload, "status"),
        payload
            .get("grounded")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    );
    if payload
        .get("degraded")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        let _ = writeln!(
            out,
            "{}: {}",
            pick(locale, "已降级", "degraded"),
            text_field(payload, "degraded_reason")
        );
    }
    let excluded = payload
        .get("excluded_cloud_items")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if excluded > 0 {
        match locale {
            Locale::ZhCn => {
                let _ = writeln!(out, "已排除 {excluded} 条仅本地条目（未发送至远端模型）");
            }
            Locale::En => {
                let _ = writeln!(
                    out,
                    "excluded from remote model: {excluded} local-only item(s)"
                );
            }
        }
    }
}

pub(super) fn print_item(item: &LibraryItem, locale: Locale, out: &mut dyn Write) {
    let _ = writeln!(out, "ID:       {}", item.id);
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "标题:    ", "Title:   "),
        item.title
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "类型:    ", "Type:    "),
        item.primary_type.as_str()
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "安全级别:", "Security:"),
        item.security_level.as_str()
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "创建时间:", "Created: "),
        item.created_at.to_rfc3339_opts(SecondsFormat::Micros, true)
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "更新时间:", "Updated: "),
        item.updated_at.to_rfc3339_opts(SecondsFormat::Micros, true)
    );
    if let Some(deleted_at) = item.deleted_at {
        let _ = writeln!(
            out,
            "{} {}",
            pick(locale, "删除时间:", "Deleted: "),
            deleted_at.to_rfc3339_opts(SecondsFormat::Micros, true)
        );
    }
    let _ = writeln!(
        out,
        "{} {} ({})",
        pick(locale, "来源:    ", "Source:  "),
        item.source.label,
        item.source.kind.as_str()
    );
    if let Some(location) = &item.source.location {
        let _ = writeln!(out, "{} {location}", pick(locale, "位置:    ", "Locator: "));
    }
    if !item.content.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "正文:", "Text:"));
        let _ = writeln!(out, "{}", item.content);
    }
}

pub(super) fn print_jobs(data: &Value, locale: Locale, out: &mut dyn Write) {
    let jobs = data
        .get("jobs")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if jobs.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无任务。", "No jobs."));
        return;
    }
    for job in &jobs {
        let item = job
            .get("item_title")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                job.get("item_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| "-".to_owned());
        let _ = writeln!(
            out,
            "{}  {:<10}  {:<16}  progress={:>3}%  attempts={}/{}  item={item}",
            text_field(job, "id"),
            text_field(job, "status"),
            text_field(job, "type"),
            text_field(job, "progress"),
            text_field(job, "attempts"),
            text_field(job, "max_attempts")
        );
        if let Some(error_code) = job.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(
                out,
                "  {}: {error_code}: {}",
                pick(locale, "错误", "error"),
                job.get("error_message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
            );
        }
    }
}

pub(super) fn print_rag_status(data: &Value, locale: Locale, out: &mut dyn Write) {
    let embedding = data.get("embedding").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "{}: {} / {} (dims={}, {})",
        pick(locale, "嵌入模型", "Embedding"),
        text_field(&embedding, "provider"),
        text_field(&embedding, "model"),
        text_field(&embedding, "dimensions"),
        if embedding
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            pick(locale, "可用", "available")
        } else {
            pick(locale, "不可用", "unavailable")
        }
    );
    let vector = data.get("vector_index").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "{}: generation={} status={} chunks={}/{} pending={} usable={}",
        pick(locale, "向量索引", "Vector index"),
        text_field(&vector, "generation"),
        text_field(&vector, "status"),
        text_field(&vector, "chunk_count"),
        text_field(&vector, "expected_chunk_count"),
        text_field(&vector, "pending_chunks"),
        vector
            .get("usable")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    );
    if let Some(last_error) = vector.get("last_error").and_then(Value::as_str) {
        let _ = writeln!(
            out,
            "  {}: {last_error}",
            pick(locale, "最近错误", "last error")
        );
    }
    let chat = data.get("chat").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "{}: {} / {} ({})",
        pick(locale, "对话模型", "Chat"),
        text_field(&chat, "provider"),
        text_field(&chat, "model"),
        if chat
            .get("available")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            pick(locale, "可用", "available")
        } else {
            pick(locale, "不可用", "unavailable")
        }
    );
    let index = data.get("index").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "{}: generation={} chunks={}",
        pick(locale, "分块索引", "Chunk index"),
        text_field(&index, "active_generation"),
        text_field(&index, "chunk_count")
    );
}

pub(super) fn print_memory_status(data: &Value, locale: Locale, out: &mut dyn Write) {
    let collection = data.get("collection").cloned().unwrap_or(Value::Null);
    let outbox = data.get("outbox").cloned().unwrap_or(Value::Null);
    let counts = outbox.get("counts").cloned().unwrap_or(Value::Null);
    let snapshots = data.get("snapshots").cloned().unwrap_or(Value::Null);
    let totals = data.get("counts").cloned().unwrap_or(Value::Null);
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "结构版本:   ", "Schema:     "),
        text_field(data, "schema_version")
    );
    let _ = writeln!(
        out,
        "{} {} store_query_text={} backfill={}",
        pick(locale, "采集状态:   ", "Collection: "),
        if collection
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            pick(locale, "已启用", "enabled")
        } else {
            pick(locale, "已禁用", "disabled")
        },
        if collection
            .get("store_query_text")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        text_field(&collection, "backfill_status")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "观察起点:   ", "Observing:  "),
        text_field(&collection, "observation_started_at")
    );
    let _ = writeln!(
        out,
        "{} head={} pending={} processing={} done={} failed={}",
        pick(locale, "发件箱:     ", "Outbox:     "),
        text_field(&outbox, "head_sequence"),
        count_field(&counts, "pending"),
        count_field(&counts, "processing"),
        count_field(&counts, "done"),
        count_field(&counts, "failed")
    );
    let _ = writeln!(
        out,
        "{} ready={} stale={} failed={} building={}",
        pick(locale, "快照:       ", "Snapshots:  "),
        count_field(&snapshots, "ready_count"),
        count_field(&snapshots, "stale_count"),
        count_field(&snapshots, "failed_count"),
        count_field(&snapshots, "building_count")
    );
    let _ = writeln!(
        out,
        "{} entries={} events={} demands={} suppressions={}",
        pick(locale, "计数:       ", "Counts:     "),
        count_field(&totals, "entries"),
        count_field(&totals, "events"),
        count_field(&totals, "demands"),
        count_field(&totals, "suppressions")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "覆盖度:     ", "Coverage:   "),
        text_field(&coverage, "state")
    );
}

pub(super) fn emit_model_status(
    out: &mut dyn Write,
    json: bool,
    locale: Locale,
    status: &WhisperModelStatus,
) -> Result<(), IwError> {
    if json {
        print_json(out, &success_envelope(model_status_value(status)?));
        return Ok(());
    }
    match &status.model {
        Some(model) => match locale {
            Locale::ZhCn => {
                let _ = writeln!(
                    out,
                    "当前 Whisper 模型: {}（{} 字节，{}）",
                    model.name,
                    model.size_bytes,
                    origin_label(model.origin, locale)
                );
            }
            Locale::En => {
                let _ = writeln!(
                    out,
                    "Selected whisper model: {} ({} bytes, {})",
                    model.name,
                    model.size_bytes,
                    origin_label(model.origin, locale)
                );
            }
        },
        None => {
            let _ = writeln!(
                out,
                "{}",
                pick(
                    locale,
                    "当前 Whisper 模型: 未配置",
                    "Selected whisper model: not configured"
                )
            );
        }
    }
    let _ = writeln!(
        out,
        "{}: {} ({})",
        pick(locale, "ASR 可用", "ASR available"),
        yes_no(status.available, locale),
        status.detail
    );
    Ok(())
}

pub(super) fn model_status_value(status: &WhisperModelStatus) -> Result<Value, IwError> {
    serde_json::to_value(status)
        .map_err(|_| IwError::internal("failed to serialize the whisper model status"))
}

pub(super) fn profile_line(profile: &WhisperModelProfileInfo) -> String {
    format!(
        "{:<24} {:<20} {:>8}  {}",
        profile.id,
        profile.file_name,
        size_mib(profile.size_bytes),
        profile.label
    )
}

pub(super) fn size_mib(bytes: u64) -> String {
    format!("{:.0} MiB", bytes as f64 / (1024.0 * 1024.0))
}

pub(super) fn origin_label(origin: WhisperModelOrigin, locale: Locale) -> &'static str {
    match (origin, locale) {
        (WhisperModelOrigin::Managed, Locale::ZhCn) => "托管",
        (WhisperModelOrigin::Custom, Locale::ZhCn) => "自定义",
        (WhisperModelOrigin::Managed, Locale::En) => "managed",
        (WhisperModelOrigin::Custom, Locale::En) => "custom",
    }
}

pub(super) fn yes_no(value: bool, locale: Locale) -> &'static str {
    match (value, locale) {
        (true, Locale::ZhCn) => "是",
        (false, Locale::ZhCn) => "否",
        (true, Locale::En) => "yes",
        (false, Locale::En) => "no",
    }
}

/// Read one field as human display text; absent/null becomes `-`.
pub(super) fn text_field(value: &Value, key: &str) -> String {
    match value.get(key) {
        None | Some(Value::Null) => "-".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    }
}

/// Read one field as a human count, defaulting to `0` when absent.
pub(super) fn count_field(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::String(text)) => text.clone(),
        _ => "0".to_owned(),
    }
}

pub(super) fn print_json(out: &mut dyn Write, value: &Value) {
    let _ = serde_json::to_writer_pretty(&mut *out, value);
    let _ = writeln!(out);
}

pub(super) fn print_pretty_json(out: &mut dyn Write, value: &Value) {
    let _ = serde_json::to_writer_pretty(&mut *out, value);
    let _ = writeln!(out);
}
