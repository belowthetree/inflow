use super::args::{IndexPendingArgs, RagConfigureArgs};
use super::messages::pick;
use super::present::{print_json, print_pretty_json, print_rag_status, text_field};
use super::u32_arg;

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use serde_json::{json, Map, Value};
use std::io::Write;

// ----------------------------------------------------------------------
// Index / RAG
// ----------------------------------------------------------------------

pub(super) fn handle_index_status(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.index_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "索引代数:  ", "Generation:"),
        text_field(&data, "active_generation")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "分块器:    ", "Chunker:   "),
        text_field(&data, "chunker_version")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "状态:      ", "Status:    "),
        text_field(&data, "status")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "文档数:    ", "Documents: "),
        text_field(&data, "document_count")
    );
    let _ = writeln!(
        out,
        "{} {}",
        pick(locale, "分块数:    ", "Chunks:    "),
        text_field(&data, "chunk_count")
    );
    Ok(())
}

pub(super) fn handle_index_rebuild(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.rebuild_index()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    match core.runtime_locale() {
        inflow_core::Locale::ZhCn => {
            let _ = writeln!(
                out,
                "已构建索引代数 {}（{} 篇文档，{} 个分块）",
                text_field(&data, "active_generation"),
                text_field(&data, "document_count"),
                text_field(&data, "chunk_count")
            );
        }
        inflow_core::Locale::En => {
            let _ = writeln!(
                out,
                "Built generation {} ({} documents, {} chunks)",
                text_field(&data, "active_generation"),
                text_field(&data, "document_count"),
                text_field(&data, "chunk_count")
            );
        }
    }
    Ok(())
}

pub(super) fn handle_index_vectors(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.rebuild_vector_index()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    match core.runtime_locale() {
        inflow_core::Locale::ZhCn => {
            let _ = writeln!(
                out,
                "已构建向量代数 {}（{} 个分块，{}/{}，dims={}）",
                text_field(&data, "generation"),
                text_field(&data, "chunk_count"),
                text_field(&data, "provider_id"),
                text_field(&data, "model"),
                text_field(&data, "dimensions")
            );
        }
        inflow_core::Locale::En => {
            let _ = writeln!(
                out,
                "Built embedding generation {} ({} chunks, {}/{}, dims={})",
                text_field(&data, "generation"),
                text_field(&data, "chunk_count"),
                text_field(&data, "provider_id"),
                text_field(&data, "model"),
                text_field(&data, "dimensions")
            );
        }
    }
    Ok(())
}

pub(super) fn handle_index_pending(
    args: &IndexPendingArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.index_pending_vectors(limit)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let locale = core.runtime_locale();
    match locale {
        inflow_core::Locale::ZhCn => {
            let _ = writeln!(
                out,
                "已向量化 {} 个分块。",
                text_field(&data, "embedded_chunks")
            );
        }
        inflow_core::Locale::En => {
            let _ = writeln!(
                out,
                "Embedded {} chunk(s).",
                text_field(&data, "embedded_chunks")
            );
        }
    }
    let pending = data
        .get("pending_items")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if !pending.is_empty() {
        let joined = pending
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(
            out,
            "{}: {joined}",
            pick(locale, "仍有待处理", "Still pending")
        );
    }
    Ok(())
}

pub(super) fn handle_rag_status(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.rag_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_rag_status(&data, core.runtime_locale(), out);
    Ok(())
}

pub(super) fn handle_rag_settings(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.rag_settings()?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_pretty_json(out, &data);
    }
    Ok(())
}

pub(super) fn handle_rag_configure(
    args: &RagConfigureArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut embedding = Map::new();
    if let Some(provider) = args.embedding_provider {
        embedding.insert("provider".to_owned(), json!(provider.wire()));
    }
    insert_optional(&mut embedding, "model", args.embedding_model.as_deref());
    if let Some(dimensions) = args.embedding_dimensions {
        embedding.insert("dimensions".to_owned(), json!(dimensions));
    }
    insert_optional(
        &mut embedding,
        "base_url",
        args.embedding_base_url.as_deref(),
    );
    insert_optional(
        &mut embedding,
        "api_key_env",
        args.embedding_api_key_env.as_deref(),
    );
    if let Some(device) = args.embedding_device {
        embedding.insert("device".to_owned(), json!(device.wire()));
    }

    let mut llm = Map::new();
    if let Some(provider) = args.llm_provider {
        llm.insert("provider".to_owned(), json!(provider.wire()));
    }
    insert_optional(&mut llm, "model", args.llm_model.as_deref());
    insert_optional(&mut llm, "base_url", args.llm_base_url.as_deref());
    insert_optional(&mut llm, "api_key_env", args.llm_api_key_env.as_deref());
    if let Some(temperature) = args.llm_temperature {
        llm.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(max_tokens) = args.llm_max_tokens {
        llm.insert("max_tokens".to_owned(), json!(max_tokens));
    }

    if embedding.is_empty() && llm.is_empty() {
        return Err(IwError::validation(
            "settings",
            "provide at least one RAG setting to update",
        ));
    }
    let mut patch = Map::new();
    if !embedding.is_empty() {
        patch.insert("embedding".to_owned(), Value::Object(embedding));
    }
    if !llm.is_empty() {
        patch.insert("llm".to_owned(), Value::Object(llm));
    }
    let data = core.update_rag_settings(&Value::Object(patch))?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_rag_status(&data, core.runtime_locale(), out);
    }
    Ok(())
}

pub(super) fn insert_optional(map: &mut Map<String, Value>, key: &str, value: Option<&str>) {
    if let Some(value) = value {
        map.insert(key.to_owned(), json!(value));
    }
}
