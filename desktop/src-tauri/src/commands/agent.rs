//! Agent commands: one-shot ask, durable run start/events/cancel and the run
//! history pages.

use std::sync::Arc;

use inflow_core::dto::{
    AgentAskInput, AgentAskResult, AgentCancelResult, AgentRunPage, AgentRunStarted,
    AgentSessionDetail, AgentSessionList, AgentStartInput,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::{run_core_blocking, DEFAULT_AGENT_SESSION_LIMIT, MAX_AGENT_SESSION_LIMIT};

#[tauri::command]
pub async fn agent_ask(
    input: AgentAskInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentAskResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_ask(&input)).await
}

#[tauri::command]
pub async fn agent_start(
    input: AgentStartInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentRunStarted, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_start(&input)).await
}

#[tauri::command]
pub async fn agent_events(
    run_id: String,
    cursor: u64,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentRunPage, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_events(&run_id, cursor)).await
}

#[tauri::command]
pub async fn agent_cancel(
    run_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentCancelResult, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_agent_cancel(&run_id)).await
}

#[tauri::command]
pub async fn list_agent_sessions(
    limit: Option<u32>,
    offset: Option<u32>,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentSessionList, IwError> {
    let core = Arc::clone(core.inner());
    let limit = limit
        .unwrap_or(DEFAULT_AGENT_SESSION_LIMIT)
        .clamp(1, MAX_AGENT_SESSION_LIMIT);
    let offset = offset.unwrap_or(0);
    run_core_blocking(move || core.desktop_list_agent_sessions(limit, offset)).await
}

#[tauri::command]
pub async fn get_agent_session(
    session_id: String,
    core: State<'_, Arc<IwCore>>,
) -> Result<AgentSessionDetail, IwError> {
    let core = Arc::clone(core.inner());
    let session_id = session_id.trim().to_owned();
    run_core_blocking(move || core.desktop_get_agent_session(&session_id)).await
}
