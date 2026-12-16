use super::args::EntitiesSearchArgs;
use super::messages::pick;
use super::present::{print_json, text_field};
use super::u32_arg;

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use serde_json::Value;
use std::io::Write;

/// Largest accepted entity-search page size (the same bound as the MCP tool).
const MAX_ENTITY_SEARCH_LIMIT: u32 = 20;

pub(super) fn handle_entities_search(
    args: &EntitiesSearchArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    if !(1..=MAX_ENTITY_SEARCH_LIMIT).contains(&limit) {
        return Err(IwError::validation(
            "limit",
            format!("limit must be between 1 and {MAX_ENTITY_SEARCH_LIMIT}"),
        )
        .with_detail("max", MAX_ENTITY_SEARCH_LIMIT));
    }
    // The kind is validated by the core facade itself (trimmed, case-insensitive
    // `category` / `tag` / `narrative`), so the CLI never invents a second rule.
    let payload = core.semantic_entity_search(&args.query, &args.kind, limit)?;
    if json {
        print_json(out, &success_envelope(payload));
        return Ok(());
    }
    print_entities(&payload, core.runtime_locale(), out);
    Ok(())
}

fn print_entities(payload: &Value, locale: inflow_core::Locale, out: &mut dyn Write) {
    let hits = payload
        .get("hits")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if hits.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无实体。", "No entities."));
        return;
    }
    for hit in &hits {
        let score = hit.get("score").and_then(Value::as_f64).unwrap_or(0.0);
        let _ = writeln!(
            out,
            "{score:.3}  {}  {}  {} ({})",
            text_field(hit, "kind"),
            text_field(hit, "key"),
            text_field(hit, "title"),
            text_field(hit, "item_count")
        );
    }
}
