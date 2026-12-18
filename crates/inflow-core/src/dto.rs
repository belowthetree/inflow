//! Wire-facing DTOs for the embedded desktop surface.
//!
//! These are the only Rust definitions of the corresponding generated
//! TypeScript types. Do not add a second hand-written mapping layer: the Tauri
//! commands return these types directly and `export.rs` writes the checked-in
//! bindings under `desktop/src/bridge/generated/`.
//!
//! Inputs are camelCase on the wire too (`rename_all = "camelCase"`), matching
//! the pre-M7 command argument shapes. Secret-bearing inputs deliberately
//! derive neither `Debug` nor `Serialize`, so a key cannot be logged or echoed
//! through a response type; the one response that does carry a plaintext
//! (`RevealSecretResult`) is serialize-only and redacts it in `Debug`.

use chrono::{DateTime, Utc};
use inflow_domain::enums::{
    CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::models::JsonMap;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use crate::watch::{PowerProfile, WatchAutoPipelineMode, WatchPowerMode, WatchSettings};
pub use inflow_domain::locale::{AiOutputLanguage, Locale, LocalePreference};

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextInput {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// Semantic type; defaults to `note` (the legacy `capture_text` default).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub item_type: Option<ItemType>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    /// Whether the captured text may be sent to a remote model. Defaults to
    /// `cloud_allowed` for `normal` text and `local_only` for `private` text;
    /// `cloud_allowed` is refused for `private` text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    /// Which application produced the text, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_app: Option<String>,
    /// Free-form JSON object stored on the source row; must be an object.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata: Option<JsonMap>,
}

/// Everything the caller may say about a file capture.
///
/// The field set is frozen by the M3 contract: `path`, `storage_mode`,
/// `title`, `mime_type`, `item_type`, `security_level`, `cloud_policy`,
/// `source_app`, `metadata` and `enqueue_parse`. Defaults are `managed`,
/// `normal`, `cloud_allowed` (or `local_only` for `private`) and
/// `enqueue_parse = false`; the core resolves them,
/// so `None` always means "use the default". The desktop command keeps its
/// pre-M7 `capture_file(path)` shape: it builds this DTO with
/// `enqueue_parse = true` so the default worker parses the file.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFileInput {
    /// Local path to capture. Relative paths are resolved against the current
    /// directory and `~` expands to the home directory.
    pub path: String,
    /// `managed` (default) copies bytes into the object store; `reference`
    /// records the live path without copying. `inline` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub storage_mode: Option<StorageMode>,
    /// Display title; defaults to the file name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// Normalised MIME type; defaults to a local extension guess.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mime_type: Option<String>,
    /// Semantic type; defaults to a deterministic MIME-based inference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub item_type: Option<ItemType>,
    /// Data classification; `secret` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    /// Whether content may leave the machine; defaults to `cloud_allowed` for
    /// `normal` files and `local_only` for `private` files, and `cloud_allowed`
    /// is refused for a `private` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    /// Which application produced the file, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_app: Option<String>,
    /// Free-form JSON metadata stored on the source row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata: Option<JsonMap>,
    /// Queue a `parse_document` job in the capture transaction.
    #[serde(default)]
    pub enqueue_parse: bool,
}

impl CaptureFileInput {
    /// A managed capture of `path` with every other field at its default.
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            ..Self::default()
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemSource {
    pub kind: SourceKind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub label_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AssetPreviewMeta {
    pub asset_id: String,
    pub mime_type: String,
    pub original_name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    /// `image` | `audio` | `video` | `pdf` | `model3d` | `file`
    pub preview_kind: String,
}

/// Visual snapshot descriptor produced by a parser (e.g. 3D model offscreen render).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotPreviewMeta {
    pub snapshot_id: String,
    /// `primary` | `contact_sheet`
    pub role: String,
    /// `model_3d`
    pub kind: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    #[ts(type = "number")]
    pub size_bytes: u64,
}

/// Compact structured 3D model metadata hydrated for cards and the detail viewer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct Model3dSummary {
    pub model_format: String,
    pub mesh_count: u32,
    #[ts(type = "number")]
    pub vertex_count: u64,
    #[ts(type = "number")]
    pub triangle_count: u64,
    pub material_count: u32,
    pub texture_count: u32,
    pub embedded_texture_count: u32,
    pub bone_count: u32,
    pub animation_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dimensions: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub generator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub renderer: Option<String>,
}

/// Compact child webpage summary attached to parent notes containing HTTP(S) links.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LinkedWebpageSummary {
    pub item_id: String,
    pub url: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub fetched: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_preview: Option<AssetPreviewMeta>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LibraryItem {
    pub id: String,
    pub title: String,
    pub primary_type: ItemType,
    pub content: String,
    /// Optional concise summary (populated by folder synthesis, webpage meta/LLM, or semantic classification).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub tags: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<ItemFormat>,
    pub source: ItemSource,
    pub security_level: SecurityLevel,
    /// Whether the item may be sent to a remote model.
    pub cloud_policy: CloudPolicy,
    /// Whether a sealed secret is stored for this item. The secret itself is
    /// only ever returned by the local-only `reveal_secret` use case.
    pub has_secret: bool,
    pub save_mode: StorageMode,
    /// Controlled preview descriptor for the item's primary local asset, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_preview: Option<AssetPreviewMeta>,
    /// All previewable image assets attached to the item (used e.g. for webpage image galleries).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub media_assets: Option<Vec<AssetPreviewMeta>>,
    /// Primary visual snapshot generated during parsing (e.g. rendered 3D model preview).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_preview: Option<SnapshotPreviewMeta>,
    /// All visual snapshots attached to the item's latest parsed revision (e.g. primary + contact sheet).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshots: Option<Vec<SnapshotPreviewMeta>>,
    /// Compact 3D scene topology & material summary for 3D model items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_summary: Option<Model3dSummary>,
    /// Compact folder metrics and overview attached to folder items for card rendering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder_summary: Option<FolderCardSummary>,
    /// External file/folder watch status attached to watched or watchable items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub watch_status: Option<ItemWatchStatus>,
    /// Deduplicated child webpages extracted from inline prose or Markdown links.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub linked_webpages: Option<Vec<LinkedWebpageSummary>>,
    /// Structured email envelope and attachment manifest for `primary_type = "email"` items.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email_meta: Option<EmailItemMetaDto>,
    /// Periodic subscription digest provenance and clickable citations (`source_app = "subscription_digest"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest_meta: Option<SubscriptionDigestMetaDto>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub revision: u32,
    /// Soft-deletion timestamp; only populated by `include_deleted` reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deleted_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureTextResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

/// One password capture: a searchable description plus a sealed secret.
///
/// `description` is ordinary item text and follows the exact `capture_text`
/// path (documents, chunks, FTS, vectors, pipeline), while `secret` is sealed by
/// the vault and never enters an item, index, event or DTO.
///
/// Like the other secret-bearing inputs this type is deserialize-only, and its
/// `Debug` implementation redacts the secret so a log line cannot echo it. A
/// missing `securityLevel` defaults to `normal` and a missing `cloudPolicy` to
/// `cloud_allowed` (or `local_only` when `securityLevel` is `private`, affecting
/// only the description; the sealed secret itself never leaves the machine).
#[derive(Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSecretInput {
    /// The user-written description; it is the item's canonical text.
    pub description: String,
    /// The password itself; stored verbatim (no trimming) and sealed.
    pub secret: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
}

impl std::fmt::Debug for CaptureSecretInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CaptureSecretInput")
            .field("description", &self.description)
            .field("secret", &"[redacted]")
            .field("title", &self.title)
            .field("security_level", &self.security_level)
            .field("cloud_policy", &self.cloud_policy)
            .finish()
    }
}

/// Result shape of a password capture: the description item plus its embed job.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSecretResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

/// One change to an existing password item: a new description and/or secret.
///
/// A supplied `description` is validated exactly like a text capture and written
/// as a new document revision (the item revision moves); a supplied `secret` is
/// re-sealed in place and does not change the revision. A request with neither
/// field is a `validation_error(field=patch)`; `expected_revision` must be the
/// revision the caller read, and a stale value is rejected before the first
/// write.
///
/// The type is deserialize-only and its `Debug` implementation redacts the
/// secret, so a log line can never echo the plaintext.
#[derive(Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSecretInput {
    pub item_id: String,
    pub expected_revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub secret: Option<String>,
}

impl std::fmt::Debug for UpdateSecretInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UpdateSecretInput")
            .field("item_id", &self.item_id)
            .field("expected_revision", &self.expected_revision)
            .field("description", &self.description)
            .field("secret", &self.secret.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// The decrypted secret of one item, returned only by the local reveal command.
///
/// This is the single wire type that carries plaintext and it is produced only by
/// `IwCore::reveal_secret`; it is serialize-only and its `Debug` implementation
/// redacts the value so no log or panic message can print it.
#[derive(Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RevealSecretResult {
    pub secret: String,
}

impl std::fmt::Debug for RevealSecretResult {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("RevealSecretResult")
            .field("secret", &"[redacted]")
            .finish()
    }
}

/// Result shape of a file capture: the same `{ item, job_id }` as a text
/// capture, with `job_id = null` unless `enqueue_parse` was requested.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFileResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

/// Metadata attached to an in-memory image byte capture (browser extension / OS service).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureImageMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_level: Option<SecurityLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<JsonMap>,
    #[serde(default)]
    pub enqueue_parse: bool,
}

/// In-memory raster image capture input (never stored under `watch_targets`).
#[derive(Clone, Default)]
pub struct CaptureImageInput {
    pub bytes: Vec<u8>,
    pub meta: CaptureImageMeta,
}

impl std::fmt::Debug for CaptureImageInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("CaptureImageInput")
            .field("bytes_len", &self.bytes.len())
            .field("meta", &self.meta)
            .finish()
    }
}

/// URL-based image fallback capture input when browser pixel fetch is blocked.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureImageUrlInput {
    pub image_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security_level: Option<SecurityLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<JsonMap>,
    #[serde(default)]
    pub enqueue_parse: bool,
}

/// Result shape of an image byte/URL capture with logical deduplication status.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureImageResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
    pub deduplicated: bool,
}

/// Everything the caller may say about a URL capture.
///
/// By default (`enqueue_fetch = false`, matching legacy CLI/MCP behavior),
/// URL capture performs no network access and enqueues `process_pipeline`.
/// When `enqueue_fetch = true` (desktop capture), it enqueues `fetch_webpage`
/// to fetch HTML text and images safely in the background.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureUrlInput {
    /// HTTP(S) URL to persist. Validated and lightly normalised by the domain.
    pub url: String,
    /// Display title; defaults to `host/path` derived from the URL (and is
    /// upgraded to `<title>` after a background fetch when unchanged).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    /// Data classification; `secret` is refused.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    /// Whether the URL may leave the machine; defaults to `cloud_allowed` for
    /// `normal` URLs and `local_only` for `private` URLs, and `cloud_allowed` is
    /// refused for a `private` URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    /// Which application produced the URL, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_app: Option<String>,
    /// Free-form JSON metadata stored on the source row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata: Option<JsonMap>,
    /// Queue a background `fetch_webpage` job in the capture transaction.
    #[serde(default)]
    pub enqueue_fetch: bool,
}

/// Result shape of a URL capture: `{ item, jobId }`.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureUrlResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
}

/// Request to open an item's source URL in the OS default browser.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OpenItemUrlInput {
    pub item_id: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchItemsResult {
    pub items: Vec<LibraryItem>,
    pub total: u32,
    pub query: String,
}

/// One entry of the desktop category list.
///
/// `name` is the stored category verbatim; `count` is the number of visible
/// (not soft-deleted) items that carry it. The count stays a JSON number on the
/// wire, like the other counters.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CategorySummary {
    pub name: String,
    #[ts(type = "number")]
    pub count: u64,
}

/// Result of soft-deleting one item.
///
/// The deletion is soft: the item row keeps its documents, chunks and object
/// bytes, and the returned id is the canonical id the caller passed in.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteItemResult {
    pub item_id: String,
}

/// Result of triggering manual re-analysis for one existing item.
///
/// The core chooses the appropriate entry job for the item's kind:
/// `analyze_folder` for folders (with forced derived pipeline even when
/// unchanged on disk), `parse_document` for file assets (re-parsing and
/// advancing the revision atomically on commit), or `process_pipeline`
/// (paired with `embed_document` when a document exists) for inline text,
/// URLs and password descriptions.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ReanalyzeItemResult {
    pub item: LibraryItem,
    pub job_id: String,
    pub job_type: String,
    pub already_active: bool,
}

// ---------------------------------------------------------------------------
// Hybrid retrieval, entity search and item metadata correction
// ---------------------------------------------------------------------------

/// One hybrid retrieval request (`hybrid`, `fts` or `vector`).
///
/// `limit` defaults to 20 and must be 1–100; `mode` defaults to `hybrid` and is
/// parsed by `inflow-rag` (an unknown value is a `validation_error(field=mode)`).
/// `updated_after`/`updated_before` are RFC 3339 instants: a malformed stamp is
/// a `validation_error` whose `field` is the offending key, and an inverted
/// window is rejected by the domain filter builder. `tags` are an AND filter.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HybridSearchInput {
    pub query: String,
    /// Page size; the core resolves the `20` default and the 1–100 range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// Retrieval mode: `hybrid` (default), `fts` or `vector`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mode: Option<String>,
    /// Exact category filter; blank means no category filter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    /// Tags the item must all carry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tags: Option<Vec<String>>,
    /// Inclusive lower bound on `updated_at` (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_after: Option<String>,
    /// Inclusive upper bound on `updated_at` (RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_before: Option<String>,
}

/// One fused hybrid-retrieval hit projected from the core payload.
///
/// The hit is chunk-level: `item_id`/`document_id`/`chunk_id` identify it, and
/// `snippet` is the highlighted excerpt. Timestamps are RFC 3339 UTC strings.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HybridSearchHit {
    pub item_id: String,
    pub document_id: String,
    pub chunk_id: String,
    pub title: String,
    pub primary_type: String,
    pub category: Option<String>,
    pub tags: Vec<String>,
    pub snippet: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    pub score: f64,
    pub updated_at: String,
    pub source_locator: Option<String>,
    pub cloud_policy: String,
    pub security_level: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<ItemFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_kind: Option<SourceKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub has_secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fts_rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub vector_rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub vector_similarity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub asset_preview: Option<AssetPreviewMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_preview: Option<SnapshotPreviewMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_summary: Option<Model3dSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder_summary: Option<FolderCardSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_location: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub linked_webpages: Option<Vec<LinkedWebpageSummary>>,
}

/// One hybrid retrieval page plus the explicit degradation report.
///
/// `count` is the number of hits on this page and `degraded` mirrors the core:
/// a degraded page is still a real answer, never a silent empty result.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct HybridSearchResult {
    pub query: String,
    pub mode: String,
    pub count: u32,
    pub degraded: bool,
    pub degraded_reason: Option<String>,
    pub hits: Vec<HybridSearchHit>,
}

/// One semantic entity-search request over categories, tags or narratives.
///
/// `limit` defaults to 10 and must be 1–100; `kind` is `category`, `tag` or
/// `narrative` and is validated by the core.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EntitySearchInput {
    pub query: String,
    /// Entity kind: `category`, `tag` or `narrative`.
    pub kind: String,
    /// Page size; the core resolves the `10` default and the 1–100 range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
}

/// One entity near-neighbour hit.
///
/// `key` is the stored label (category/tag) or the narrative id; `title` and
/// `summary` are the readable projection, and `item_count` counts the visible
/// items that still use the entity.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EntitySearchHit {
    pub kind: String,
    pub key: String,
    pub score: f64,
    pub title: Option<String>,
    pub summary: Option<String>,
    #[ts(type = "number")]
    pub item_count: u64,
}

/// One entity search page plus the embedding identity it ran under.
///
/// `total` counts every entity of that kind still in use under the current
/// embedding identity (not only this page), and the provider fields make the
/// numeric scores interpretable.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EntitySearchResult {
    pub query: String,
    pub kind: String,
    pub provider_id: String,
    pub model: String,
    pub dimensions: u32,
    #[ts(type = "number")]
    pub total: u64,
    pub hits: Vec<EntitySearchHit>,
}

/// One item metadata correction with optimistic concurrency.
///
/// Only the fields that are present (`Some`) are written; an absent field is
/// left untouched, and a request with no field at all is a
/// `validation_error`. `expected_revision` must be the revision the caller read;
/// a stale value is `revision_conflict` before the first write.
#[derive(Debug, Clone, PartialEq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdateItemInput {
    pub item_id: String,
    pub expected_revision: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub tags: Option<Vec<String>>,
    /// `local_only` or `cloud_allowed`; `secret` is not a policy value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<String>,
}

// ---------------------------------------------------------------------------
// Durable job task center
// ---------------------------------------------------------------------------

pub use inflow_domain::enums::JobStatus;

/// One durable job in the desktop task center.
///
/// The observable fields are frozen by the pre-M7 desktop DTO: `item_id` is the
/// job's library item and is an empty string for jobs that are not bound to one
/// (the four `memory_*` maintenance types). `item_title` is enriched from the
/// same batched lookup as `list_jobs` and absent for those maintenance jobs.
/// Timestamps are RFC 3339 UTC strings.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundJob {
    pub id: String,
    pub item_id: String,
    pub item_title: Option<String>,
    #[serde(rename = "type")]
    pub job_type: String,
    pub status: JobStatus,
    pub progress: u8,
    pub attempts: u32,
    pub max_attempts: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub next_attempt_at: Option<String>,
}

/// Exact per-status counts for the task-center badge.
///
/// The `retry_wait` key deliberately keeps its snake_case wire name (the
/// pre-M7 desktop DTO used it); all other fields are single words.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct JobCounts {
    #[ts(type = "number")]
    pub queued: u64,
    #[ts(type = "number")]
    pub running: u64,
    #[serde(rename = "retry_wait")]
    #[ts(type = "number")]
    pub retry_wait: u64,
    #[ts(type = "number")]
    pub succeeded: u64,
    #[ts(type = "number")]
    pub failed: u64,
    #[ts(type = "number")]
    pub cancelled: u64,
}

/// Result of deleting a single background job from the task center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteJobResult {
    pub job_id: String,
}

/// Result of clearing all background jobs from the task center.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ClearJobsResult {
    #[ts(type = "number")]
    pub cleared_count: u64,
}

// ---------------------------------------------------------------------------
// Extensible item pipeline, stage results and durable logs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum PipelineOptionKind {
    Boolean,
    Integer,
    Number,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(untagged)]
pub enum PipelineSettingValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl<'de> Deserialize<'de> for PipelineSettingValue {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        // Buffering through `Value` keeps this working when another dependency
        // enables `serde_json/arbitrary_precision`: an untagged derive would
        // see the private number representation instead of a plain number.
        let value = serde_json::Value::deserialize(deserializer)?;
        match value {
            serde_json::Value::Bool(value) => Ok(Self::Bool(value)),
            serde_json::Value::Number(value) => value
                .as_f64()
                .filter(|number| number.is_finite())
                .map(Self::Number)
                .ok_or_else(|| serde::de::Error::custom("pipeline option number is not finite")),
            serde_json::Value::String(value) => Ok(Self::Text(value)),
            _ => Err(serde::de::Error::custom(
                "pipeline option must be a boolean, number or string",
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineOptionDefinition {
    pub key: String,
    pub label: String,
    pub description: String,
    pub kind: PipelineOptionKind,
    pub default: PipelineSettingValue,
    pub min: Option<f64>,
    pub max: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStageDefinition {
    pub id: String,
    pub name: String,
    pub description: String,
    pub ordinal: u32,
    pub options: Vec<PipelineOptionDefinition>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PipelineStageSetting {
    pub id: String,
    pub enabled: bool,
    pub options: std::collections::BTreeMap<String, PipelineSettingValue>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PipelineSettings {
    pub version: u32,
    pub enabled: bool,
    pub stages: Vec<PipelineStageSetting>,
}

#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineSettingsView {
    pub settings: PipelineSettings,
    pub definitions: Vec<PipelineStageDefinition>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStageRunDetails {
    pub id: String,
    pub stage_id: String,
    /// Formal Simplified-Chinese display name projected from the built-in
    /// `StageDefinition.name`; an unknown historical id is `未命名工序`.
    pub stage_name: String,
    pub attempt: u32,
    pub ordinal: u32,
    pub status: String,
    pub decision: Option<String>,
    pub result: JsonMap,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    #[ts(type = "number | null")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineLogEntryDetails {
    #[ts(type = "number")]
    pub id: u64,
    pub stage_run_id: Option<String>,
    pub stage_id: Option<String>,
    pub attempt: u32,
    pub level: String,
    pub event: String,
    pub message: String,
    pub data: JsonMap,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineRunDetails {
    pub job_id: String,
    pub item_id: String,
    pub input_revision: u32,
    pub status: String,
    pub current_stage: Option<String>,
    pub outcome: Option<String>,
    pub settings: PipelineSettings,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub stages: Vec<PipelineStageRunDetails>,
    pub logs: Vec<PipelineLogEntryDetails>,
}

/// Task-card detail works for every job; only process_pipeline jobs have a
/// non-null pipeline projection. Reading it never restarts or executes work.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct JobDetails {
    pub job: BackgroundJob,
    pub pipeline: Option<PipelineRunDetails>,
}

// ---------------------------------------------------------------------------
// Narratives of one item
// ---------------------------------------------------------------------------

/// One narrative that contains an item, as read by the desktop detail page.
///
/// This is a flat projection of the `inflow-pipeline` `Narrative` contract; the
/// item bodies stay behind the normal item facade and `item_ids` is the full
/// membership, so the detail page can navigate to the related items without a
/// second aggregate read. Timestamps are RFC 3339 UTC strings (microseconds).
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct NarrativeSummary {
    pub id: String,
    pub title: String,
    pub purpose_key: String,
    pub purpose: String,
    pub summary: String,
    pub status: String,
    pub origin: String,
    pub algorithm_version: u32,
    pub revision: u32,
    pub item_ids: Vec<String>,
    pub created_at: String,
    pub updated_at: String,
}

// ---------------------------------------------------------------------------
// Item relations of one item
// ---------------------------------------------------------------------------

/// One relation that has the requested item on either end.
///
/// `other_item_id` is the opposite endpoint and `other_title` is that item's
/// current title (`null` when the counterpart is missing or soft-deleted).
/// `shared_category`/`shared_tags`/`semantic_similarity` are copied out of the
/// stored `evidence` object and are `null`/empty when the relation was built
/// without that channel. `score` is the stored normalised `[0, 1]` value.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemRelationSummary {
    pub relation_id: String,
    pub other_item_id: String,
    pub other_title: Option<String>,
    pub kind: String,
    pub score: f64,
    pub shared_category: Option<String>,
    pub shared_tags: Vec<String>,
    pub semantic_similarity: Option<f64>,
}

// ---------------------------------------------------------------------------
// Pipeline-only model selection
// ---------------------------------------------------------------------------

/// One model that the pipeline stages can be pinned to.
///
/// The pair `(provider_id, model)` is the stable identity; `provider_label` is
/// display text only. Every provider/model pair comes from the saved provider
/// settings, so an option can never name a model the pipeline could not build.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineModelOption {
    pub provider_id: String,
    pub provider_label: String,
    pub model: String,
}

/// The pipeline model choices plus the persisted selection.
///
/// `selected` is `null` when nothing was saved or when the saved pair no longer
/// matches a configured provider/model; the worker then uses the active Agent
/// model. Saving is validated against the same `options` list this view returns.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PipelineModelSettings {
    pub options: Vec<PipelineModelOption>,
    pub selected: Option<PipelineModelOption>,
}

/// A pipeline model selection request.
///
/// Both fields absent (or empty) clears the pipeline-only choice; both present
/// must name one of the current options. Exactly one field is rejected, so an
/// accidental partial save can never change the pipeline model.
#[derive(Debug, Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PipelineModelInput {
    #[serde(default)]
    pub provider_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

// ---------------------------------------------------------------------------
// Agent question, streaming and history
// ---------------------------------------------------------------------------

/// One non-streaming Agent question. `sessionId` is optional just like the
/// pre-M7 command; the core generates an id when it is absent.
///
/// `confirmedTools` is the per-call write grant: only the four write tools
/// (`info_capture`, `info_update`, `memory_upsert`, `memory_feedback`) are
/// accepted, and an absent or empty list keeps the run read-only.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentAskInput {
    pub question: String,
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confirmed_tools: Option<Vec<String>>,
}

/// Input for starting one streaming Agent run.
///
/// `mode` and `limit` stay absent unless the caller supplies them, so the core
/// keeps its documented defaults (`auto`, 8 steps). `confirmedTools` is the
/// per-run write grant, validated with the same whitelist as `AgentAskInput`:
/// confirming one of the four write tools switches this run to the write-capable
/// service, an absent or empty list keeps it read-only.
/// Optional live-search context forwarded when the user presses Enter from the
/// Search-First homepage so the Agent can deduplicate and expand beyond the
/// items already visible on screen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentSearchContext {
    /// Item ids currently shown in the live hybrid-search list (verified by core; max 20).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub live_hit_item_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<String>,
}

#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentStartInput {
    pub question: String,
    #[serde(default)]
    #[ts(optional)]
    pub session_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub mode: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    /// Explicitly confirmed write tools; validated, and a confirmed write tool
    /// grants write mode to this run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub confirmed_tools: Option<Vec<String>>,
    /// Optional Search-First live context for deduplicated recommendations.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_context: Option<AgentSearchContext>,
}

/// One citation shared by live answers and persisted history.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentCitation {
    #[ts(type = "number")]
    pub index: u64,
    #[serde(alias = "item_id")]
    pub item_id: String,
    #[serde(alias = "document_id")]
    pub document_id: String,
    #[serde(alias = "chunk_id")]
    pub chunk_id: String,
    pub title: String,
    #[serde(alias = "source_locator")]
    pub source_locator: Option<String>,
    pub snippet: String,
}

/// Result of one non-streaming Agent question.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentAskResult {
    #[serde(alias = "session_id")]
    pub session_id: String,
    pub mode: String,
    pub status: String,
    pub answer: Option<String>,
    #[ts(type = "number")]
    pub steps: u64,
    pub citations: Vec<AgentCitation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub presentation: Option<serde_json::Value>,
}

/// Receipt returned immediately when a streaming run was registered.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunStarted {
    #[serde(alias = "run_id")]
    pub run_id: String,
    #[serde(alias = "session_id")]
    pub session_id: String,
}

/// One increment of a streaming Agent run.
///
/// Only `type` is always meaningful. A `text` event carries `text`; a `tool`
/// event carries `phase`, `name` and (for the matching end event) `ok`.
/// Unknown `type` values are forwarded verbatim; the frontend ignores events it
/// does not understand yet.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentStreamEvent {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub phase: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub presentation: Option<serde_json::Value>,
}

/// Events after a caller-supplied cursor plus the final result once finished.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentRunPage {
    #[serde(alias = "run_id")]
    pub run_id: String,
    #[ts(type = "number")]
    pub cursor: u64,
    pub events: Vec<AgentStreamEvent>,
    pub done: bool,
    pub result: Option<AgentAskResult>,
}

/// Result of asking the core to stop a streaming run.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentCancelResult {
    pub cancelled: bool,
}

/// One persisted Agent session in the history list.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionSummary {
    #[serde(alias = "session_id")]
    pub session_id: String,
    pub title: String,
    #[serde(alias = "created_at")]
    pub created_at: String,
    #[serde(alias = "updated_at")]
    pub updated_at: String,
    #[serde(alias = "message_count")]
    #[ts(type = "number")]
    pub message_count: u64,
}

/// One page of persisted Agent sessions plus the exact total count.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionList {
    pub sessions: Vec<AgentSessionSummary>,
    #[ts(type = "number")]
    pub total: u64,
}

/// One persisted message of a historical Agent session.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub status: Option<String>,
    pub mode: Option<String>,
    #[ts(type = "number")]
    pub steps: Option<u64>,
    pub citations: Vec<AgentCitation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "Record<string, unknown>")]
    pub presentation: Option<serde_json::Value>,
    #[serde(alias = "created_at")]
    pub created_at: String,
}

/// A persisted Agent session with all of its messages in sequence order.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentSessionDetail {
    #[serde(alias = "session_id")]
    pub session_id: String,
    pub title: String,
    #[serde(alias = "created_at")]
    pub created_at: String,
    #[serde(alias = "updated_at")]
    pub updated_at: String,
    pub messages: Vec<AgentSessionMessage>,
}

// ---------------------------------------------------------------------------
// Persistent memory: settings, confirmations, entries and feedback
// ---------------------------------------------------------------------------

/// The non-sensitive memory settings the desktop settings page edits.
///
/// This is a projection of `MemoryService::settings()`: retention, half-life,
/// snapshot and hashing fields stay in the core, and `settings_hash` /
/// `permission_epoch` are never part of the DTO. `defaults` is `true` while no
/// settings row has ever been saved, so the page can label the values as
/// defaults instead of user choices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemorySettingsView {
    /// Whether explicit behaviour events are collected (default `true`).
    pub demand_collection_enabled: bool,
    /// Whether the literal query text is retained (default `false`; only the
    /// normalised hash is stored otherwise).
    pub store_query_text: bool,
    /// Whether session-end candidate preferences are proposed (default `false`).
    pub session_preference_candidates: bool,
    /// Monotonic settings revision; every accepted write bumps it.
    pub settings_revision: u32,
    /// `true` while no settings row was ever saved.
    pub defaults: bool,
}

/// A partial memory settings update; every absent field keeps its stored value.
///
/// A request with no field at all is a `validation_error(field=settings)`
/// rather than a silent no-op, exactly like the other settings patches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemorySettingsInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub demand_collection_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub store_query_text: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub session_preference_candidates: Option<bool>,
}

/// A request for one target-bound one-time confirmation token.
///
/// `operation` must be one of the memory layer's existing confirmation
/// operations (`memory_clear_behavior_history`, `memory_forget`, ...); the token
/// is bound to `targetId` / `expectedRevision` when supplied.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryConfirmationInput {
    pub operation: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub expected_revision: Option<u32>,
}

/// One issued one-time confirmation token; it is returned to the caller once.
///
/// This is the only memory DTO that carries an unhashed token and it is
/// produced only by `desktop_memory_request_confirmation`; its `Debug`
/// implementation redacts the value so no log line or panic message can print
/// it.
#[derive(Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryConfirmationResult {
    pub token: String,
    pub operation: String,
}

impl std::fmt::Debug for MemoryConfirmationResult {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MemoryConfirmationResult")
            .field("token", &"[redacted]")
            .field("operation", &self.operation)
            .finish()
    }
}

/// The one-time token that authorises a behaviour-history clear.
///
/// Deserialize-only; its `Debug` implementation redacts the token.
#[derive(Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryClearBehaviorHistoryInput {
    pub confirmation_token: String,
}

impl std::fmt::Debug for MemoryClearBehaviorHistoryInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("MemoryClearBehaviorHistoryInput")
            .field("confirmation_token", &"[redacted]")
            .finish()
    }
}

/// Counts of one completed behaviour-history clear.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryClearBehaviorHistoryResult {
    /// Deleted `memory_events` rows.
    pub cleared_events: u32,
    /// Deleted derived demand entries.
    pub cleared_derived_demands: u32,
    /// User-authored entries that survived the clear.
    pub kept_entries: u32,
    /// Instant the clear committed (RFC 3339, UTC).
    pub occurred_at: String,
}

/// One memory entry as the entry list shows it.
///
/// Only display fields are projected: the body (`content`), the subject filter,
/// the content/algorithm hashes and every path or key material stay in the
/// core. `ref` is the revision-bound `iwmem1.` reference `memoryRead` consumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntrySummary {
    pub entry_id: String,
    pub kind: String,
    pub status: String,
    pub origin: String,
    pub is_derived: bool,
    pub pinned: bool,
    /// Whether a user confirmation still binds the current revision and
    /// evidence epoch (a stale confirmation reports `false`).
    pub user_confirmed: bool,
    /// Explicit intent of a demand/preference entry; `null` otherwise.
    pub intent: Option<String>,
    pub evidence_state: String,
    pub revision: u32,
    pub updated_at: String,
    /// Revision-bound `iwmem1.` reference; the only key accepted by
    /// `memory_read`.
    #[serde(rename = "ref")]
    pub entry_ref: String,
}

/// One keyset-paged memory entry list; `cursor` is opaque and server-side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryPage {
    pub entries: Vec<MemoryEntrySummary>,
    /// Entries on this page (`entries.len()`).
    pub count: u32,
    /// Page size the core applied (1–100, default 20).
    pub limit: u32,
    /// Opaque cursor for the next page; `null` on the last page.
    pub cursor: Option<String>,
}

/// One entry plus the bounded text page of the requested revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryEntryDetail {
    pub entry: MemoryEntrySummary,
    /// Content page starting at the requested offset (at most the read page
    /// size).
    pub content: String,
    /// `false` when the reference points at a retained older revision.
    pub current: bool,
    /// Offset of the next content page, or `null` when the body ended.
    pub next_offset: Option<u32>,
}

/// Apply one trusted feedback action (`confirm` / `reject` / `pin` / `unpin`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MemoryFeedbackInput {
    pub entry_id: String,
    pub action: String,
    /// Revision the caller read; a stale value is `memory_revision_conflict`.
    pub expected_revision: u32,
}

// ---------------------------------------------------------------------------
// Model providers and write-only credentials
// ---------------------------------------------------------------------------

/// One chat-model transport kind (the stable snake_case wire values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum ModelProviderKind {
    #[serde(rename = "opencode_go")]
    OpencodeGo,
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
    #[serde(rename = "ollama")]
    Ollama,
}

impl ModelProviderKind {
    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpencodeGo => "opencode_go",
            Self::OpenAiCompatible => "openai_compatible",
            Self::Ollama => "ollama",
        }
    }
}

/// Where a provider credential would come from, if anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum ApiKeySource {
    #[serde(rename = "store")]
    Store,
    #[serde(rename = "environment")]
    Environment,
    #[serde(rename = "none")]
    None,
}

impl ApiKeySource {
    /// The stable snake_case wire value.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Store => "store",
            Self::Environment => "environment",
            Self::None => "none",
        }
    }
}

/// Safe per-provider read DTO; it never carries a secret.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderSettings {
    pub id: String,
    pub label: String,
    pub kind: ModelProviderKind,
    pub model: String,
    #[serde(alias = "enabled_models")]
    pub enabled_models: Vec<String>,
    #[serde(alias = "base_url")]
    pub base_url: String,
    #[serde(alias = "api_key_env")]
    pub api_key_env: String,
    /// `auto | low | medium | high | max`; `auto` adds nothing to a request.
    #[serde(alias = "reasoning_effort")]
    pub reasoning_effort: String,
    /// Whether image previews can be sent to this provider (default `true`).
    #[serde(alias = "vision_enabled")]
    pub vision_enabled: bool,
    #[serde(alias = "api_key_configured")]
    pub api_key_configured: bool,
    #[serde(alias = "api_key_source")]
    pub api_key_source: ApiKeySource,
    pub available: bool,
}

/// Safe multi-provider model settings read DTO.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettings {
    #[serde(alias = "active_provider")]
    pub active_provider: String,
    pub available: bool,
    pub providers: Vec<ModelProviderSettings>,
}

/// Non-secret provider configuration submitted by the desktop.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderInput {
    pub id: String,
    pub label: String,
    pub kind: ModelProviderKind,
    pub model: String,
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub api_key_env: String,
    /// `auto | low | medium | high | max`.
    ///
    /// An older caller simply omits the field; that must not reset a saved
    /// provider, so the stored value is inherited by provider id and `auto`
    /// (the documented default) applies to a provider that is new.
    #[serde(default)]
    #[ts(optional)]
    pub reasoning_effort: Option<String>,
    /// Whether image previews may be sent to this model (default `true` when new;
    /// inherited from saved config if omitted on save).
    #[serde(default)]
    #[ts(optional)]
    pub vision_enabled: Option<bool>,
}

/// Full non-secret provider list plus the single active provider id.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProvidersPatch {
    pub providers: Vec<ModelProviderInput>,
    #[serde(default)]
    pub active_provider: String,
}

/// Write-only API-key patch for one saved provider.
///
/// This type deliberately implements neither `Debug` nor `Serialize`: the key
/// may only be copied into the private core request, never into logs or a Tauri
/// response. `ModelSettings` is the only write response DTO.
#[derive(Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProviderKeyInput {
    pub provider_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_api_key: Option<bool>,
}

/// Model discovery request built from the settings draft.
///
/// Like [`ModelProviderKeyInput`], this intentionally has no `Debug`/`Serialize`
/// implementation because it may carry a write-only API key.
#[derive(Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelListInput {
    #[serde(default)]
    #[ts(optional)]
    pub provider_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub provider: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub base_url: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key_env: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,
}

/// Safe model discovery response: provider kind plus advertised model names.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelList {
    pub provider: ModelProviderKind,
    pub models: Vec<String>,
}

/// Connection-test request built from the settings draft.
///
/// Like [`ModelProviderKeyInput`], this intentionally has no `Debug`/`Serialize`
/// implementation because it may carry a write-only API key.
#[derive(Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbeInput {
    #[serde(default)]
    #[ts(optional)]
    pub provider_id: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub provider: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub base_url: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key_env: Option<String>,
    /// Draft reasoning level for the connection test. Absent inherits the selected
    /// saved provider (or the active provider), falling back to `auto`.
    #[serde(default)]
    #[ts(optional)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,
}

/// Safe connection-test response: provider kind, model and the model's reply.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelProbe {
    pub provider: ModelProviderKind,
    pub model: String,
    pub reply: String,
}

// ---------------------------------------------------------------------------
// Data-directory and parsing settings
// ---------------------------------------------------------------------------

/// How the active data directory was selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub enum StorageSource {
    #[serde(rename = "explicit")]
    Explicit,
    #[serde(rename = "environment")]
    Environment,
    #[serde(rename = "settings")]
    Settings,
    #[serde(rename = "default")]
    Default,
}

impl StorageSource {
    /// The stable wire value (the same token `inflow-storage` uses).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Environment => "environment",
            Self::Settings => "settings",
            Self::Default => "default",
        }
    }
}

/// The running data directory and a locator change pending a restart.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct StorageSettings {
    #[serde(alias = "data_dir")]
    pub data_dir: String,
    #[serde(alias = "default_data_dir")]
    pub default_data_dir: String,
    #[serde(alias = "configured_data_dir")]
    pub configured_data_dir: String,
    pub source: StorageSource,
    #[serde(alias = "can_update")]
    pub can_update: bool,
    #[serde(alias = "restart_required")]
    pub restart_required: bool,
}

fn default_model_renderer() -> String {
    "auto".to_owned()
}

fn default_model_snapshot_size() -> String {
    "640".to_owned()
}

fn default_model_snapshot_views() -> String {
    "single".to_owned()
}

/// The persisted OCR, ASR and 3D model parsing settings, camelCase on the desktop wire.
///
/// Engine fields stay plain strings in the DTO: `inflow-parsing` validates the
/// allowed modes (and rejects the retired Python ASR engines) with a stable
/// `validation_error`. Keeping the fields as text means the settings page can
/// display a legacy saved value without a TypeScript enum drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ParsingSettings {
    #[serde(alias = "ocr_engine")]
    pub ocr_engine: String,
    #[serde(alias = "tesseract_path")]
    pub tesseract_path: String,
    #[serde(alias = "ocr_languages")]
    pub ocr_languages: String,
    #[serde(alias = "windows_ocr_language")]
    pub windows_ocr_language: String,
    #[serde(alias = "asr_engine")]
    pub asr_engine: String,
    #[serde(alias = "asr_command")]
    pub asr_command: String,
    #[serde(alias = "asr_model")]
    pub asr_model: String,
    #[serde(alias = "asr_language")]
    pub asr_language: String,
    #[serde(alias = "faster_whisper_model")]
    pub faster_whisper_model: String,
    #[serde(alias = "model_renderer", default = "default_model_renderer")]
    pub model_renderer: String,
    #[serde(alias = "model_snapshot_size", default = "default_model_snapshot_size")]
    pub model_snapshot_size: String,
    #[serde(
        alias = "model_snapshot_views",
        default = "default_model_snapshot_views"
    )]
    pub model_snapshot_views: String,
}

/// Safe availability summary of one parsing engine.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ParsingEngineStatus {
    pub mode: String,
    pub engine: String,
    pub available: bool,
    pub detail: String,
}

/// Persisted OCR/ASR/3D settings plus the current engine availability.
#[derive(Debug, Clone, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ParsingStatus {
    pub settings: ParsingSettings,
    pub ocr: ParsingEngineStatus,
    pub asr: ParsingEngineStatus,
    pub model3d: ParsingEngineStatus,
}

// ---------------------------------------------------------------------------
// whisper.cpp model acquisition
// ---------------------------------------------------------------------------

/// Where the active whisper.cpp model file came from.
///
/// The wire values are stable: `managed` is the controlled
/// `<data>/models/whisper/` directory (downloaded or imported), `custom` is a
/// user-selected path outside it. No variant carries the path itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum WhisperModelOrigin {
    Managed,
    Custom,
}

/// One fixed, downloadable whisper.cpp model profile.
///
/// The profile list is compiled in; callers select by `id` and never supply a
/// URL. `sizeBytes` is the verified length and is rendered as a JS `number`
/// (the largest profile is below 3.1 GiB, still inside the safe integer range).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WhisperModelProfileInfo {
    pub id: String,
    pub file_name: String,
    pub label: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
}

/// The configured model file, described without its absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WhisperModelInfo {
    /// File name only (never the directory).
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub origin: WhisperModelOrigin,
}

/// Read-only whisper model and ASR availability summary for the settings page.
///
/// `available` mirrors the real `inflow-parsing` ASR status: a missing model file,
/// a missing `whisper-cli` binary or `asr_engine = off` all read as `false`.
/// `detail` is safe diagnostic text (it never contains a path or command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WhisperModelStatus {
    /// Engine reported by `inflow-parsing` (for example `whisper-cli` or `null`).
    pub engine: String,
    /// Configured ASR mode: `auto`, `whisper_cpp` or `off`.
    pub mode: String,
    /// Whether `asr_model` holds a non-empty value.
    pub configured: bool,
    /// Whether speech transcription is usable right now.
    pub available: bool,
    pub detail: String,
    pub model: Option<WhisperModelInfo>,
    /// The fixed download catalog, in stable order.
    pub profiles: Vec<WhisperModelProfileInfo>,
}

/// Progress of the single in-flight controlled model download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WhisperDownloadProgress {
    pub active: bool,
    /// Profile id of the running download; empty when `active` is false.
    pub profile_id: String,
    #[ts(type = "number")]
    pub downloaded_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

/// Result of asking the core to cancel the in-flight model download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WhisperDownloadCancelResult {
    pub cancelled: bool,
}

// ---------------------------------------------------------------------------
// Built-in embedding models and vector settings
// ---------------------------------------------------------------------------

/// The embedding block of `rag_settings` exposed to the settings page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingSettingsView {
    /// `local_hashing`, `builtin_onnx`, `openai_compatible` or `ollama`.
    pub provider: String,
    /// Catalog id for built-in models, the provider model otherwise.
    pub model: String,
    pub dimensions: u32,
    /// Remote endpoint; empty for local providers.
    pub base_url: String,
    /// Environment variable name; empty for local providers.
    pub api_key_env: String,
    /// Built-in inference device preference: `auto` or `cpu`.
    pub device: String,
}

/// One catalog entry with its local installation state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    pub dimensions: u32,
    #[ts(type = "number")]
    pub max_tokens: u32,
    pub languages: String,
    pub license: String,
    pub license_url: String,
    #[ts(type = "number")]
    pub download_bytes: u64,
    pub installed: bool,
    /// Whether this is the currently selected built-in model.
    pub selected: bool,
    /// RFC 3339 installation time; `null` when not installed.
    pub installed_at: Option<String>,
}

/// Catalog plus the active built-in selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingModelsStatus {
    pub models: Vec<EmbeddingModelInfo>,
    /// Selected catalog id when the provider is `builtin_onnx`.
    pub active_model: Option<String>,
    pub downloading: bool,
}

/// Typed vector-index status (the settings page copy of `vector_index`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingVectorStatus {
    #[ts(type = "number")]
    pub generation: i64,
    #[ts(type = "number")]
    #[serde(alias = "index_generation")]
    pub index_generation: i64,
    #[serde(alias = "provider_id")]
    pub provider_id: String,
    pub model: String,
    pub dimensions: u32,
    pub status: String,
    #[ts(type = "number")]
    #[serde(alias = "chunk_count")]
    pub chunk_count: u64,
    #[ts(type = "number")]
    #[serde(alias = "expected_chunk_count")]
    pub expected_chunk_count: u64,
    #[ts(type = "number")]
    #[serde(alias = "pending_chunks")]
    pub pending_chunks: u64,
    pub usable: bool,
    #[serde(alias = "provider_available")]
    pub provider_available: bool,
    #[serde(alias = "last_error")]
    pub last_error: Option<String>,
}

/// Runtime accelerator state of the built-in embedding provider.
///
/// Reading this is cheap: before the first embedding call `activeDevice` is
/// `null` because loading the ONNX session is lazy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingRuntimeStatus {
    /// Configured preference: `auto` or `cpu`.
    pub requested_device: String,
    /// Actual device once a session has loaded: `gpu` or `cpu`.
    pub active_device: Option<String>,
    /// Short reason when the GPU was not used; never a path or secret.
    pub fallback_reason: Option<String>,
}

/// Everything the embedding settings section needs in one read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingPage {
    pub settings: EmbeddingSettingsView,
    pub models: EmbeddingModelsStatus,
    pub vector: EmbeddingVectorStatus,
    pub runtime: EmbeddingRuntimeStatus,
}

/// Partial `embedding` settings update from the descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingSettingsInput {
    /// Required provider wire value.
    pub provider: String,
    /// Catalog id (built-in) or provider model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub dimensions: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub api_key_env: Option<String>,
    /// Built-in inference device: `auto` or `cpu`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub device: Option<String>,
}

/// Progress of the single in-flight built-in model download.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingDownloadProgress {
    pub active: bool,
    /// Catalog id of the running download; empty when `active` is false.
    pub model_id: String,
    #[ts(type = "number")]
    pub downloaded_bytes: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    /// Relative file being fetched; empty when inactive.
    pub file: String,
    #[ts(type = "number")]
    pub files_done: u32,
    #[ts(type = "number")]
    pub files_total: u32,
}

/// Result of asking the core to cancel the in-flight embedding download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingDownloadCancelResult {
    pub cancelled: bool,
}

/// Progress of the in-flight vector rebuild.
///
/// The rebuild is one blocking core call; the settings page polls this shape
/// from a second command. `completed_chunks`/`total_chunks` count chunks, not
/// batches, and `total_chunks` may be zero until the rebuild snapshots the
/// active chunk generation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingRebuildProgress {
    pub active: bool,
    #[ts(type = "number")]
    pub completed_chunks: u64,
    #[ts(type = "number")]
    pub total_chunks: u64,
}

// ---------------------------------------------------------------------------
// Search-First left-drawer search history (schema v7)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SearchHistoryKind {
    Agent,
    InstantClick,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchHistoryFilters {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub updated_before: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchHistoryEntry {
    pub id: String,
    pub query: String,
    pub kind: SearchHistoryKind,
    pub search_mode: String,
    pub filters: SearchHistoryFilters,
    pub session_id: Option<String>,
    pub clicked_item_id: Option<String>,
    #[ts(type = "number")]
    pub result_count: u64,
    pub pinned: bool,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SearchHistoryPage {
    pub entries: Vec<SearchHistoryEntry>,
    #[ts(type = "number")]
    pub total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RecordSearchHistoryInput {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub filters: Option<SearchHistoryFilters>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub clicked_item_id: Option<String>,
    #[serde(default)]
    #[ts(optional, type = "number")]
    pub result_count: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PinSearchHistoryInput {
    pub id: String,
    pub pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSearchHistoryResult {
    pub deleted_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ClearSearchHistoryInput {
    #[serde(default)]
    pub include_pinned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ClearSearchHistoryResult {
    #[ts(type = "number")]
    pub cleared_count: u64,
}

// ---------------------------------------------------------------------------
// Folder capture, snapshots, directory tree & child-file promotion
// ---------------------------------------------------------------------------

/// Input for capturing a local folder in reference mode.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFolderInput {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    /// Defaults to `cloud_allowed` for normal folders and `local_only` for private folders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub metadata: Option<JsonMap>,
    #[serde(default)]
    pub enqueue_analyze: bool,
}

/// Result of capturing a folder.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CaptureFolderResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
    pub deduplicated: bool,
}

/// Result of unified path capture (file or folder).
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CapturePathResult {
    /// `"file"` or `"folder"`.
    pub kind: String,
    pub item: LibraryItem,
    pub job_id: Option<String>,
    pub deduplicated: bool,
}

/// Local filesystem availability state of a referenced folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum FolderHealth {
    Ok,
    StaleHint,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderFormatBreakdownDto {
    pub family: String,
    #[ts(type = "number")]
    pub file_count: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    pub ratio: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderExtensionStatDto {
    pub extension: String,
    #[ts(type = "number")]
    pub file_count: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderSubdirStatDto {
    pub path: String,
    pub name: String,
    #[ts(type = "number")]
    pub file_count: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderLargestFileDto {
    pub relative_path: String,
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    pub format_family: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderStructureNoteDto {
    pub path: String,
    pub role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderRecommendedFileDto {
    pub path: String,
    pub reason: String,
}

/// Structured L2 semantic synthesis stored in `folder_snapshots.analysis_json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderAnalysisDto {
    pub overview: String,
    pub purpose: String,
    #[serde(default)]
    pub structure_notes: Vec<FolderStructureNoteDto>,
    #[serde(default)]
    pub key_findings: Vec<String>,
    #[serde(default)]
    pub recommended_files: Vec<FolderRecommendedFileDto>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderDiffDto {
    #[ts(type = "number")]
    pub added_count: u64,
    #[ts(type = "number")]
    pub removed_count: u64,
    #[ts(type = "number")]
    pub modified_count: u64,
    pub sample_added: Vec<String>,
    pub sample_removed: Vec<String>,
    pub sample_modified: Vec<String>,
}

/// Representative raster image entry served via `inflow-asset://localhost/folder-entry/<itemId>/<entryId>?thumb=1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderPreviewImageDto {
    pub entry_id: String,
    pub relative_path: String,
    pub name: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub extension: Option<String>,
}

/// Compact folder summary projected onto `LibraryItem` for list/grid/search cards.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderCardSummary {
    pub folder_kind: String,
    pub scan_status: String,
    #[ts(type = "number")]
    pub total_files: u64,
    #[ts(type = "number")]
    pub total_dirs: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    #[ts(type = "number")]
    pub sampled_files: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub overview: Option<String>,
    #[serde(default)]
    pub format_breakdown: Vec<FolderFormatBreakdownDto>,
}

/// One node in the indexed folder tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntryDto {
    pub id: String,
    pub relative_path: String,
    pub parent_path: String,
    pub name: String,
    /// `"dir"` or `"file"`.
    pub entry_kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub extension: Option<String>,
    pub format_family: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[ts(type = "number")]
    pub child_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mtime: Option<DateTime<Utc>>,
    pub depth: u32,
    pub importance_rank: i32,
    pub sample_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub excerpt: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub linked_item_id: Option<String>,
    pub is_previewable_image: bool,
}

/// Complete folder detail snapshot returned to `FolderContentViewer`.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderSnapshotView {
    pub item_id: String,
    pub root_path: String,
    pub health: FolderHealth,
    pub has_snapshot: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub revision: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fingerprint: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder_kind: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scan_status: Option<String>,
    #[ts(type = "number")]
    pub total_files: u64,
    #[ts(type = "number")]
    pub total_dirs: u64,
    #[ts(type = "number")]
    pub total_bytes: u64,
    #[ts(type = "number")]
    pub indexed_files: u64,
    #[ts(type = "number")]
    pub sampled_files: u64,
    #[ts(type = "number")]
    pub skipped_ignored: u64,
    #[ts(type = "number")]
    pub skipped_unreadable: u64,
    pub max_depth_reached: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_mtime: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scanned_at: Option<DateTime<Utc>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub git_branch: Option<String>,
    pub tech_signals: Vec<String>,
    pub ignored_dir_names: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub truncated_reason: Option<String>,
    #[ts(type = "number")]
    pub recent_7d_files: u64,
    #[ts(type = "number")]
    pub recent_30d_files: u64,
    #[ts(type = "number")]
    pub secret_files_skipped: u64,
    pub format_breakdown: Vec<FolderFormatBreakdownDto>,
    pub top_extensions: Vec<FolderExtensionStatDto>,
    pub top_subdirs: Vec<FolderSubdirStatDto>,
    pub largest_files: Vec<FolderLargestFileDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub analysis: Option<FolderAnalysisDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rule_summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub diff: Option<FolderDiffDto>,
    pub preview_images: Vec<FolderPreviewImageDto>,
    pub sampled_entries: Vec<FolderEntryDto>,
}

/// Query parameters for lazy directory tree navigation and search.
#[derive(Debug, Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ListFolderEntriesInput {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub parent_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub search: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub format_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub entry_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub sort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub limit: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// Paginated folder entries response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FolderEntryPageDto {
    pub snapshot_id: String,
    pub entries: Vec<FolderEntryDto>,
    #[ts(type = "number")]
    pub total: u64,
}

/// Result of rescanning or relocating a folder.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RescanFolderResult {
    pub item: LibraryItem,
    pub job_id: String,
}

/// Input for rebinding a moved/renamed folder item to a new local path.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RelocateFolderInput {
    pub item_id: String,
    pub path: String,
}

/// Input for promoting a single child file inside a folder into a standalone library item.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PromoteFolderFileInput {
    pub item_id: String,
    pub relative_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub storage_mode: Option<StorageMode>,
}

/// Result of promoting a folder child file.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct PromoteFolderFileResult {
    pub item: LibraryItem,
    pub job_id: Option<String>,
    pub already_promoted: bool,
}

/// Input for revealing an item or folder child file in the OS file manager.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OpenItemLocationInput {
    pub item_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub relative_path: Option<String>,
}

// ---------------------------------------------------------------------------
// External file & folder watch DTOs
// ---------------------------------------------------------------------------

/// Per-item external change monitoring status attached to `LibraryItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ItemWatchStatus {
    /// Per-item override: `"inherit"`, `"enabled"`, or `"disabled"`.
    pub watch_mode: String,
    /// Runtime target status: `"active"`, `"idle"`, `"paused_power"`,
    /// `"throttled"`, `"missing"`, `"cloud_placeholder"`, `"unsupported_drive"`, `"error"`.
    pub status: String,
    /// Drive class: `"local"`, `"removable"`, `"network"`, `"unknown"`.
    pub drive_kind: String,
    /// Effective enabled state after merging global `WatchSettings` and `watchMode`.
    pub effective_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_synced_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deferred_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_code: Option<String>,
}

/// Live telemetry snapshot of the power-aware external watch runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WatchRuntimeStatus {
    pub running: bool,
    pub enabled: bool,
    pub power_profile: PowerProfile,
    pub on_ac: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub battery_percent: Option<u8>,
    pub energy_saver: bool,
    pub os_handle_count: u32,
    pub active_targets: u32,
    pub deferred_targets: u32,
    pub throttled_targets: u32,
    pub missing_targets: u32,
    pub cloud_placeholder_targets: u32,
    pub truncated_targets: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_reconcile_at: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_sync_at: Option<DateTime<Utc>>,
}

/// Input for updating a single item's watch override (`inherit` / `enabled` / `disabled`).
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SetItemWatchModeInput {
    pub item_id: String,
    pub watch_mode: String,
}

/// Summary counters returned by an explicit `reconcile_watched_now` scan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WatchReconcileResult {
    pub checked_targets: u32,
    pub enqueued_files: u32,
    pub enqueued_folders: u32,
    pub unchanged_skipped: u32,
    pub missing_detected: u32,
    pub cloud_placeholders_skipped: u32,
    pub deferred_by_power: u32,
}

// ---------------------------------------------------------------------------
// Web Tools (DeepSeek fetch) settings DTOs
// ---------------------------------------------------------------------------

/// Safe DeepSeek Web Tools (`fetch`) settings view returned to the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WebToolsSettings {
    /// Whether DeepSeek `fetch` is enabled when an API key is configured.
    pub enabled: bool,
    /// DeepSeek API origin (defaults to `"https://api.deepseek.com"`).
    pub deepseek_base_url: String,
    /// Whether the DPAPI-protected DeepSeek Web Tools API key is stored.
    pub api_key_configured: bool,
}

/// Write-only settings update for DeepSeek Web Tools (`fetch`).
///
/// Intentionally does not implement `Serialize`, and redacts `api_key` in
/// `Debug`, so the API key is never echoed or logged.
#[derive(Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdateWebToolsSettingsInput {
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub deepseek_base_url: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_api_key: Option<bool>,
}

impl std::fmt::Debug for UpdateWebToolsSettingsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateWebToolsSettingsInput")
            .field("enabled", &self.enabled)
            .field("deepseek_base_url", &self.deepseek_base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("clear_api_key", &self.clear_api_key)
            .finish()
    }
}

/// Connection-test request for DeepSeek Web Tools (`POST /v1/tools/fetch`).
///
/// Intentionally does not implement `Serialize`, and redacts `api_key` in
/// `Debug`, so a draft API key can be tested without persisting or leaking it.
#[derive(Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TestWebToolsInput {
    #[serde(default)]
    #[ts(optional)]
    pub deepseek_base_url: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub test_url: Option<String>,
}

impl std::fmt::Debug for TestWebToolsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestWebToolsInput")
            .field("deepseek_base_url", &self.deepseek_base_url)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .field("test_url", &self.test_url)
            .finish()
    }
}

/// Connectivity test outcome for DeepSeek Web Tools (`fetch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TestWebToolsResult {
    pub ok: bool,
    pub endpoint: String,
    pub tested_url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub fetched_title: Option<String>,
    pub content_chars: u32,
    pub latency_ms: u32,
}

/// Combined desktop interface locale (per-machine) and AI output language (per-library) view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LocaleSettingsView {
    pub preference: LocalePreference,
    pub resolved: Locale,
    pub system_locale: Locale,
    pub ai_output_language: AiOutputLanguage,
}

/// Partial update payload accepted by `update_locale_settings`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct LocaleSettingsInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preference: Option<LocalePreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ai_output_language: Option<AiOutputLanguage>,
}

// ---------------------------------------------------------------------------
// External Subscriptions (RSS / Atom / JSON Feed / OPML)
// ---------------------------------------------------------------------------

pub use crate::subscriptions::SubscriptionSettings;
pub use inflow_domain::enums::{
    SubscriptionAutoPipelineMode, SubscriptionDigestCadence, SubscriptionDigestGenerationMode,
    SubscriptionDigestRunStatus, SubscriptionDigestScopeKind, SubscriptionKind,
    SubscriptionRunStatus, SubscriptionRunTrigger, SubscriptionStatus,
};

/// Feed article extraction strategy surfaced over IPC.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionFeedContentMode {
    #[default]
    FeedContent,
    FullArticle,
}

impl From<SubscriptionFeedContentMode> for inflow_subscriptions::FeedContentMode {
    fn from(value: SubscriptionFeedContentMode) -> Self {
        match value {
            SubscriptionFeedContentMode::FeedContent => Self::FeedContent,
            SubscriptionFeedContentMode::FullArticle => Self::FullArticle,
        }
    }
}

impl From<inflow_subscriptions::FeedContentMode> for SubscriptionFeedContentMode {
    fn from(value: inflow_subscriptions::FeedContentMode) -> Self {
        match value {
            inflow_subscriptions::FeedContentMode::FeedContent => Self::FeedContent,
            inflow_subscriptions::FeedContentMode::FullArticle => Self::FullArticle,
        }
    }
}

/// Include/exclude keyword and sender rules persisted on a subscription.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionFilterRulesDto {
    pub include_keywords: Vec<String>,
    pub exclude_keywords: Vec<String>,
    pub allowed_senders: Vec<String>,
    pub blocked_senders: Vec<String>,
    pub require_list_unsubscribe: bool,
}

impl From<inflow_subscriptions::SubscriptionFilterRules> for SubscriptionFilterRulesDto {
    fn from(value: inflow_subscriptions::SubscriptionFilterRules) -> Self {
        Self {
            include_keywords: value.include_keywords,
            exclude_keywords: value.exclude_keywords,
            allowed_senders: value.allowed_senders,
            blocked_senders: value.blocked_senders,
            require_list_unsubscribe: value.require_list_unsubscribe,
        }
    }
}

impl From<SubscriptionFilterRulesDto> for inflow_subscriptions::SubscriptionFilterRules {
    fn from(value: SubscriptionFilterRulesDto) -> Self {
        Self {
            include_keywords: value.include_keywords,
            exclude_keywords: value.exclude_keywords,
            allowed_senders: value.allowed_senders,
            blocked_senders: value.blocked_senders,
            require_list_unsubscribe: value.require_list_unsubscribe,
        }
    }
}

const fn default_sub_initial_items_dto() -> u32 {
    inflow_domain::limits::DEFAULT_SUBSCRIPTION_INITIAL_ITEMS
}

/// Normalized feed connector configuration stored cleanly without secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionFeedConfigDto {
    pub url: String,
    #[serde(default)]
    pub content_mode: SubscriptionFeedContentMode,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub filters: SubscriptionFilterRulesDto,
    #[serde(default = "default_sub_initial_items_dto")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub follow_item_updates: bool,
}

impl From<inflow_subscriptions::FeedSubscriptionConfig> for SubscriptionFeedConfigDto {
    fn from(value: inflow_subscriptions::FeedSubscriptionConfig) -> Self {
        Self {
            url: value.url,
            content_mode: value.content_mode.into(),
            allow_private_network: value.allow_private_network,
            filters: value.filters.into(),
            initial_max_items: value.initial_max_items,
            follow_item_updates: value.follow_item_updates,
        }
    }
}

impl From<SubscriptionFeedConfigDto> for inflow_subscriptions::FeedSubscriptionConfig {
    fn from(value: SubscriptionFeedConfigDto) -> Self {
        Self {
            url: value.url,
            content_mode: value.content_mode.into(),
            allow_private_network: value.allow_private_network,
            filters: value.filters.into(),
            initial_max_items: value.initial_max_items,
            follow_item_updates: value.follow_item_updates,
        }
    }
}

/// Write-only authentication credential supplied when creating, editing,
/// discovering, or testing a subscription. Deliberately NEVER derives `Debug`
/// or `Serialize` so tokens/passwords cannot leak over logs or read DTOs.
#[derive(Clone, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubscriptionCredentialInput {
    HttpBearer {
        #[serde(default)]
        #[ts(optional)]
        header_name: Option<String>,
        token: String,
    },
    HttpBasic {
        username: String,
        password: String,
    },
    ImapPassword {
        username: String,
        password: String,
    },
}

impl From<SubscriptionCredentialInput> for inflow_subscriptions::SubscriptionCredential {
    fn from(value: SubscriptionCredentialInput) -> Self {
        match value {
            SubscriptionCredentialInput::HttpBearer { header_name, token } => {
                Self::HttpBearer { header_name, token }
            }
            SubscriptionCredentialInput::HttpBasic { username, password } => {
                Self::HttpBasic { username, password }
            }
            SubscriptionCredentialInput::ImapPassword { username, password } => {
                Self::ImapPassword { username, password }
            }
        }
    }
}

/// Transport security mode exposed for IMAP email subscriptions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionImapSecurity {
    #[default]
    Tls,
    StartTls,
    PlaintextLocalOnly,
}

impl From<SubscriptionImapSecurity> for inflow_subscriptions::ImapSecurity {
    fn from(value: SubscriptionImapSecurity) -> Self {
        match value {
            SubscriptionImapSecurity::Tls => Self::Tls,
            SubscriptionImapSecurity::StartTls => Self::StartTls,
            SubscriptionImapSecurity::PlaintextLocalOnly => Self::PlaintextLocalOnly,
        }
    }
}

impl From<inflow_subscriptions::ImapSecurity> for SubscriptionImapSecurity {
    fn from(value: inflow_subscriptions::ImapSecurity) -> Self {
        match value {
            inflow_subscriptions::ImapSecurity::Tls => Self::Tls,
            inflow_subscriptions::ImapSecurity::StartTls => Self::StartTls,
            inflow_subscriptions::ImapSecurity::PlaintextLocalOnly => Self::PlaintextLocalOnly,
        }
    }
}

/// Attachment handling policy surfaced for IMAP email subscriptions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionEmailAttachmentPolicy {
    #[default]
    Ignore,
    SaveDocuments,
}

impl From<SubscriptionEmailAttachmentPolicy> for inflow_subscriptions::EmailAttachmentPolicy {
    fn from(value: SubscriptionEmailAttachmentPolicy) -> Self {
        match value {
            SubscriptionEmailAttachmentPolicy::Ignore => Self::Ignore,
            SubscriptionEmailAttachmentPolicy::SaveDocuments => Self::SaveDocuments,
        }
    }
}

impl From<inflow_subscriptions::EmailAttachmentPolicy> for SubscriptionEmailAttachmentPolicy {
    fn from(value: inflow_subscriptions::EmailAttachmentPolicy) -> Self {
        match value {
            inflow_subscriptions::EmailAttachmentPolicy::Ignore => Self::Ignore,
            inflow_subscriptions::EmailAttachmentPolicy::SaveDocuments => Self::SaveDocuments,
        }
    }
}

/// How detected webpage changes are stored for `web_page` subscriptions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionWebPageChangeMode {
    #[default]
    UpdateInPlace,
    SnapshotPerChange,
}

impl From<SubscriptionWebPageChangeMode> for inflow_subscriptions::WebPageChangeMode {
    fn from(value: SubscriptionWebPageChangeMode) -> Self {
        match value {
            SubscriptionWebPageChangeMode::UpdateInPlace => Self::UpdateInPlace,
            SubscriptionWebPageChangeMode::SnapshotPerChange => Self::SnapshotPerChange,
        }
    }
}

impl From<inflow_subscriptions::WebPageChangeMode> for SubscriptionWebPageChangeMode {
    fn from(value: inflow_subscriptions::WebPageChangeMode) -> Self {
        match value {
            inflow_subscriptions::WebPageChangeMode::UpdateInPlace => Self::UpdateInPlace,
            inflow_subscriptions::WebPageChangeMode::SnapshotPerChange => Self::SnapshotPerChange,
        }
    }
}

const fn default_webpage_min_change_chars_dto() -> u32 {
    inflow_domain::limits::DEFAULT_WEBPAGE_MIN_CHANGE_CHARS
}

/// Normalized configuration stored without secrets for `web_page` change-monitoring subscriptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionWebPageConfigDto {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub css_selector: Option<String>,
    #[serde(default)]
    pub exclude_selectors: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    pub change_mode: SubscriptionWebPageChangeMode,
    #[serde(default = "default_sub_true_dto")]
    pub include_diff: bool,
    #[serde(default = "default_webpage_min_change_chars_dto")]
    pub min_change_chars: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRulesDto,
}

impl Default for SubscriptionWebPageConfigDto {
    fn default() -> Self {
        Self {
            url: String::new(),
            css_selector: None,
            exclude_selectors: Vec::new(),
            allow_private_network: false,
            change_mode: SubscriptionWebPageChangeMode::UpdateInPlace,
            include_diff: true,
            min_change_chars: default_webpage_min_change_chars_dto(),
            filters: SubscriptionFilterRulesDto::default(),
        }
    }
}

impl From<inflow_subscriptions::WebPageSubscriptionConfig> for SubscriptionWebPageConfigDto {
    fn from(value: inflow_subscriptions::WebPageSubscriptionConfig) -> Self {
        Self {
            url: value.url,
            css_selector: value.css_selector,
            exclude_selectors: value.exclude_selectors,
            allow_private_network: value.allow_private_network,
            change_mode: value.change_mode.into(),
            include_diff: value.include_diff,
            min_change_chars: value.min_change_chars,
            filters: value.filters.into(),
        }
    }
}

impl From<SubscriptionWebPageConfigDto> for inflow_subscriptions::WebPageSubscriptionConfig {
    fn from(value: SubscriptionWebPageConfigDto) -> Self {
        Self {
            url: value.url,
            css_selector: value.css_selector,
            exclude_selectors: value.exclude_selectors,
            allow_private_network: value.allow_private_network,
            change_mode: value.change_mode.into(),
            include_diff: value.include_diff,
            min_change_chars: value.min_change_chars,
            filters: value.filters.into(),
        }
    }
}

const fn default_maildir_lookback_days_dto() -> u32 {
    inflow_domain::limits::DEFAULT_MAILDIR_LOOKBACK_DAYS
}

/// Normalized configuration stored for strictly read-only `local_maildir` subscriptions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionLocalMaildirConfigDto {
    pub root_path: String,
    #[serde(default = "default_sub_true_dto")]
    pub include_subfolders: bool,
    #[serde(default = "default_maildir_lookback_days_dto")]
    pub lookback_days: u32,
    #[serde(default = "default_email_initial_items_dto")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRulesDto,
    #[serde(default = "default_sub_true_dto")]
    pub skip_auto_submitted: bool,
    #[serde(default)]
    pub attachment_policy: SubscriptionEmailAttachmentPolicy,
    #[serde(default)]
    pub save_inline_images: bool,
}

impl Default for SubscriptionLocalMaildirConfigDto {
    fn default() -> Self {
        Self {
            root_path: String::new(),
            include_subfolders: true,
            lookback_days: default_maildir_lookback_days_dto(),
            initial_max_items: default_email_initial_items_dto(),
            filters: SubscriptionFilterRulesDto::default(),
            skip_auto_submitted: true,
            attachment_policy: SubscriptionEmailAttachmentPolicy::Ignore,
            save_inline_images: false,
        }
    }
}

impl From<inflow_subscriptions::LocalMaildirConfig> for SubscriptionLocalMaildirConfigDto {
    fn from(value: inflow_subscriptions::LocalMaildirConfig) -> Self {
        Self {
            root_path: value.root_path,
            include_subfolders: value.include_subfolders,
            lookback_days: value.lookback_days,
            initial_max_items: value.initial_max_items,
            filters: value.filters.into(),
            skip_auto_submitted: value.skip_auto_submitted,
            attachment_policy: value.attachment_policy.into(),
            save_inline_images: value.save_inline_images,
        }
    }
}

impl From<SubscriptionLocalMaildirConfigDto> for inflow_subscriptions::LocalMaildirConfig {
    fn from(value: SubscriptionLocalMaildirConfigDto) -> Self {
        Self {
            root_path: value.root_path,
            include_subfolders: value.include_subfolders,
            lookback_days: value.lookback_days,
            initial_max_items: value.initial_max_items,
            filters: value.filters.into(),
            skip_auto_submitted: value.skip_auto_submitted,
            attachment_policy: value.attachment_policy.into(),
            save_inline_images: value.save_inline_images,
        }
    }
}

const fn default_imap_port_dto() -> u16 {
    inflow_subscriptions::email::config::DEFAULT_IMAP_PORT
}

fn default_email_mailboxes_dto() -> Vec<String> {
    vec!["INBOX".to_owned()]
}

const fn default_email_lookback_days_dto() -> u32 {
    inflow_domain::limits::DEFAULT_EMAIL_LOOKBACK_DAYS
}

const fn default_email_initial_items_dto() -> u32 {
    inflow_domain::limits::DEFAULT_EMAIL_INITIAL_ITEMS
}

const fn default_sub_true_dto() -> bool {
    true
}

/// Normalized IMAP email subscription configuration (stored without secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
pub struct SubscriptionEmailConfigDto {
    pub host: String,
    #[serde(default = "default_imap_port_dto")]
    pub port: u16,
    #[serde(default)]
    pub security: SubscriptionImapSecurity,
    #[serde(default = "default_email_mailboxes_dto")]
    pub mailboxes: Vec<String>,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default = "default_email_lookback_days_dto")]
    pub lookback_days: u32,
    #[serde(default = "default_email_initial_items_dto")]
    pub initial_max_items: u32,
    #[serde(default)]
    pub filters: SubscriptionFilterRulesDto,
    #[serde(default = "default_sub_true_dto")]
    pub skip_auto_submitted: bool,
    #[serde(default)]
    pub attachment_policy: SubscriptionEmailAttachmentPolicy,
    #[serde(default)]
    pub save_inline_images: bool,
    #[serde(default)]
    pub send_imap_id: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub preset_id: Option<String>,
}

impl Default for SubscriptionEmailConfigDto {
    fn default() -> Self {
        Self {
            host: String::new(),
            port: default_imap_port_dto(),
            security: SubscriptionImapSecurity::Tls,
            mailboxes: default_email_mailboxes_dto(),
            allow_private_network: false,
            lookback_days: default_email_lookback_days_dto(),
            initial_max_items: default_email_initial_items_dto(),
            filters: SubscriptionFilterRulesDto::default(),
            skip_auto_submitted: true,
            attachment_policy: SubscriptionEmailAttachmentPolicy::Ignore,
            save_inline_images: false,
            send_imap_id: false,
            preset_id: None,
        }
    }
}

impl From<inflow_subscriptions::EmailImapConfig> for SubscriptionEmailConfigDto {
    fn from(value: inflow_subscriptions::EmailImapConfig) -> Self {
        Self {
            host: value.host,
            port: value.port,
            security: value.security.into(),
            mailboxes: value.mailboxes,
            allow_private_network: value.allow_private_network,
            lookback_days: value.lookback_days,
            initial_max_items: value.initial_max_items,
            filters: value.filters.into(),
            skip_auto_submitted: value.skip_auto_submitted,
            attachment_policy: value.attachment_policy.into(),
            save_inline_images: value.save_inline_images,
            send_imap_id: value.send_imap_id,
            preset_id: value.preset_id,
        }
    }
}

impl From<SubscriptionEmailConfigDto> for inflow_subscriptions::EmailImapConfig {
    fn from(value: SubscriptionEmailConfigDto) -> Self {
        Self {
            host: value.host,
            port: value.port,
            security: value.security.into(),
            mailboxes: value.mailboxes,
            allow_private_network: value.allow_private_network,
            lookback_days: value.lookback_days,
            initial_max_items: value.initial_max_items,
            filters: value.filters.into(),
            skip_auto_submitted: value.skip_auto_submitted,
            attachment_policy: value.attachment_policy.into(),
            save_inline_images: value.save_inline_images,
            send_imap_id: value.send_imap_id,
            preset_id: value.preset_id,
        }
    }
}

/// Safe metadata manifest entry describing one email attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct EmailAttachmentSummaryDto {
    pub filename: String,
    pub mime_type: String,
    #[ts(type = "number")]
    pub size_bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub saved_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub skipped_reason: Option<String>,
}

/// Structured envelope headers & attachment manifest attached to `LibraryItem` for `email` items.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase", default)]
pub struct EmailItemMetaDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub from: Option<String>,
    #[serde(default)]
    pub to: Vec<String>,
    #[serde(default)]
    pub cc: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mailbox: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub message_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub subscription_name: Option<String>,
    #[serde(default)]
    pub attachments: Vec<EmailAttachmentSummaryDto>,
}

/// Input accepted by `discover_feeds`.
#[derive(Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverFeedsInput {
    pub url: String,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    #[ts(optional)]
    pub credential: Option<SubscriptionCredentialInput>,
}

impl std::fmt::Debug for DiscoverFeedsInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DiscoverFeedsInput")
            .field("url", &self.url)
            .field("allow_private_network", &self.allow_private_network)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// Preview entry shown when discovering feeds from a website URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredEntryPreviewDto {
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub published_at: Option<String>,
}

/// Discovered candidate feed returned by `discover_feeds`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredFeedDto {
    pub feed_url: String,
    pub kind: SubscriptionKind,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub site_url: Option<String>,
    pub sample_entries: Vec<DiscoveredEntryPreviewDto>,
}

/// Probe request accepted by `test_subscription_connection`.
#[derive(Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TestSubscriptionInput {
    pub kind: SubscriptionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub config: Option<SubscriptionFeedConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email_config: Option<SubscriptionEmailConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_page_config: Option<SubscriptionWebPageConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_maildir_config: Option<SubscriptionLocalMaildirConfigDto>,
    #[serde(default)]
    #[ts(optional)]
    pub credential: Option<SubscriptionCredentialInput>,
}

impl std::fmt::Debug for TestSubscriptionInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestSubscriptionInput")
            .field("kind", &self.kind)
            .field("config", &self.config)
            .field("email_config", &self.email_config)
            .field("web_page_config", &self.web_page_config)
            .field("local_maildir_config", &self.local_maildir_config)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "[redacted]"),
            )
            .finish()
    }
}

/// Outcome returned by `test_subscription_connection`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TestSubscriptionResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub resolved_title: Option<String>,
    pub resolved_kind: SubscriptionKind,
    pub sample_count: u32,
    pub mailboxes: Vec<String>,
    pub latency_ms: u32,
}

/// Input accepted by `create_subscription`.
#[derive(Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CreateSubscriptionInput {
    pub kind: SubscriptionKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub config: Option<SubscriptionFeedConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email_config: Option<SubscriptionEmailConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_page_config: Option<SubscriptionWebPageConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_maildir_config: Option<SubscriptionLocalMaildirConfigDto>,
    #[serde(default)]
    #[ts(optional)]
    pub credential: Option<SubscriptionCredentialInput>,
    #[serde(default)]
    #[ts(optional)]
    pub poll_interval_sec: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default)]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default)]
    #[ts(optional)]
    pub default_category: Option<String>,
    #[serde(default)]
    pub default_tags: Vec<String>,
    #[serde(default)]
    #[ts(optional)]
    pub auto_pipeline_mode: Option<SubscriptionAutoPipelineMode>,
    #[serde(default)]
    #[ts(optional)]
    pub max_items_per_sync: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub sync_immediately: Option<bool>,
}

impl std::fmt::Debug for CreateSubscriptionInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CreateSubscriptionInput")
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("config", &self.config)
            .field("email_config", &self.email_config)
            .field("web_page_config", &self.web_page_config)
            .field("local_maildir_config", &self.local_maildir_config)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "[redacted]"),
            )
            .field("poll_interval_sec", &self.poll_interval_sec)
            .field("security_level", &self.security_level)
            .field("cloud_policy", &self.cloud_policy)
            .finish()
    }
}

/// Partial update accepted by `update_subscription`.
#[derive(Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSubscriptionInput {
    pub id: String,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub config: Option<SubscriptionFeedConfigDto>,
    #[serde(default)]
    #[ts(optional)]
    pub email_config: Option<SubscriptionEmailConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_page_config: Option<SubscriptionWebPageConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_maildir_config: Option<SubscriptionLocalMaildirConfigDto>,
    #[serde(default)]
    #[ts(optional)]
    pub credential: Option<SubscriptionCredentialInput>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_credential: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub poll_interval_sec: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default)]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default)]
    #[ts(optional)]
    pub default_category: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_default_category: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub default_tags: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub auto_pipeline_mode: Option<SubscriptionAutoPipelineMode>,
    #[serde(default)]
    #[ts(optional)]
    pub max_items_per_sync: Option<u32>,
}

impl std::fmt::Debug for UpdateSubscriptionInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UpdateSubscriptionInput")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("enabled", &self.enabled)
            .field(
                "credential",
                &self.credential.as_ref().map(|_| "[redacted]"),
            )
            .field("clear_credential", &self.clear_credential)
            .finish()
    }
}

/// Request payload accepted by `delete_subscription`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSubscriptionInput {
    pub id: String,
    #[serde(default)]
    pub delete_ingested_items: bool,
}

/// Deletion outcome returned by `delete_subscription`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSubscriptionResult {
    pub id: String,
    pub deleted_exclusive_items: u32,
    pub retained_shared_items: u32,
}

/// Audit record for one sync attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionRunDto {
    pub id: String,
    pub subscription_id: String,
    pub trigger: SubscriptionRunTrigger,
    pub status: SubscriptionRunStatus,
    pub fetched_count: u32,
    pub ingested_count: u32,
    pub deduped_count: u32,
    pub filtered_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_message: Option<String>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u32>,
}

/// Safe public subscription DTO (secrets never included).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDto {
    pub id: String,
    pub kind: SubscriptionKind,
    pub name: String,
    pub enabled: bool,
    pub status: SubscriptionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub config: Option<SubscriptionFeedConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub email_config: Option<SubscriptionEmailConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub web_page_config: Option<SubscriptionWebPageConfigDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub local_maildir_config: Option<SubscriptionLocalMaildirConfigDto>,
    pub credential_configured: bool,
    pub poll_interval_sec: u32,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub default_category: Option<String>,
    pub default_tags: Vec<String>,
    pub auto_pipeline_mode: SubscriptionAutoPipelineMode,
    pub max_items_per_sync: u32,
    pub ingested_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_synced_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_sync_at: Option<String>,
    pub consecutive_failures: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub backoff_until: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_run: Option<SubscriptionRunDto>,
    pub created_at: String,
    pub updated_at: String,
}

/// Immediate outcome of `sync_subscription_now`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionSyncResult {
    pub subscription: SubscriptionDto,
    pub run: SubscriptionRunDto,
    pub enqueued_jobs: u32,
}

/// Aggregate result returned by `sync_all_subscriptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SyncAllSubscriptionsResult {
    pub results: Vec<SubscriptionSyncResult>,
    pub total_ingested: u32,
    pub failed_count: u32,
}

/// Live runtime scheduler snapshot for the Subscriptions UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionRuntimeStatus {
    pub running: bool,
    pub enabled: bool,
    pub paused_by_power: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub power_pause_reason: Option<String>,
    pub active_syncs: u32,
    pub total_subscriptions: u32,
    pub enabled_subscriptions: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_due_at: Option<String>,
}

/// Pagination request for `list_subscription_runs`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ListSubscriptionRunsInput {
    pub subscription_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub offset: Option<u32>,
}

/// OPML XML import request accepted by `import_opml`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportOpmlInput {
    pub opml_xml: String,
    #[serde(default)]
    pub allow_private_network: bool,
    #[serde(default)]
    #[ts(optional)]
    pub default_content_mode: Option<SubscriptionFeedContentMode>,
    #[serde(default)]
    #[ts(optional)]
    pub poll_interval_sec: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default)]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default)]
    #[ts(optional)]
    pub auto_pipeline_mode: Option<SubscriptionAutoPipelineMode>,
}

/// Outcome returned by `import_opml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ImportOpmlResult {
    pub created_count: u32,
    pub skipped_duplicate_count: u32,
    pub created_ids: Vec<String>,
}

/// Outcome returned by `export_opml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExportOpmlResult {
    pub opml_xml: String,
    pub exported_count: u32,
}

// ---------------------------------------------------------------------------
// Phase 3: AI Periodic Subscription Digests
// ---------------------------------------------------------------------------

/// Cited source item attached to a generated subscription digest item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDigestCitationDto {
    pub index: u32,
    pub item_id: String,
    pub title: String,
    pub subscription_id: String,
    pub subscription_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub source_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub published_at: Option<String>,
    pub cited: bool,
}

impl From<inflow_subscriptions::DigestCitationRecord> for SubscriptionDigestCitationDto {
    fn from(value: inflow_subscriptions::DigestCitationRecord) -> Self {
        Self {
            index: value.index,
            item_id: value.item_id,
            title: value.title,
            subscription_id: value.subscription_id,
            subscription_name: value.subscription_name,
            source_url: value.source_url,
            published_at: value.published_at,
            cited: value.cited,
        }
    }
}

impl From<SubscriptionDigestCitationDto> for inflow_subscriptions::DigestCitationRecord {
    fn from(value: SubscriptionDigestCitationDto) -> Self {
        Self {
            index: value.index,
            item_id: value.item_id,
            title: value.title,
            subscription_id: value.subscription_id,
            subscription_name: value.subscription_name,
            source_url: value.source_url,
            published_at: value.published_at,
            cited: value.cited,
        }
    }
}

/// Structured provenance metadata attached to generated digest items on `LibraryItem`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDigestMetaDto {
    pub digest_id: String,
    pub digest_name: String,
    pub run_id: String,
    pub cadence: SubscriptionDigestCadence,
    pub generation_mode: SubscriptionDigestGenerationMode,
    pub window_start_at: String,
    pub window_end_at: String,
    pub source_item_count: u32,
    pub cited_item_count: u32,
    pub excluded_private_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub citations: Vec<SubscriptionDigestCitationDto>,
}

/// Audit record for one digest execution run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDigestRunDto {
    pub id: String,
    pub digest_id: String,
    pub trigger: SubscriptionRunTrigger,
    pub status: SubscriptionDigestRunStatus,
    pub generation_mode: SubscriptionDigestGenerationMode,
    pub window_start_at: String,
    pub window_end_at: String,
    pub source_item_count: u32,
    pub cited_item_count: u32,
    pub excluded_private_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error_message: Option<String>,
    pub started_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub finished_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub duration_ms: Option<u32>,
}

/// Safe public view of one scheduled AI subscription digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDigestDto {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub scope_kind: SubscriptionDigestScopeKind,
    pub scope_subscription_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub scope_value: Option<String>,
    pub cadence: SubscriptionDigestCadence,
    pub schedule_hour: u8,
    pub schedule_minute: u8,
    pub schedule_weekday: u8,
    pub tz_offset_minutes: i32,
    pub max_source_items: u32,
    pub skip_when_empty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub custom_prompt: Option<String>,
    pub security_level: SecurityLevel,
    pub cloud_policy: CloudPolicy,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub output_category: Option<String>,
    pub output_tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_window_end_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_run_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_digest_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub latest_run: Option<SubscriptionDigestRunDto>,
    pub created_at: String,
    pub updated_at: String,
}

/// Input accepted by `create_subscription_digest`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CreateSubscriptionDigestInput {
    pub name: String,
    pub scope_kind: SubscriptionDigestScopeKind,
    #[serde(default)]
    pub scope_subscription_ids: Vec<String>,
    #[serde(default)]
    #[ts(optional)]
    pub scope_value: Option<String>,
    pub cadence: SubscriptionDigestCadence,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_hour: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_minute: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_weekday: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub tz_offset_minutes: Option<i32>,
    #[serde(default)]
    #[ts(optional)]
    pub max_source_items: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub skip_when_empty: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub custom_prompt: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default)]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default)]
    #[ts(optional)]
    pub output_category: Option<String>,
    #[serde(default)]
    pub output_tags: Vec<String>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub run_immediately: Option<bool>,
}

/// Partial update payload accepted by `update_subscription_digest`.
#[derive(Debug, Clone, Default, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct UpdateSubscriptionDigestInput {
    pub id: String,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub scope_kind: Option<SubscriptionDigestScopeKind>,
    #[serde(default)]
    #[ts(optional)]
    pub scope_subscription_ids: Option<Vec<String>>,
    #[serde(default)]
    #[ts(optional)]
    pub scope_value: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_scope_value: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub cadence: Option<SubscriptionDigestCadence>,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_hour: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_minute: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub schedule_weekday: Option<u8>,
    #[serde(default)]
    #[ts(optional)]
    pub tz_offset_minutes: Option<i32>,
    #[serde(default)]
    #[ts(optional)]
    pub max_source_items: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub skip_when_empty: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub custom_prompt: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_custom_prompt: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub security_level: Option<SecurityLevel>,
    #[serde(default)]
    #[ts(optional)]
    pub cloud_policy: Option<CloudPolicy>,
    #[serde(default)]
    #[ts(optional)]
    pub output_category: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub clear_output_category: Option<bool>,
    #[serde(default)]
    #[ts(optional)]
    pub output_tags: Option<Vec<String>>,
}

/// Request accepted by `delete_subscription_digest`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSubscriptionDigestInput {
    pub id: String,
    #[serde(default)]
    pub delete_generated_items: bool,
}

/// Outcome returned by `delete_subscription_digest`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DeleteSubscriptionDigestResult {
    pub id: String,
    pub deleted_digest_items: u32,
}

/// Request accepted by `run_subscription_digest_now`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RunSubscriptionDigestInput {
    pub digest_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub lookback_hours: Option<u32>,
}

/// Immediate outcome returned by `run_subscription_digest_now`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionDigestRunResult {
    pub digest: SubscriptionDigestDto,
    pub run: SubscriptionDigestRunDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub digest_item_id: Option<String>,
    pub enqueued_jobs: u32,
}

/// Pagination request for `list_subscription_digest_runs`.
#[derive(Debug, Clone, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ListSubscriptionDigestRunsInput {
    pub digest_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub limit: Option<u32>,
    #[serde(default)]
    #[ts(optional)]
    pub offset: Option<u32>,
}
