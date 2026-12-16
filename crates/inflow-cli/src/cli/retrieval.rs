use super::args::{AskArgs, SearchArgs};
use super::present::{print_answer, print_json, print_search};
use super::{build_filters, u32_arg};

use crate::contracts::success_envelope;
use inflow_core::{IwCore, IwError};
use serde_json::json;
use std::io::Write;

pub(super) fn handle_search(
    args: &SearchArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let filters = build_filters(
        args.item_type.as_deref(),
        args.category.as_deref(),
        &args.tags,
        args.updated_after.as_deref(),
        args.updated_before.as_deref(),
        args.security_level.as_deref(),
    )?;
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.search_hybrid(&args.query, limit, args.mode.mode(), &filters)?;
    if json {
        // Keep the historical document-level `results` key for scripts while
        // exposing the fused hits and channel diagnostics.
        let mut data = payload;
        let hits = data.get("hits").cloned().unwrap_or_else(|| json!([]));
        if let Some(map) = data.as_object_mut() {
            map.insert("results".to_owned(), hits);
        }
        print_json(out, &success_envelope(data));
        return Ok(());
    }
    print_search(payload, core.runtime_locale(), out);
    Ok(())
}

pub(super) fn handle_ask(
    args: &AskArgs,
    core: &IwCore,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), IwError> {
    let filters = build_filters(
        args.item_type.as_deref(),
        args.category.as_deref(),
        &args.tags,
        args.updated_after.as_deref(),
        args.updated_before.as_deref(),
        args.security_level.as_deref(),
    )?;
    let limit = u32_arg(args.limit, "limit")?;
    let payload = core.ask(&args.question, limit, args.mode.mode(), &filters)?;
    if json {
        print_json(out, &success_envelope(payload));
        return Ok(());
    }
    print_answer(&payload, core.runtime_locale(), out);
    Ok(())
}
