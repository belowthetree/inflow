//! Immutable domain entities shared by storage, services and the CLI.
//!
//! These mirror `src/infoworld/domain/models.py` one-to-one: ids are typed
//! UUID newtypes, timestamps are UTC, and every constructor validates and
//! normalises its input so a repository cannot persist a structurally invalid
//! row by accident.
//!
//! Fields are private with getters (instead of Python's frozen dataclass with
//! public attributes) so the validated constructors are the only way in. The
//! `with_*` builders keep construction readable without a separate builder type.

use chrono::{DateTime, Utc};
use serde_json::{Map, Value};

use crate::enums::{
    ActorKind, CloudPolicy, ItemFormat, ItemType, SecurityLevel, SourceKind, StorageMode,
};
use crate::error::{IwError, Result};
use crate::ids::{AssetId, ChunkId, DocumentId, ItemId, RevisionId, SourceId};
use crate::validate::{
    normalize_category, normalize_format, normalize_mime_type, normalize_object_key,
    normalize_sha256, normalize_sha256_field, normalize_tags, normalize_title, utc_now,
};

/// A JSON object used for free-form metadata and revision patches.
pub type JsonMap = Map<String, Value>;

fn positive(value: u32, field: &str) -> Result<u32> {
    if value < 1 {
        return Err(IwError::validation(
            field,
            format!("{field} must be a positive integer"),
        ));
    }
    Ok(value)
}

fn optional_text(value: Option<&str>) -> Option<String> {
    match value {
        None => None,
        Some(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            }
        }
    }
}

fn non_empty_text(value: &str, field: &str) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(IwError::validation(
            field,
            format!("{field} must be non-empty text"),
        ));
    }
    Ok(trimmed.to_owned())
}

/// An information item: the stable identity shared by every view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    id: ItemId,
    title: String,
    primary_type: ItemType,
    security_level: SecurityLevel,
    cloud_policy: CloudPolicy,
    current_revision: u32,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    summary: Option<String>,
    deleted_at: Option<DateTime<Utc>>,
    category: Option<String>,
    tags: Vec<String>,
    format: Option<ItemFormat>,
}

impl Item {
    /// Create an item with the legacy defaults (`note`, `normal`, `local_only`, revision 1).
    pub fn new(id: ItemId, title: &str) -> Result<Self> {
        let now = utc_now();
        Ok(Self {
            id,
            title: normalize_title(title)?,
            primary_type: ItemType::Note,
            security_level: SecurityLevel::Normal,
            cloud_policy: CloudPolicy::LocalOnly,
            current_revision: 1,
            created_at: now,
            updated_at: now,
            summary: None,
            deleted_at: None,
            category: None,
            tags: Vec::new(),
            format: None,
        })
    }

    /// Create an item from fully-specified parts (used by repositories when
    /// reading rows and by callers that already know every field).
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: ItemId,
        title: &str,
        primary_type: ItemType,
        security_level: SecurityLevel,
        cloud_policy: CloudPolicy,
        current_revision: u32,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
        summary: Option<&str>,
        deleted_at: Option<DateTime<Utc>>,
        category: Option<&str>,
        tags: &[String],
        format: Option<&str>,
    ) -> Result<Self> {
        if updated_at < created_at {
            return Err(IwError::validation(
                "updated_at",
                "updated_at must not be earlier than created_at",
            ));
        }
        Ok(Self {
            id,
            title: normalize_title(title)?,
            primary_type,
            security_level,
            cloud_policy,
            current_revision: positive(current_revision, "current_revision")?,
            created_at,
            updated_at,
            summary: optional_text(summary),
            deleted_at,
            category: normalize_category(category)?,
            tags: normalize_tags(Some(tags))?,
            format: normalize_format(format)?,
        })
    }

    /// The item id.
    pub fn id(&self) -> ItemId {
        self.id
    }

    /// The display title (whitespace-collapsed, non-empty).
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The semantic type used by retrieval filters.
    pub fn primary_type(&self) -> ItemType {
        self.primary_type
    }

    /// Data classification.
    pub fn security_level(&self) -> SecurityLevel {
        self.security_level
    }

    /// Whether content may leave the machine.
    pub fn cloud_policy(&self) -> CloudPolicy {
        self.cloud_policy
    }

    /// Monotonic revision number, starting at 1.
    pub fn current_revision(&self) -> u32 {
        self.current_revision
    }

    /// Creation timestamp (UTC).
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Last update timestamp (UTC), never earlier than `created_at`.
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Optional short summary.
    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    /// Soft-delete marker; soft-deleted items are invisible to search.
    pub fn deleted_at(&self) -> Option<DateTime<Utc>> {
        self.deleted_at
    }

    /// Optional display category.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// Display tags, deduplicated case-insensitively, original spelling kept.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Intrinsic content format, when known.
    pub fn format(&self) -> Option<ItemFormat> {
        self.format
    }

    /// Set the semantic type.
    #[must_use]
    pub fn with_primary_type(mut self, value: ItemType) -> Self {
        self.primary_type = value;
        self
    }

    /// Set the security level.
    #[must_use]
    pub fn with_security_level(mut self, value: SecurityLevel) -> Self {
        self.security_level = value;
        self
    }

    /// Set the cloud policy.
    #[must_use]
    pub fn with_cloud_policy(mut self, value: CloudPolicy) -> Self {
        self.cloud_policy = value;
        self
    }

    /// Set the revision number; must be at least 1.
    pub fn with_current_revision(mut self, value: u32) -> Result<Self> {
        self.current_revision = positive(value, "current_revision")?;
        Ok(self)
    }

    /// Set both timestamps, validating their order.
    pub fn with_timestamps(
        mut self,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Result<Self> {
        if updated_at < created_at {
            return Err(IwError::validation(
                "updated_at",
                "updated_at must not be earlier than created_at",
            ));
        }
        self.created_at = created_at;
        self.updated_at = updated_at;
        Ok(self)
    }

    /// Set or clear the summary.
    #[must_use]
    pub fn with_summary(mut self, value: Option<&str>) -> Self {
        self.summary = optional_text(value);
        self
    }

    /// Set or clear the soft-delete marker.
    #[must_use]
    pub fn with_deleted_at(mut self, value: Option<DateTime<Utc>>) -> Self {
        self.deleted_at = value;
        self
    }

    /// Set or clear the display category.
    pub fn with_category(mut self, value: Option<&str>) -> Result<Self> {
        self.category = normalize_category(value)?;
        Ok(self)
    }

    /// Replace the display tags.
    pub fn with_tags(mut self, value: &[String]) -> Result<Self> {
        self.tags = normalize_tags(Some(value))?;
        Ok(self)
    }

    /// Set or clear the intrinsic format.
    pub fn with_format(mut self, value: Option<&str>) -> Result<Self> {
        self.format = normalize_format(value)?;
        Ok(self)
    }
}

/// Where an item came from: inline text, a file path, or a URL.
#[derive(Debug, Clone, PartialEq)]
pub struct Source {
    id: SourceId,
    item_id: ItemId,
    kind: SourceKind,
    uri: String,
    captured_at: DateTime<Utc>,
    source_app: Option<String>,
    metadata: JsonMap,
}

impl Source {
    /// Create a source with no app metadata.
    pub fn new(id: SourceId, item_id: ItemId, kind: SourceKind, uri: &str) -> Result<Self> {
        Ok(Self {
            id,
            item_id,
            kind,
            uri: non_empty_text(uri, "uri")?,
            captured_at: utc_now(),
            source_app: None,
            metadata: JsonMap::new(),
        })
    }

    /// Create a source from fully-specified parts.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: SourceId,
        item_id: ItemId,
        kind: SourceKind,
        uri: &str,
        captured_at: DateTime<Utc>,
        source_app: Option<&str>,
        metadata: JsonMap,
    ) -> Result<Self> {
        Ok(Self {
            id,
            item_id,
            kind,
            uri: non_empty_text(uri, "uri")?,
            captured_at,
            source_app: optional_text(source_app),
            metadata,
        })
    }

    /// The source id.
    pub fn id(&self) -> SourceId {
        self.id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// Where the bytes came from.
    pub fn kind(&self) -> SourceKind {
        self.kind
    }

    /// The path, URL or inline marker.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Capture timestamp (UTC).
    pub fn captured_at(&self) -> DateTime<Utc> {
        self.captured_at
    }

    /// Which application produced the capture, when known.
    pub fn source_app(&self) -> Option<&str> {
        self.source_app.as_deref()
    }

    /// Extra capture metadata (JSON object).
    pub fn metadata(&self) -> &JsonMap {
        &self.metadata
    }

    /// Set the capture timestamp.
    #[must_use]
    pub fn with_captured_at(mut self, value: DateTime<Utc>) -> Self {
        self.captured_at = value;
        self
    }

    /// Set the producing application.
    #[must_use]
    pub fn with_source_app(mut self, value: Option<&str>) -> Self {
        self.source_app = optional_text(value);
        self
    }

    /// Replace the metadata object.
    #[must_use]
    pub fn with_metadata(mut self, value: JsonMap) -> Self {
        self.metadata = value;
        self
    }
}

/// The original bytes of an item: managed in the object store or referenced.
///
/// `managed` assets carry an `object_key` (content-addressed bytes); `reference`
/// assets keep only hash/metadata, with the live path stored on the [`Source`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    id: AssetId,
    item_id: ItemId,
    storage_mode: StorageMode,
    original_name: String,
    mime_type: String,
    size_bytes: u64,
    sha256: String,
    created_at: DateTime<Utc>,
    object_key: Option<String>,
}

impl Asset {
    /// Create an asset from fully-specified parts, enforcing the storage-mode rules.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: AssetId,
        item_id: ItemId,
        storage_mode: StorageMode,
        original_name: &str,
        mime_type: &str,
        size_bytes: u64,
        sha256: &str,
        created_at: DateTime<Utc>,
        object_key: Option<&str>,
    ) -> Result<Self> {
        let mime = non_empty_text(mime_type, "mime_type")?;
        let mime = normalize_mime_type(Some(&mime), &mime)?;
        let sha256 = normalize_sha256(sha256)?;
        let object_key = match object_key {
            Some(key) => Some(normalize_object_key(key)?),
            None => None,
        };
        match (storage_mode, object_key.as_deref()) {
            (StorageMode::Managed, None) => {
                return Err(IwError::validation(
                    "object_key",
                    "managed assets require an object_key",
                ))
            }
            (StorageMode::Reference, Some(_)) => {
                return Err(IwError::validation(
                    "object_key",
                    "reference assets must not have an object_key",
                ))
            }
            _ => {}
        }
        if let Some(key) = object_key.as_deref() {
            if !key.ends_with(&sha256) {
                return Err(IwError::validation(
                    "object_key",
                    "object_key must end with the asset sha256",
                ));
            }
        }
        Ok(Self {
            id,
            item_id,
            storage_mode,
            original_name: non_empty_text(original_name, "original_name")?,
            mime_type: mime,
            size_bytes,
            sha256,
            created_at,
            object_key,
        })
    }

    /// The asset id.
    pub fn id(&self) -> AssetId {
        self.id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// How the original bytes are retained.
    pub fn storage_mode(&self) -> StorageMode {
        self.storage_mode
    }

    /// The original file name.
    pub fn original_name(&self) -> &str {
        &self.original_name
    }

    /// Normalised MIME type.
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }

    /// Size in bytes.
    pub fn size_bytes(&self) -> u64 {
        self.size_bytes
    }

    /// Lower-case SHA-256 hex digest of the bytes.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Creation timestamp (UTC).
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Content-addressed object key (`ab/cd/<sha256>`) for managed assets.
    pub fn object_key(&self) -> Option<&str> {
        self.object_key.as_deref()
    }
}

/// One revision of canonical, searchable text derived from an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    id: DocumentId,
    item_id: ItemId,
    revision: u32,
    canonical_text: String,
    parser_id: String,
    parser_version: String,
    content_hash: String,
    created_at: DateTime<Utc>,
    source_locator: Option<String>,
}

impl Document {
    /// Create a document from fully-specified parts.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: DocumentId,
        item_id: ItemId,
        revision: u32,
        canonical_text: &str,
        parser_id: &str,
        parser_version: &str,
        content_hash: &str,
        created_at: DateTime<Utc>,
        source_locator: Option<&str>,
    ) -> Result<Self> {
        Ok(Self {
            id,
            item_id,
            revision: positive(revision, "revision")?,
            canonical_text: canonical_text.to_owned(),
            parser_id: non_empty_text(parser_id, "parser_id")?,
            parser_version: non_empty_text(parser_version, "parser_version")?,
            content_hash: normalize_sha256_field(content_hash, "content_hash")?,
            created_at,
            source_locator: optional_text(source_locator),
        })
    }

    /// The document id.
    pub fn id(&self) -> DocumentId {
        self.id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The item revision this text belongs to.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// Parsed, canonical text (may be empty for an empty-but-valid document).
    pub fn canonical_text(&self) -> &str {
        &self.canonical_text
    }

    /// Parser that produced this text.
    pub fn parser_id(&self) -> &str {
        &self.parser_id
    }

    /// Parser version, so a parser upgrade can trigger re-parsing.
    pub fn parser_version(&self) -> &str {
        &self.parser_version
    }

    /// SHA-256 of the canonical text.
    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    /// Creation timestamp (UTC).
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Where inside the source this text came from, when meaningful.
    pub fn source_locator(&self) -> Option<&str> {
        self.source_locator.as_deref()
    }
}

/// An immutable revision marker recording who changed an item and how.
#[derive(Debug, Clone, PartialEq)]
pub struct Revision {
    id: RevisionId,
    item_id: ItemId,
    revision: u32,
    patch: JsonMap,
    actor: ActorKind,
    created_at: DateTime<Utc>,
}

impl Revision {
    /// Create a revision from fully-specified parts.
    pub fn from_parts(
        id: RevisionId,
        item_id: ItemId,
        revision: u32,
        patch: JsonMap,
        actor: ActorKind,
        created_at: DateTime<Utc>,
    ) -> Result<Self> {
        Ok(Self {
            id,
            item_id,
            revision: positive(revision, "revision")?,
            patch,
            actor,
            created_at,
        })
    }

    /// The revision id.
    pub fn id(&self) -> RevisionId {
        self.id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The revision number (matches the item's counter at the time).
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// The change payload.
    pub fn patch(&self) -> &JsonMap {
        &self.patch
    }

    /// Who made the change.
    pub fn actor(&self) -> ActorKind {
        self.actor
    }

    /// Creation timestamp (UTC).
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }
}

/// A searchable span of one document revision inside an index generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentChunk {
    id: ChunkId,
    document_id: DocumentId,
    item_id: ItemId,
    revision: u32,
    generation: i64,
    ordinal: u32,
    content: String,
    content_hash: String,
    char_start: u32,
    char_end: u32,
    chunker_version: String,
    created_at: DateTime<Utc>,
    heading: Option<String>,
}

impl DocumentChunk {
    /// Create a chunk from fully-specified parts.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        id: ChunkId,
        document_id: DocumentId,
        item_id: ItemId,
        revision: u32,
        generation: i64,
        ordinal: u32,
        content: &str,
        content_hash: &str,
        char_start: u32,
        char_end: u32,
        chunker_version: &str,
        created_at: DateTime<Utc>,
        heading: Option<&str>,
    ) -> Result<Self> {
        if content.trim().is_empty() {
            return Err(IwError::validation(
                "content",
                "content must be non-empty text",
            ));
        }
        if char_end < char_start {
            return Err(IwError::validation(
                "char_end",
                "char_end must not be earlier than char_start",
            ));
        }
        if generation < 1 {
            return Err(IwError::validation(
                "generation",
                "generation must be a positive integer",
            ));
        }
        Ok(Self {
            id,
            document_id,
            item_id,
            revision: positive(revision, "revision")?,
            generation,
            ordinal,
            content: content.to_owned(),
            content_hash: normalize_sha256_field(content_hash, "content_hash")?,
            char_start,
            char_end,
            chunker_version: non_empty_text(chunker_version, "chunker_version")?,
            created_at,
            heading: optional_text(heading),
        })
    }

    /// The chunk id.
    pub fn id(&self) -> ChunkId {
        self.id
    }

    /// The document this chunk belongs to.
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The item revision this chunk was built from.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// The index generation this chunk belongs to.
    pub fn generation(&self) -> i64 {
        self.generation
    }

    /// Position of this chunk inside the document.
    pub fn ordinal(&self) -> u32 {
        self.ordinal
    }

    /// The chunk text.
    pub fn content(&self) -> &str {
        &self.content
    }

    /// SHA-256 of the chunk text.
    pub fn content_hash(&self) -> &str {
        &self.content_hash
    }

    /// Start offset in the canonical text (characters).
    pub fn char_start(&self) -> u32 {
        self.char_start
    }

    /// End offset in the canonical text (characters, exclusive).
    pub fn char_end(&self) -> u32 {
        self.char_end
    }

    /// Chunker version that produced this chunk.
    pub fn chunker_version(&self) -> &str {
        &self.chunker_version
    }

    /// Creation timestamp (UTC).
    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    /// Nearest heading above this chunk, when known.
    pub fn heading(&self) -> Option<&str> {
        self.heading.as_deref()
    }
}

/// An item together with every related record.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemDetail {
    item: Item,
    sources: Vec<Source>,
    assets: Vec<Asset>,
    documents: Vec<Document>,
    revisions: Vec<Revision>,
}

impl ItemDetail {
    /// Build a detail from an item and its related rows.
    #[must_use]
    pub fn new(
        item: Item,
        sources: Vec<Source>,
        assets: Vec<Asset>,
        documents: Vec<Document>,
        revisions: Vec<Revision>,
    ) -> Self {
        Self {
            item,
            sources,
            assets,
            documents,
            revisions,
        }
    }

    /// The item itself.
    pub fn item(&self) -> &Item {
        &self.item
    }

    /// All capture sources.
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// All assets (original bytes).
    pub fn assets(&self) -> &[Asset] {
        &self.assets
    }

    /// All parsed documents, one per revision that was parsed.
    pub fn documents(&self) -> &[Document] {
        &self.documents
    }

    /// All revision markers.
    pub fn revisions(&self) -> &[Revision] {
        &self.revisions
    }

    /// The highest-revision document, if any.
    pub fn latest_document(&self) -> Option<&Document> {
        self.documents
            .iter()
            .max_by_key(|document| document.revision())
    }
}

/// A single document-level full-text hit, ranked with higher scores first.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchResult {
    item_id: ItemId,
    document_id: DocumentId,
    title: String,
    snippet: String,
    score: f64,
    primary_type: ItemType,
    updated_at: DateTime<Utc>,
}

impl SearchResult {
    /// Build a search hit.
    pub fn new(
        item_id: ItemId,
        document_id: DocumentId,
        title: &str,
        snippet: &str,
        score: f64,
        primary_type: ItemType,
        updated_at: DateTime<Utc>,
    ) -> Result<Self> {
        if !score.is_finite() {
            return Err(IwError::validation("score", "score must be finite"));
        }
        Ok(Self {
            item_id,
            document_id,
            title: non_empty_text(title, "title")?,
            snippet: snippet.to_owned(),
            score,
            primary_type,
            updated_at,
        })
    }

    /// The matched item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The matched document.
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// Item title at query time.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Highlighted excerpt.
    pub fn snippet(&self) -> &str {
        &self.snippet
    }

    /// Ranking score (higher is better).
    pub fn score(&self) -> f64 {
        self.score
    }

    /// Item type at query time.
    pub fn primary_type(&self) -> ItemType {
        self.primary_type
    }

    /// When the item was last updated.
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}
