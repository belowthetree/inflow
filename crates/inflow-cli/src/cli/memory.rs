use super::args::{
    MemoryAuditArgs, MemoryClearBehaviorArgs, MemoryCompletenessArgs, MemoryCompositionArgs,
    MemoryDemandsArgs, MemoryFindArgs, MemoryOverviewArgs, MemoryReadArgs,
    MemoryUpdateSettingsArgs,
};
use super::messages::pick;
use super::present::{print_json, print_memory_status, print_pretty_json, text_field};
use super::u32_arg;

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use serde_json::{json, Map, Value};
use std::io::Write;

// ----------------------------------------------------------------------
// Persistent memory
// ----------------------------------------------------------------------

pub(super) fn handle_memory_status(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.memory_status()?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_memory_status(&data, core.runtime_locale(), out);
    Ok(())
}

pub(super) fn handle_memory_overview(
    args: &MemoryOverviewArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let read_mode = if args.live { "live" } else { "snapshot" };
    let data = core.memory_overview(read_mode, "local", None)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let composition = data.get("composition").cloned().unwrap_or(Value::Null);
    let completeness = data.get("completeness").cloned().unwrap_or(Value::Null);
    let demands = data.get("demands").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Mode:        {}", text_field(&data, "read_mode"));
    let _ = writeln!(out, "State:       {}", text_field(&data, "state"));
    let _ = writeln!(out, "As of:       {}", text_field(&data, "as_of"));
    let _ = writeln!(out, "Snapshot:    {}", text_field(&data, "snapshot_id"));
    if composition.is_object() {
        let totals = composition.get("totals").cloned().unwrap_or(Value::Null);
        let _ = writeln!(
            out,
            "Totals:      items={} assets={}",
            text_field(&totals, "item_count"),
            text_field(&totals, "asset_count")
        );
    } else {
        let _ = writeln!(out, "Totals:      - (no ready snapshot; use --live)");
    }
    if completeness.is_object() {
        let units = completeness.get("units").cloned().unwrap_or(Value::Null);
        let _ = writeln!(
            out,
            "Complete:    succeeded={} pending={} failed={} unknown={} complete={} state={}",
            text_field(&units, "succeeded"),
            text_field(&units, "pending"),
            text_field(&units, "failed"),
            text_field(&units, "unknown"),
            completeness
                .get("complete")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text_field(&completeness, "completion_state")
        );
    } else {
        let _ = writeln!(out, "Complete:    - (no ready snapshot; use --live)");
    }
    if demands.is_object() {
        let _ = writeln!(out, "Demands:     count={}", text_field(&demands, "count"));
    } else {
        let _ = writeln!(out, "Demands:     - (no ready snapshot; use --live)");
    }
    let counts = data.get("counts").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Counts:      entries={} events={}",
        text_field(&counts, "entries"),
        text_field(&counts, "events")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    Ok(())
}

pub(super) fn handle_memory_composition(
    args: &MemoryCompositionArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.memory_composition(&args.dimension, None, None, false, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(out, "Dimension:   {}", text_field(&data, "dimension"));
    let buckets = data
        .get("buckets")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if buckets.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            pick(core.runtime_locale(), "暂无分桶。", "No buckets.")
        );
    }
    for bucket in &buckets {
        let _ = writeln!(
            out,
            "  {}: items={} assets={}",
            text_field(bucket, "key"),
            text_field(bucket, "item_count"),
            text_field(bucket, "asset_count")
        );
    }
    let totals = data.get("totals").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Totals:      items={} assets={}",
        text_field(&totals, "item_count"),
        text_field(&totals, "asset_count")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    Ok(())
}

pub(super) fn handle_memory_completeness(
    args: &MemoryCompletenessArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_completeness(None, false, limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let units = data.get("units").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Units:       succeeded={} pending={} failed={} unsupported={} unknown={} not_applicable={}",
        text_field(&units, "succeeded"),
        text_field(&units, "pending"),
        text_field(&units, "failed"),
        text_field(&units, "unsupported"),
        text_field(&units, "unknown"),
        text_field(&units, "not_applicable")
    );
    let _ = writeln!(
        out,
        "Complete:    {} state={} known_success_rate={}",
        data.get("complete")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        text_field(&data, "completion_state"),
        text_field(&data, "known_success_rate")
    );
    let _ = writeln!(
        out,
        "Items:       complete={} eligible={} applicable={}",
        text_field(&data, "complete_item_count"),
        text_field(&data, "eligible_item_count"),
        text_field(&data, "applicable_count")
    );
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(
        out,
        "Coverage:    {} unknown={}",
        text_field(&coverage, "state"),
        text_field(&coverage, "unknown_count")
    );
    Ok(())
}

pub(super) fn handle_memory_demands(
    args: &MemoryDemandsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_demands(&[7, 30, 90], limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let windows = data
        .get("windows")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let joined = windows
        .iter()
        .map(|window| match window {
            Value::Number(number) => number.to_string(),
            Value::String(text) => text.clone(),
            _ => "-".to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        out,
        "Windows:     {}",
        if joined.is_empty() {
            "-".to_owned()
        } else {
            joined
        }
    );
    let demands = data
        .get("demands")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if demands.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            pick(core.runtime_locale(), "暂无需求记录。", "No demands.")
        );
        return Ok(());
    }
    for demand in &demands {
        let item_windows = demand
            .get("windows")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let summary = item_windows
            .iter()
            .map(|window| {
                format!(
                    "{}d={}",
                    text_field(window, "window_days"),
                    text_field(window, "qualified_count")
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let _ = writeln!(
            out,
            "{}  {}  pinned={}  emerging={}  {summary}  {}",
            text_field(demand, "entry_id"),
            text_field(demand, "status"),
            demand
                .get("pinned")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            demand
                .get("emerging")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            text_field(demand, "title")
        );
    }
    let _ = writeln!(out, "\n{} demand(s)", text_field(&data, "count"));
    Ok(())
}

pub(super) fn handle_memory_find(
    args: &MemoryFindArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut params = Map::new();
    params.insert("query".to_owned(), json!(args.query));
    if let Some(kind) = &args.kind {
        params.insert("kind".to_owned(), json!(kind));
    }
    if let Some(status) = &args.status {
        params.insert("status".to_owned(), json!(status));
    }
    let limit = u32_arg(args.limit, "limit")?;
    params.insert("limit".to_owned(), json!(limit));
    params.insert("audience".to_owned(), json!("local"));
    let data = core.memory_find(&Value::Object(params))?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            pick(
                core.runtime_locale(),
                "暂无记忆条目。",
                "No memory entries."
            )
        );
        return Ok(());
    }
    for entry in &entries {
        let _ = writeln!(
            out,
            "{}  {}  {}  {}  {}",
            text_field(entry, "entry_id"),
            text_field(entry, "ref"),
            text_field(entry, "status"),
            text_field(entry, "kind"),
            text_field(entry, "title")
        );
    }
    let _ = writeln!(
        out,
        "\n{} memory entry(ies); limit={} cursor={}",
        text_field(&data, "count"),
        text_field(&data, "limit"),
        text_field(&data, "cursor")
    );
    Ok(())
}

pub(super) fn handle_memory_read(
    args: &MemoryReadArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let offset = u32_arg(args.offset, "offset")?;
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_read(&args.reference, offset, limit, "local")?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entry = data.get("entry").cloned().unwrap_or(Value::Null);
    let content = data
        .get("content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let _ = writeln!(out, "Entry:       {}", text_field(&entry, "entry_id"));
    let _ = writeln!(out, "Ref:         {}", text_field(&data, "ref"));
    let _ = writeln!(
        out,
        "Revision:    {} ({})  status={}  kind={}",
        text_field(&data, "revision"),
        if data
            .get("current")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "current"
        } else {
            "old revision"
        },
        text_field(&entry, "status"),
        text_field(&entry, "kind")
    );
    let _ = writeln!(out, "Title:       {}", text_field(&entry, "title"));
    let _ = writeln!(
        out,
        "Content:     length={} offset={} shown={} next_offset={}",
        text_field(&entry, "content_length"),
        text_field(&data, "offset"),
        content.chars().count(),
        text_field(&data, "next_offset")
    );
    let _ = writeln!(out, "Audience:    {}", text_field(&data, "audience"));
    let coverage = data.get("coverage").cloned().unwrap_or(Value::Null);
    let _ = writeln!(out, "Coverage:    {}", text_field(&coverage, "state"));
    let _ = writeln!(out);
    let _ = writeln!(out, "{content}");
    Ok(())
}

pub(super) fn handle_memory_settings(
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let data = core.memory_settings()?;
    if json {
        print_json(out, &success_envelope(data));
    } else {
        print_pretty_json(out, &data);
    }
    Ok(())
}

pub(super) fn handle_memory_update_settings(
    args: &MemoryUpdateSettingsArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut patch = Map::new();
    if args.enable_collection {
        patch.insert("demand_collection_enabled".to_owned(), json!(true));
    } else if args.disable_collection {
        patch.insert("demand_collection_enabled".to_owned(), json!(false));
    }
    if args.store_query_text {
        patch.insert("store_query_text".to_owned(), json!(true));
    } else if args.no_store_query_text {
        patch.insert("store_query_text".to_owned(), json!(false));
    }
    if let Some(half_life_days) = args.half_life_days {
        if half_life_days < 0 {
            return Err(IwError::validation(
                "half_life_days",
                "half_life_days must be a non-negative integer",
            ));
        }
        let half_life_days = u32::try_from(half_life_days).unwrap_or(u32::MAX);
        patch.insert("half_life_days".to_owned(), json!(half_life_days));
    }
    if patch.is_empty() {
        return Err(IwError::validation(
            "settings",
            "provide at least one memory setting to update",
        ));
    }
    let data = core.update_memory_settings(&Value::Object(patch))?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "Memory settings updated (revision={}): collection={} store_query_text={} half_life_days={}",
        text_field(&data, "settings_revision"),
        if data
            .get("demand_collection_enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        if data
            .get("store_query_text")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "on"
        } else {
            "off"
        },
        text_field(&data, "half_life_days")
    );
    Ok(())
}

pub(super) fn handle_memory_audit(
    args: &MemoryAuditArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let data = core.memory_audit(limit, None)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let entries = data
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if entries.is_empty() {
        let _ = writeln!(
            out,
            "{}",
            pick(
                core.runtime_locale(),
                "暂无记忆审计记录。",
                "No memory audit entries."
            )
        );
        return Ok(());
    }
    for entry in &entries {
        let mut target = text_field(entry, "target_kind");
        if let Some(target_id) = entry.get("target_id").and_then(Value::as_str) {
            target = format!("{target}:{target_id}");
        }
        let _ = writeln!(
            out,
            "{}  {}  actor={}  outcome={}  target={target}",
            text_field(entry, "created_at"),
            text_field(entry, "operation"),
            text_field(entry, "actor"),
            text_field(entry, "outcome")
        );
    }
    Ok(())
}

/// Operation label the one-time token is bound to (shared with `inflow-memory`).
const CLEAR_BEHAVIOR_OPERATION: &str = "memory_clear_behavior_history";

/// Issue or use the one-time confirmation token for a behaviour-history clear.
///
/// Without `--confirm` the command only issues the token and prints it with its
/// expiry; the destructive call needs the token back, so a stray invocation can
/// never clear history on its own.
pub(super) fn handle_memory_clear_behavior(
    args: &MemoryClearBehaviorArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let Some(token) = args.confirm.as_deref() else {
        let data =
            core.memory_request_confirmation(CLEAR_BEHAVIOR_OPERATION, None, None, "local")?;
        if json {
            print_json(out, &success_envelope(data));
            return Ok(());
        }
        let locale = core.runtime_locale();
        let _ = writeln!(
            out,
            "{} {}",
            pick(locale, "确认令牌:          ", "Confirmation token:"),
            text_field(&data, "confirmation_token")
        );
        let _ = writeln!(
            out,
            "{} {}",
            pick(locale, "过期时间:          ", "Expires at:        "),
            text_field(&data, "expires_at")
        );
        let _ = writeln!(
            out,
            "{}",
            pick(
                locale,
                "请使用 --confirm <token> 重新运行以确认清空行为历史。",
                "Re-run with --confirm <token> to confirm clearing the behaviour history."
            )
        );
        return Ok(());
    };
    let data = core.memory_clear_behavior_history(token)?;
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let cleared = data.get("cleared").cloned().unwrap_or(Value::Null);
    let locale = core.runtime_locale();
    let _ = writeln!(
        out,
        "{}: events={} derived_demands={} kept_entries={}",
        pick(locale, "已清空行为历史", "Behaviour history cleared"),
        text_field(&cleared, "events"),
        text_field(&cleared, "derived_demands"),
        text_field(&data, "kept_entries")
    );
    let _ = writeln!(
        out,
        "{}: {}",
        pick(locale, "发生时间", "Occurred at"),
        text_field(&data, "occurred_at")
    );
    Ok(())
}
