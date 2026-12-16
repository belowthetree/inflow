use super::args::{AddArgs, AddTextArgs, AddUrlArgs, ListArgs, ShowArgs};
use super::messages::pick;
use super::present::{emit_capture, print_item, print_json};
use super::{parse_cloud_policy, parse_item_type, parse_security_level, u32_arg};

use crate::contracts::success_envelope;
use chrono::SecondsFormat;
use inflow_core::dto::{CaptureFileInput, CaptureTextInput, CaptureUrlInput};
use inflow_core::{ErrorCode, IwCore, IwError};
use serde_json::json;
use std::io::{Read, Write};

// ----------------------------------------------------------------------
// Capture
// ----------------------------------------------------------------------

pub(super) fn handle_add(
    args: &AddArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let mut input = CaptureFileInput::new(args.path.clone());
    input.storage_mode = Some(args.mode.storage_mode());
    input.title.clone_from(&args.title);
    input.item_type = parse_item_type(args.item_type.as_deref())?;
    input.security_level = parse_security_level(args.security_level.as_deref())?;
    input.cloud_policy = parse_cloud_policy(args.cloud_policy.as_deref())?;
    input.source_app.clone_from(&args.source_app);
    input.enqueue_parse = true;
    let captured = core.capture_file(input)?;
    let job_id = captured.job_id;
    let item = captured.item;
    emit_capture(out, json, core.runtime_locale(), &item, job_id.as_deref());
    Ok(())
}

pub(super) fn handle_add_text(
    args: &AddTextArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
    stdin: &mut dyn Read,
) -> Result<(), IwError> {
    let item_type = parse_item_type(args.item_type.as_deref())?;
    let text = if args.text == "-" {
        let mut buffer = String::new();
        stdin
            .read_to_string(&mut buffer)
            .map_err(|_| IwError::new(ErrorCode::FilesystemError, "failed to read stdin"))?;
        buffer
    } else {
        args.text.clone()
    };
    let captured = core.capture_text(CaptureTextInput {
        text,
        title: args.title.clone(),
        item_type,
        security_level: parse_security_level(args.security_level.as_deref())?,
        cloud_policy: parse_cloud_policy(args.cloud_policy.as_deref())?,
        source_app: args.source_app.clone(),
        metadata: None,
    })?;
    let job_id = captured.job_id;
    let item = captured.item;
    emit_capture(out, json, core.runtime_locale(), &item, job_id.as_deref());
    Ok(())
}

pub(super) fn handle_add_url(
    args: &AddUrlArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let captured = core.capture_url(CaptureUrlInput {
        url: args.url.clone(),
        title: args.title.clone(),
        security_level: parse_security_level(args.security_level.as_deref())?,
        cloud_policy: parse_cloud_policy(args.cloud_policy.as_deref())?,
        source_app: args.source_app.clone(),
        metadata: None,
        enqueue_fetch: false,
    })?;
    emit_capture(out, json, core.runtime_locale(), &captured.item, None);
    Ok(())
}

pub(super) fn handle_show(
    args: &ShowArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let item = core
        .get_item_including_deleted(&args.item_id, args.include_deleted)?
        .ok_or_else(|| IwError::item_not_found(&args.item_id))?;
    if json {
        print_json(out, &success_envelope(json!(item)));
        return Ok(());
    }
    print_item(&item, core.runtime_locale(), out);
    Ok(())
}

pub(super) fn handle_list(
    args: &ListArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let limit = u32_arg(args.limit, "limit")?;
    let offset = u32_arg(args.offset, "offset")?;
    let item_type = parse_item_type(args.item_type.as_deref())?;
    let security_level = parse_security_level(args.security_level.as_deref())?;
    let items = core.list_filtered(
        limit,
        offset,
        item_type,
        security_level,
        args.include_deleted,
    )?;
    let count = items.len();
    if json {
        let data = json!({
            "items": items,
            "count": count,
            "limit": limit,
            "offset": offset,
            "include_deleted": args.include_deleted,
        });
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    let locale = core.runtime_locale();
    if items.is_empty() {
        let _ = writeln!(out, "{}", pick(locale, "暂无条目。", "No items."));
        return Ok(());
    }
    let _ = writeln!(
        out,
        "{}",
        pick(
            locale,
            "ID                                    类型       更新时间                  标题",
            "ID                                    TYPE       UPDATED                   TITLE"
        )
    );
    for item in &items {
        let deleted = if item.deleted_at.is_some() {
            pick(locale, " [已删除]", " [deleted]")
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{}  {:<9}  {:<24}  {}{deleted}",
            item.id,
            item.primary_type.as_str(),
            item.updated_at.to_rfc3339_opts(SecondsFormat::Secs, true),
            item.title
        );
    }
    match locale {
        inflow_core::Locale::ZhCn => {
            let _ = writeln!(out, "\n共 {count} 条条目；limit={limit} offset={offset}");
        }
        inflow_core::Locale::En => {
            let _ = writeln!(out, "\n{count} item(s); limit={limit} offset={offset}");
        }
    }
    Ok(())
}
