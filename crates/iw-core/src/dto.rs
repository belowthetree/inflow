//! Wire-facing DTOs for the M1.5 embedded desktop vertical slice.
//!
//! These are the only Rust definitions of the corresponding generated
//! TypeScript types. Do not add a second hand-written mapping layer.

use chrono::{DateTime, Utc};
use iw_domain::enums::{ItemFormat, ItemType, SecurityLevel, SourceKind, StorageMode};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextInput {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemSource {
    pub kind: SourceKind,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub location: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub primary_type: ItemType,
    pub content: String,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<ItemFormat>,
    pub source: ItemSource,
    pub security_level: SecurityLevel,
    pub save_mode: StorageMode,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub revision: u32,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchItemsResult {
    pub items: Vec<LibraryItem>,
    pub total: u32,
    pub query: String,
}
