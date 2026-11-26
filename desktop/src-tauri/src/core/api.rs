//! High-level application calls used by the Tauri commands.
//!
//! Every method opens a short-lived named-pipe connection and speaks the
//! documented JSON-RPC methods.  The desktop-side whitelist is intentionally
//! smaller than the transport whitelist: only capture_text, list, search and
//! get are used here.

use super::client;
use super::connection::CoreConnection;
use super::dto::{self, CaptureTextResult, LibraryItem, SearchItemsResult};
use super::error::{CoreError, CoreResult};
use serde_json::{json, Value};
use std::collections::HashSet;

const DEFAULT_LIMIT: u32 = 50;
const MAX_LIST_LIMIT: u32 = 200;
const MAX_SEARCH_LIMIT: u32 = 100;

pub fn capture_text(
    connection: &CoreConnection,
    text: &str,
    title: Option<&str>,
    security_level: Option<&str>,
) -> CoreResult<CaptureTextResult> {
    let mut params = json!({ "text": text });
    if let Some(title) = title.map(str::trim).filter(|value| !value.is_empty()) {
        params["title"] = json!(title);
    }
    if let Some(security_level) = security_level {
        params["security_level"] = json!(security_level);
    }

    let response = client::call(connection, "capture_text", params)?;
    let item_value = response
        .get("item")
        .ok_or_else(|| CoreError::ipc("本地核心返回的收入结果缺少 item。"))?;
    let item_id = item_value
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| response.get("item_id").and_then(Value::as_str))
        .ok_or_else(|| CoreError::ipc("本地核心返回的收入结果缺少条目 ID。"))?;

    // Prefer the core's full detail payload.  If only this follow-up read fails,
    // the capture itself already succeeded; map the returned item and the exact
    // submitted text instead of falsely reporting that nothing was saved.
    let item = match client::call(connection, "get", json!({ "item_id": item_id })) {
        Ok(detail) => dto::map_detail(&detail)?,
        Err(_) => dto::map_captured_text_item(item_value, text)?,
    };

    Ok(CaptureTextResult { item, job_id: None })
}

pub fn get_item(connection: &CoreConnection, item_id: &str) -> CoreResult<Option<LibraryItem>> {
    match client::call(connection, "get", json!({ "item_id": item_id })) {
        Ok(detail) => Ok(Some(dto::map_detail(&detail)?)),
        Err(error) if error.code == "not_found" => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn search_items(
    connection: &CoreConnection,
    raw_query: &str,
    limit: Option<u32>,
) -> CoreResult<SearchItemsResult> {
    let query = raw_query.trim();
    let requested_limit = limit.unwrap_or(DEFAULT_LIMIT);

    let (item_ids, normalized_query) = if query.is_empty() {
        let page_limit = requested_limit.clamp(1, MAX_LIST_LIMIT);
        let response = client::call(
            connection,
            "list",
            json!({ "limit": page_limit, "offset": 0 }),
        )?;
        (item_ids_from_list(&response)?, String::new())
    } else {
        let page_limit = requested_limit.clamp(1, MAX_SEARCH_LIMIT);
        let response = client::call(
            connection,
            "search",
            json!({ "query": query, "limit": page_limit }),
        )?;
        (
            item_ids_from_search(&response)?,
            query.to_string(),
        )
    };

    let items = load_items(connection, item_ids)?;
    Ok(SearchItemsResult {
        total: items.len(),
        items,
        query: normalized_query,
    })
}

fn item_ids_from_list(response: &Value) -> CoreResult<Vec<String>> {
    let items = response
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| CoreError::ipc("本地核心 list 响应缺少 items。"))?;

    items
        .iter()
        .map(|item| {
            item.get("id")
                .and_then(Value::as_str)
                .map(str::to_string)
                .ok_or_else(|| CoreError::ipc("本地核心 list 条目缺少 id。"))
        })
        .collect()
}

fn item_ids_from_search(response: &Value) -> CoreResult<Vec<String>> {
    let results = response
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| CoreError::ipc("本地核心 search 响应缺少 results。"))?;

    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for result in results {
        let item_id = result
            .get("item_id")
            .and_then(Value::as_str)
            .ok_or_else(|| CoreError::ipc("本地核心 search 结果缺少 item_id。"))?;
        if seen.insert(item_id.to_string()) {
            ids.push(item_id.to_string());
        }
    }
    Ok(ids)
}

fn load_items(connection: &CoreConnection, item_ids: Vec<String>) -> CoreResult<Vec<LibraryItem>> {
    // The v1 contract exposes item summaries plus a detail method.  Fetch detail
    // for each visible row so content and source are real; this N+1 is bounded
    // by the desktop page limit and can later be replaced by a core aggregate DTO.
    let mut items = Vec::with_capacity(item_ids.len());
    for item_id in item_ids {
        if let Some(item) = get_item(connection, &item_id)? {
            items.push(item);
        }
    }
    Ok(items)
}
