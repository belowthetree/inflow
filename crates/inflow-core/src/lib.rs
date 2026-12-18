//! inflow's use-case facade and wire-facing desktop contracts.
//!
//! The M1.5 walking skeleton exposed text capture, aggregate list/search and
//! item detail. M3 adds managed/reference file capture with a same-transaction
//! parse job and an explicit worker pass backed by `inflow-parsing`'s real
//! `ParseHandler`. M4 T7 adds the RAG use cases (hybrid retrieval, answers,
//! settings, vector-index administration) and the model-provider lifecycle
//! (independent credentials, draft discovery/probing) over `inflow-rag`, and runs
//! the parse and embedding handlers together. M5 adds the real agent
//! composition over `inflow-agent`: policy-gated info tools, the offline
//! deterministic plan/LLM loop, streaming runs and the persisted conversation
//! history. M7 adds the desktop command wire layer: camelCase ts-rs DTOs for the
//! task center, Agent streaming/history, model, storage and parsing settings,
//! plus the long-running desktop worker pool and the Python-shaped item-detail
//! and job facades. All persistence goes through `inflow-storage`; UI callers never
//! receive a repository or database connection.

mod admin;
mod agent;
pub mod asset_preview;
mod cloud_migration;
pub mod core;
mod desktop;
pub mod dto;
mod embedding_models;
pub mod export;
pub mod folder;
mod image_capture;
pub mod ingress;
mod locale;
mod memory;
pub mod models;
mod narrative_backfill;
mod pipeline;
mod pipeline_model;
pub mod presentation;
mod rag;
pub mod subscriptions;
pub mod text;
pub mod watch;
pub mod webpage;
mod wire;

pub use crate::asset_preview::VisionPreviewResult;
pub use crate::core::IwCore;
pub use crate::image_capture::transcode_tiff_to_png;
pub use crate::subscriptions::{SubscriptionSettings, SUBSCRIPTION_SETTINGS_KEY};
pub use crate::watch::{
    PowerEvent, PowerListenerHandle, PowerMonitor, PowerProfile, PowerState, WatchAutoPipelineMode,
    WatchPowerMode, WatchSettings,
};
pub use inflow_agent::AgentMode;
pub use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel, StorageMode};
pub use inflow_domain::limits::{MAX_IMAGE_INPUT_BYTES, MAX_TEXT_CHARS};
pub use inflow_domain::retrieval::SearchFilters;
pub use inflow_domain::{
    match_locale_tag, resolve_locale, AiOutputLanguage, ErrorCode, IwError, Locale,
    LocalePreference, Result,
};
pub use inflow_jobs::models::Job;
pub use inflow_pipeline::Narrative;
pub use inflow_rag::{AnswerMode, ChatProvider, ChatReply, SearchMode};
pub use inflow_storage::platform::preferred_ui_languages;

/// Returns `true` when `text` consists solely of a single HTTP(S) URL or
/// recognized bare domain, matching `IwCore::desktop_capture_text` routing.
#[must_use]
pub fn is_single_web_link(text: &str) -> bool {
    let extracted = inflow_parsing::webpage::extract_text_links(text);
    extracted.only_single_link && extracted.urls.len() == 1
}
