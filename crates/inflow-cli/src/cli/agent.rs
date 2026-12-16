use super::args::{AgentAskArgs, AgentAuditArgs};
use super::messages::pick;
use super::present::{print_json, text_field};
use super::u32_arg;

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write;

// ----------------------------------------------------------------------
// Agent
// ----------------------------------------------------------------------

pub(super) fn handle_agent_ask(
    args: &AgentAskArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let confirmed: BTreeSet<String> = BTreeSet::new();
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.agent_ask(
        &args.question,
        args.session_id.as_deref(),
        args.mode.mode(),
        limit,
        &confirmed,
    )?;
    if json {
        print_json(out, &success_envelope(payload));
        return Ok(());
    }
    let locale = core.runtime_locale();
    if let Some(answer) = payload.get("answer").and_then(Value::as_str) {
        if answer.is_empty() {
            let _ = writeln!(out, "{}", pick(locale, "（无回答）", "(no answer)"));
        } else {
            let _ = writeln!(out, "{answer}");
        }
    } else {
        let _ = writeln!(out, "{}", pick(locale, "（无回答）", "(no answer)"));
    }
    for citation in payload
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            out,
            "[{}] {} ({})",
            text_field(citation, "index"),
            text_field(citation, "title"),
            text_field(citation, "item_id")
        );
    }
    let _ = writeln!(
        out,
        "\nmode={} status={} steps={}",
        text_field(&payload, "mode"),
        text_field(&payload, "status"),
        text_field(&payload, "steps")
    );
    for record in payload
        .get("tool_trace")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let mut line = format!(
            "- {} ok={}",
            text_field(record, "name"),
            record.get("ok").and_then(Value::as_bool).unwrap_or(false)
        );
        if let Some(error_code) = record.get("error_code").and_then(Value::as_str) {
            line.push_str(&format!(" error={error_code}"));
        }
        let _ = writeln!(out, "{line}");
    }
    Ok(())
}

pub(super) fn handle_agent_audit(
    args: &AgentAuditArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let audit = core.agent_audit(args.session_id.as_deref(), limit)?;
    let entries = match audit {
        Value::Array(entries) => entries,
        other => vec![other],
    };
    let count = entries.len();
    let data = json!({"entries": entries, "count": count});
    if json {
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let locale = core.runtime_locale();
    if count == 0 {
        let _ = writeln!(
            out,
            "{}",
            pick(locale, "暂无 Agent 审计记录。", "No agent audit entries.")
        );
        return Ok(());
    }
    for entry in data
        .get("entries")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            out,
            "{}  {:<16} {:<18} risk={} session={}",
            text_field(entry, "created_at"),
            text_field(entry, "tool"),
            text_field(entry, "outcome"),
            text_field(entry, "risk"),
            text_field(entry, "session_id")
        );
        if let Some(error_code) = entry.get("error_code").and_then(Value::as_str) {
            let _ = writeln!(out, "  {}: {error_code}", pick(locale, "错误", "error"));
        }
    }
    Ok(())
}
