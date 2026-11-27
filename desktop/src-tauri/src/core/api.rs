//! High-level application calls used by the Tauri commands.
//!
//! Every method opens a short-lived named-pipe connection and speaks the
//! documented JSON-RPC methods.  The desktop-side whitelist is intentionally
//! smaller than the transport whitelist: only capture_text, list_details,
//! search_details and get are used here.  List and search use the core's
//! aggregate detail payloads so one page costs one IPC round trip instead of
//! one detail request per visible row.

use super::client;
use super::connection::CoreConnection;
use super::dto::{
    self, AgentAskResult, AgentCancelResult, AgentRunPage, AgentRunStarted, AgentSessionDetail,
    AgentSessionList, AgentStartInput, BackgroundJob, CaptureFileResult, CaptureTextResult,
    JobCounts, LibraryItem, ModelList, ModelListInput, ModelProbe, ModelProbeInput,
    ModelProviderKeyInput, ModelProvidersPatch, ModelSettings, ParsingSettings, ParsingStatus,
    SearchItemsResult, StorageSettings,
};
use super::error::{CoreError, CoreResult};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

const DEFAULT_LIMIT: u32 = 50;
const DEFAULT_AGENT_SESSION_LIMIT: u32 = 30;
const AGENT_IO_TIMEOUT: Duration = Duration::from_secs(300);
const MODEL_LIST_IO_TIMEOUT: Duration = Duration::from_secs(60);
const MODEL_PROBE_IO_TIMEOUT: Duration = Duration::from_secs(90);
const MAX_AGENT_SESSION_LIMIT: u32 = 100;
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
    let (item_value, item_id) = capture_item(&response)?;

    // Prefer the core's full detail payload.  If only this follow-up read fails,
    // the capture itself already succeeded; map the returned item and the exact
    // submitted text instead of falsely reporting that nothing was saved.
    let item = match client::call(connection, "get", json!({ "item_id": item_id })) {
        Ok(detail) => dto::map_detail(&detail)?,
        Err(_) => dto::map_captured_text_item(item_value, text)?,
    };

    Ok(CaptureTextResult { item, job_id: None })
}

/// Capture one local file the user explicitly selected (for example by
/// dropping it on the window).  Only absolute paths to regular files are
/// accepted, and the core always copies managed bytes into its object store.
pub fn capture_file(connection: &CoreConnection, raw_path: &str) -> CoreResult<CaptureFileResult> {
    let path = validate_capture_path(raw_path)?;
    let response = client::call(
        connection,
        "capture_file",
        json!({
            "path": path.to_string_lossy(),
            "storage_mode": "managed",
        }),
    )?;
    let (item_value, item_id) = capture_item(&response)?;
    let job_id = response
        .get("job_id")
        .and_then(Value::as_str)
        .map(str::to_string);

    // The parser runs in the background, so the follow-up detail usually has
    // no document yet; it still supplies the real source and asset records.
    let item = match client::call(connection, "get", json!({ "item_id": item_id })) {
        Ok(detail) => dto::map_detail(&detail)?,
        Err(_) => dto::map_captured_file_item(item_value, raw_path.trim())?,
    };

    Ok(CaptureFileResult { item, job_id })
}

fn validate_capture_path(raw_path: &str) -> CoreResult<PathBuf> {
    let trimmed = raw_path.trim();
    if trimmed.is_empty() {
        return Err(CoreError::invalid_input("文件路径不能为空。"));
    }
    let path = PathBuf::from(trimmed);
    if !path.is_absolute() {
        return Err(CoreError::invalid_input("只能收入本机绝对路径的文件。"));
    }
    let metadata =
        std::fs::metadata(&path).map_err(|_| CoreError::invalid_input("文件不存在或无法读取。"))?;
    if !metadata.is_file() {
        return Err(CoreError::invalid_input("只能收入单个文件，不支持文件夹。"));
    }
    Ok(path)
}

fn capture_item(response: &Value) -> CoreResult<(&Value, &str)> {
    let item_value = response
        .get("item")
        .ok_or_else(|| CoreError::ipc("本地核心返回的收入结果缺少 item。"))?;
    let item_id = item_value
        .get("id")
        .and_then(Value::as_str)
        .or_else(|| response.get("item_id").and_then(Value::as_str))
        .ok_or_else(|| CoreError::ipc("本地核心返回的收入结果缺少条目 ID。"))?;
    Ok((item_value, item_id))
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

    let (response, normalized_query) = if query.is_empty() {
        let page_limit = requested_limit.clamp(1, MAX_LIST_LIMIT);
        (
            client::call(
                connection,
                "list_details",
                json!({ "limit": page_limit, "offset": 0 }),
            )?,
            String::new(),
        )
    } else {
        let page_limit = requested_limit.clamp(1, MAX_SEARCH_LIMIT);
        (
            client::call(
                connection,
                "search_details",
                json!({ "query": query, "limit": page_limit }),
            )?,
            query.to_string(),
        )
    };

    let items = items_from_details(&response)?;
    Ok(SearchItemsResult {
        total: items.len(),
        items,
        query: normalized_query,
    })
}

fn items_from_details(response: &Value) -> CoreResult<Vec<LibraryItem>> {
    let items = response
        .get("items")
        .and_then(Value::as_array)
        .ok_or_else(|| CoreError::ipc("本地核心聚合响应缺少 items。"))?;

    items
        .iter()
        .map(dto::map_detail)
        .collect::<CoreResult<Vec<LibraryItem>>>()
}

/// List durable background jobs for the task center.
pub fn list_jobs(
    connection: &CoreConnection,
    status: Option<&str>,
    limit: Option<u32>,
) -> CoreResult<Vec<BackgroundJob>> {
    let page_limit = limit.unwrap_or(50).clamp(1, 200);
    let mut params = json!({ "limit": page_limit, "offset": 0 });
    if let Some(status) = status.map(str::trim).filter(|value| !value.is_empty()) {
        params["status"] = json!(status);
    }
    let response = client::call(connection, "list_jobs", params)?;
    let jobs = response
        .get("jobs")
        .and_then(Value::as_array)
        .ok_or_else(|| CoreError::ipc("本地核心任务响应缺少 jobs。"))?;
    jobs.iter()
        .map(dto::map_job)
        .collect::<CoreResult<Vec<BackgroundJob>>>()
}

/// Exact per-status counts used for the header badge.
pub fn job_counts(connection: &CoreConnection) -> CoreResult<JobCounts> {
    let response = client::call(connection, "job_counts", json!({}))?;
    Ok(dto::map_job_counts(&response))
}

pub fn cancel_job(connection: &CoreConnection, job_id: &str) -> CoreResult<BackgroundJob> {
    let response = client::call(connection, "cancel_job", json!({ "job_id": job_id }))?;
    dto::map_job(&response)
}

pub fn retry_job(connection: &CoreConnection, job_id: &str) -> CoreResult<BackgroundJob> {
    let response = client::call(connection, "retry_job", json!({ "job_id": job_id }))?;
    dto::map_job(&response)
}

pub fn agent_ask(
    connection: &CoreConnection,
    question: &str,
    session_id: Option<&str>,
) -> CoreResult<AgentAskResult> {
    let params = agent_ask_params(question, session_id)?;
    let response = client::call_with_io_timeout(
        connection,
        "agent_ask",
        params,
        // Remote providers may take up to their own 60-second timeout per
        // turn; allow multiple bounded agent steps without changing other RPCs.
        AGENT_IO_TIMEOUT,
    )?;
    dto::map_agent_ask(&response)
}

fn agent_ask_params(question: &str, session_id: Option<&str>) -> CoreResult<Value> {
    if question.trim().is_empty() {
        return Err(CoreError::invalid_input("问题不能为空。"));
    }
    let mut params = json!({ "question": question });
    if let Some(session_id) = session_id {
        params["session_id"] = json!(session_id);
    }
    Ok(params)
}

/// Start one streaming Agent run.
///
/// The core registers the run and returns immediately, so the default IPC
/// deadline is used; the caller then polls `agent_events`.
pub fn agent_start(
    connection: &CoreConnection,
    input: &AgentStartInput,
) -> CoreResult<AgentRunStarted> {
    let response = client::call(connection, "agent_start", agent_start_params(input)?)?;
    dto::map_agent_run_started(&response)
}

fn agent_start_params(input: &AgentStartInput) -> CoreResult<Value> {
    if input.question.trim().is_empty() {
        return Err(CoreError::invalid_input("问题不能为空。"));
    }
    let mut params = json!({ "question": input.question });
    if let Some(session_id) = input.session_id.as_deref() {
        params["session_id"] = json!(session_id);
    }
    if let Some(mode) = input.mode.as_deref() {
        params["mode"] = json!(mode);
    }
    if let Some(limit) = input.limit {
        params["limit"] = json!(limit);
    }
    Ok(params)
}

/// Read streamed events after `cursor`.
///
/// This call only reads the in-memory run registry and never waits for the
/// model, so the default IPC deadline applies.
pub fn agent_events(
    connection: &CoreConnection,
    run_id: &str,
    cursor: u64,
) -> CoreResult<AgentRunPage> {
    let response = client::call(
        connection,
        "agent_events",
        agent_events_params(run_id, cursor)?,
    )?;
    dto::map_agent_run_page(&response)
}

fn agent_events_params(run_id: &str, cursor: u64) -> CoreResult<Value> {
    require_run_id(run_id)?;
    Ok(json!({ "run_id": run_id, "cursor": cursor }))
}

/// Ask the core to stop a streaming run.  Cancelling an already finished run is
/// a normal `cancelled: false` response, not an error.
pub fn agent_cancel(connection: &CoreConnection, run_id: &str) -> CoreResult<AgentCancelResult> {
    let response = client::call(connection, "agent_cancel", agent_cancel_params(run_id)?)?;
    dto::map_agent_cancel_result(&response)
}

fn agent_cancel_params(run_id: &str) -> CoreResult<Value> {
    require_run_id(run_id)?;
    Ok(json!({ "run_id": run_id }))
}

fn require_run_id(run_id: &str) -> CoreResult<()> {
    if run_id.trim().is_empty() {
        return Err(CoreError::invalid_input("运行 ID 不能为空。"));
    }
    Ok(())
}

/// List persisted Agent sessions, newest first, for the history dropdown.
///
/// `limit` defaults to 30 and is clamped to the documented 1–100 range;
/// `offset` defaults to 0.  Both are sent explicitly so desktop behavior does
/// not depend on core-side defaults.
pub fn list_agent_sessions(
    connection: &CoreConnection,
    limit: Option<u32>,
    offset: Option<u32>,
) -> CoreResult<AgentSessionList> {
    let response = client::call(
        connection,
        "list_agent_sessions",
        agent_sessions_params(limit, offset),
    )?;
    dto::map_agent_session_list(&response)
}

fn agent_sessions_params(limit: Option<u32>, offset: Option<u32>) -> Value {
    let page_limit = limit
        .unwrap_or(DEFAULT_AGENT_SESSION_LIMIT)
        .clamp(1, MAX_AGENT_SESSION_LIMIT);
    json!({ "limit": page_limit, "offset": offset.unwrap_or(0) })
}

/// Read one persisted Agent session with its messages in sequence order.
///
/// The call is read-only and uses the default IPC deadline.  A blank session id
/// is rejected locally instead of being forwarded to the core.
pub fn get_agent_session(
    connection: &CoreConnection,
    session_id: &str,
) -> CoreResult<AgentSessionDetail> {
    let response = client::call(
        connection,
        "get_agent_session",
        agent_session_params(session_id)?,
    )?;
    dto::map_agent_session_detail(&response)
}

fn agent_session_params(session_id: &str) -> CoreResult<Value> {
    let session_id = session_id.trim();
    if session_id.is_empty() {
        return Err(CoreError::invalid_input("会话 ID 不能为空。"));
    }
    Ok(json!({ "session_id": session_id }))
}

pub fn get_model_settings(connection: &CoreConnection) -> CoreResult<ModelSettings> {
    let response = client::call(connection, "get_model_settings", json!({}))?;
    dto::map_model_settings(&response)
}

/// Atomically replace the full provider list and the active provider.
///
/// The request carries only non-secret configuration; API keys are managed by
/// `update_model_provider_key`.  The response is the same safe multi-provider
/// settings DTO as `get_model_settings`.
pub fn save_model_providers(
    connection: &CoreConnection,
    patch: &ModelProvidersPatch,
) -> CoreResult<ModelSettings> {
    let response = client::call(
        connection,
        "save_model_providers",
        json!({ "settings": dto::model_providers_patch_to_core(patch) }),
    )?;
    dto::map_model_settings(&response)
}

/// Write or clear one provider's stored API key.
///
/// The key exists only in the private IPC params; neither the safe response DTO
/// nor any error message produced here can contain it.
pub fn update_model_provider_key(
    connection: &CoreConnection,
    input: &ModelProviderKeyInput,
) -> CoreResult<ModelSettings> {
    let response = client::call(
        connection,
        "update_model_provider_key",
        json!({ "settings": dto::model_provider_key_to_core(input) }),
    )?;
    dto::map_model_settings(&response)
}

/// Discover the models a provider serves using the settings draft.
///
/// The draft API key is written only into the private IPC params; the response
/// is the safe `ModelList` DTO and therefore cannot echo it.
pub fn list_models(connection: &CoreConnection, input: &ModelListInput) -> CoreResult<ModelList> {
    let response = client::call_with_io_timeout(
        connection,
        "list_models",
        dto::model_list_params(input),
        MODEL_LIST_IO_TIMEOUT,
    )?;
    dto::map_model_list(&response)
}

/// Send one tiny chat request through the core to validate the draft settings.
///
/// The core applies a 30-second provider timeout, so this call uses a longer
/// IPC deadline; the response DTO is safe and never contains the API key.
pub fn test_model(connection: &CoreConnection, input: &ModelProbeInput) -> CoreResult<ModelProbe> {
    let response = client::call_with_io_timeout(
        connection,
        "test_model",
        dto::model_probe_params(input),
        MODEL_PROBE_IO_TIMEOUT,
    )?;
    dto::map_model_probe(&response)
}

pub fn get_storage_settings(connection: &CoreConnection) -> CoreResult<StorageSettings> {
    let response = client::call(connection, "get_storage_settings", json!({}))?;
    dto::map_storage_settings(&response)
}

pub fn update_storage_settings(
    connection: &CoreConnection,
    data_dir: &str,
) -> CoreResult<StorageSettings> {
    let response = client::call(
        connection,
        "update_storage_settings",
        storage_update_params(data_dir),
    )?;
    // The core updates only bootstrap.json.  CoreManager retains its current
    // data_dir for this process; the new location is used after an app restart.
    dto::map_storage_settings(&response)
}

fn storage_update_params(data_dir: &str) -> Value {
    json!({ "settings": { "data_dir": data_dir } })
}

pub fn get_parsing_settings(connection: &CoreConnection) -> CoreResult<ParsingSettings> {
    let response = client::call(connection, "get_parsing_settings", json!({}))?;
    dto::map_parsing_settings(&response)
}

pub fn update_parsing_settings(
    connection: &CoreConnection,
    settings: &ParsingSettings,
) -> CoreResult<ParsingSettings> {
    let response = client::call(
        connection,
        "update_parsing_settings",
        json!({ "settings": dto::parsing_settings_to_core(settings) }),
    )?;
    dto::map_parsing_settings(&response)
}

pub fn parsing_status(connection: &CoreConnection) -> CoreResult<ParsingStatus> {
    let response = client::call(connection, "parsing_status", json!({}))?;
    dto::map_parsing_status(&response)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detail(id: &str, title: &str) -> Value {
        json!({
            "id": id,
            "title": title,
            "primary_type": "note",
            "security_level": "normal",
            "current_revision": 1,
            "created_at": "2026-11-26T12:00:00.000000+00:00",
            "updated_at": "2026-11-26T12:00:00.000000+00:00",
            "sources": [],
            "assets": [],
            "documents": [],
            "revisions": []
        })
    }

    #[test]
    fn aggregate_items_keep_core_order() {
        let response = json!({
            "items": [
                detail("11111111-1111-1111-1111-111111111111", "first"),
                detail("22222222-2222-2222-2222-222222222222", "second")
            ],
            "count": 2
        });

        let items = items_from_details(&response).expect("aggregate must map");
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "first");
        assert_eq!(items[1].title, "second");
    }

    #[test]
    fn aggregate_without_items_is_an_ipc_error() {
        let error = items_from_details(&json!({"result": "unexpected"}))
            .expect_err("missing items must fail");
        assert_eq!(error.code, "ipc_error");
    }

    #[test]
    fn capture_path_must_be_an_absolute_existing_file() {
        assert!(validate_capture_path("").is_err());
        assert!(validate_capture_path("relative.txt").is_err());

        let directory = std::env::temp_dir();
        let directory_text = directory.to_string_lossy().to_string();
        let error =
            validate_capture_path(&directory_text).expect_err("directories must be rejected");
        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn agent_request_uses_core_snake_case_session_id() {
        let params = agent_ask_params("  library question  ", Some("session-1"))
            .expect("valid agent request");
        assert_eq!(params["question"], "  library question  ");
        assert_eq!(params["session_id"], "session-1");
        assert!(params.get("sessionId").is_none());
        assert!(params.get("mode").is_none());

        let without_session = agent_ask_params("question", None).expect("valid agent request");
        assert!(without_session.get("session_id").is_none());
        let error = agent_ask_params("  ", None).expect_err("blank question must fail");
        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn storage_update_wraps_data_dir_in_settings() {
        let params = storage_update_params("D:\\InfoWorld-next");
        assert_eq!(params["settings"]["data_dir"], "D:\\InfoWorld-next");
        assert!(params.get("data_dir").is_none());
        assert!(params["settings"].get("dataDir").is_none());
    }

    #[test]
    fn agent_start_forwards_every_supplied_field_in_snake_case() {
        let input: AgentStartInput = serde_json::from_value(json!({
            "question": "  总结周报  ",
            "sessionId": "session-1",
            "mode": "auto",
            "limit": 4
        }))
        .expect("agent start input must deserialize");

        let params = agent_start_params(&input).expect("valid agent start request");
        assert_eq!(params["question"], "  总结周报  ");
        assert_eq!(params["session_id"], "session-1");
        assert_eq!(params["mode"], "auto");
        assert_eq!(params["limit"], json!(4));
        assert_eq!(params.as_object().expect("params is an object").len(), 4);
        assert!(params.get("sessionId").is_none());
        assert!(params.get("question").is_some());
    }

    #[test]
    fn agent_start_omits_unset_optionals_and_rejects_blank_question() {
        let minimal: AgentStartInput =
            serde_json::from_value(json!({"question": "question"})).expect("minimal input");
        assert_eq!(
            agent_start_params(&minimal).expect("valid request"),
            json!({"question": "question"})
        );

        let partial: AgentStartInput = serde_json::from_value(json!({
            "question": "question",
            "sessionId": "session-1",
            "limit": 8
        }))
        .expect("partial input");
        assert_eq!(
            agent_start_params(&partial).expect("valid request"),
            json!({"question": "question", "session_id": "session-1", "limit": 8})
        );

        // Explicit JSON nulls are the same as omitted fields.
        let nulls: AgentStartInput = serde_json::from_value(json!({
            "question": "question",
            "sessionId": null,
            "mode": null,
            "limit": null
        }))
        .expect("null optionals must deserialize");
        assert_eq!(
            agent_start_params(&nulls).expect("valid request"),
            json!({"question": "question"})
        );

        // A negative limit or missing question is a deserialization error at
        // the Tauri boundary, not a forwarded core request.
        assert!(serde_json::from_value::<AgentStartInput>(json!({})).is_err());
        assert!(serde_json::from_value::<AgentStartInput>(json!({
            "question": "q",
            "limit": -1
        }))
        .is_err());

        let blank: AgentStartInput =
            serde_json::from_value(json!({"question": "   "})).expect("blank input");
        let error = agent_start_params(&blank).expect_err("blank question must fail");
        assert_eq!(error.code, "invalid_input");
    }

    #[test]
    fn agent_events_and_cancel_forward_run_id_and_cursor() {
        assert_eq!(
            agent_events_params("run-1", 7).expect("valid events request"),
            json!({"run_id": "run-1", "cursor": 7})
        );
        assert_eq!(
            agent_cancel_params("run-1").expect("valid cancel request"),
            json!({"run_id": "run-1"})
        );

        for run_id in ["", "   "] {
            let events_error = agent_events_params(run_id, 0).expect_err("blank run id must fail");
            assert_eq!(events_error.code, "invalid_input");
            let cancel_error = agent_cancel_params(run_id).expect_err("blank run id must fail");
            assert_eq!(cancel_error.code, "invalid_input");
        }
    }

    #[test]
    fn agent_session_list_params_default_to_first_page() {
        assert_eq!(
            agent_sessions_params(None, None),
            json!({"limit": 30, "offset": 0})
        );
        // The documented page limit is 1-100; out-of-range values are clamped
        // locally so the core never receives an invalid window.
        assert_eq!(agent_sessions_params(Some(0), None)["limit"], 1);
        assert_eq!(agent_sessions_params(Some(1), None)["limit"], 1);
        assert_eq!(agent_sessions_params(Some(100), None)["limit"], 100);
        assert_eq!(agent_sessions_params(Some(101), None)["limit"], 100);
        assert_eq!(agent_sessions_params(Some(u32::MAX), None)["limit"], 100);
    }

    #[test]
    fn agent_session_list_params_forward_limit_and_offset_in_snake_case() {
        let params = agent_sessions_params(Some(7), Some(60));
        assert_eq!(params, json!({"limit": 7, "offset": 60}));
        assert!(params.get("pageSize").is_none());
        assert!(params.get("pageOffset").is_none());
        assert_eq!(
            params
                .as_object()
                .expect("params is an object")
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            vec!["limit", "offset"]
        );

        // A lone offset still sends the default limit.
        assert_eq!(
            agent_sessions_params(None, Some(30)),
            json!({"limit": 30, "offset": 30})
        );
    }

    #[test]
    fn agent_session_params_reject_blank_id_and_trim_valid_id() {
        assert_eq!(
            agent_session_params("agent-1").expect("valid session request"),
            json!({"session_id": "agent-1"})
        );
        assert_eq!(
            agent_session_params("  agent-1  ").expect("session id must be trimmed"),
            json!({"session_id": "agent-1"})
        );
        assert!(agent_session_params("agent-1")
            .expect("valid session request")
            .get("sessionId")
            .is_none());

        for blank in ["", "   ", "\t\n"] {
            let error = agent_session_params(blank).expect_err("blank session id must fail");
            assert_eq!(error.code, "invalid_input");
        }
    }
}
