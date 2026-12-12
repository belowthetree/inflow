//! Value objects shared by the retrieval channels.
//!
//! Both the full-text channel and the vector channel return *chunk-level* hits:
//! answers need `chunk_id` and a source locator, which the document-level
//! [`SearchResult`](crate::models::SearchResult) cannot provide. Filters are
//! expressed once here so every channel applies exactly the same visibility and
//! metadata constraints.

use chrono::{DateTime, Utc};

use crate::enums::{CloudPolicy, ItemType, SecurityLevel};
use crate::error::{IwError, Result};
use crate::ids::{ChunkId, DocumentId, ItemId};
use crate::limits::{MAX_FILTER_CATEGORY_LENGTH, MAX_FILTER_TAGS, MAX_FILTER_TAG_LENGTH};

fn clean_category(value: Option<&str>) -> Result<Option<String>> {
    match value {
        None => Ok(None),
        Some(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            if trimmed.chars().count() > MAX_FILTER_CATEGORY_LENGTH {
                return Err(IwError::validation(
                    "category",
                    format!("category must be at most {MAX_FILTER_CATEGORY_LENGTH} characters"),
                ));
            }
            Ok(Some(trimmed.to_owned()))
        }
    }
}

fn clean_tags(tags: Option<&[String]>) -> Result<Vec<String>> {
    let Some(tags) = tags else {
        return Ok(Vec::new());
    };
    let mut cleaned: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for tag in tags {
        let label = tag.trim();
        if label.is_empty() {
            continue;
        }
        if label.chars().count() > MAX_FILTER_TAG_LENGTH {
            return Err(IwError::validation(
                "tags",
                format!("each tag must be at most {MAX_FILTER_TAG_LENGTH} characters"),
            ));
        }
        let key = label.to_lowercase();
        if !seen.insert(key) {
            continue;
        }
        cleaned.push(label.to_owned());
    }
    if cleaned.len() > MAX_FILTER_TAGS {
        return Err(IwError::validation(
            "tags",
            format!("at most {MAX_FILTER_TAGS} tags may be filtered"),
        ));
    }
    Ok(cleaned)
}

/// Metadata and visibility constraints applied before scoring.
///
/// `security_level = secret` is rejected: secret items never enter retrieval or
/// model context, and a caller must not be able to opt them in. Build one with
/// [`SearchFilters::builder`]; an empty filter ([`SearchFilters::none`]) matches
/// every visible item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchFilters {
    item_type: Option<ItemType>,
    category: Option<String>,
    tags: Vec<String>,
    updated_after: Option<DateTime<Utc>>,
    updated_before: Option<DateTime<Utc>>,
    security_level: Option<SecurityLevel>,
}

impl SearchFilters {
    /// A filter that matches every visible item.
    #[must_use]
    pub fn none() -> Self {
        Self::default()
    }

    /// Start building a filter.
    #[must_use]
    pub fn builder() -> SearchFiltersBuilder {
        SearchFiltersBuilder::default()
    }

    /// Whether the filter constrains anything at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.item_type.is_none()
            && self.category.is_none()
            && self.tags.is_empty()
            && self.updated_after.is_none()
            && self.updated_before.is_none()
            && self.security_level.is_none()
    }

    /// Restrict by item type.
    pub fn item_type(&self) -> Option<ItemType> {
        self.item_type
    }

    /// Restrict by exact category.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// Restrict by tags (the item must carry all of them).
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Inclusive lower bound on `updated_at`.
    pub fn updated_after(&self) -> Option<DateTime<Utc>> {
        self.updated_after
    }

    /// Inclusive upper bound on `updated_at`.
    pub fn updated_before(&self) -> Option<DateTime<Utc>> {
        self.updated_before
    }

    /// Restrict by security level (`normal` or `private`; `secret` is rejected).
    pub fn security_level(&self) -> Option<SecurityLevel> {
        self.security_level
    }
}

/// Builder for [`SearchFilters`]; every setter validates before storing.
#[derive(Debug, Clone, Default)]
pub struct SearchFiltersBuilder {
    filters: SearchFilters,
}

impl SearchFiltersBuilder {
    /// Restrict by item type.
    #[must_use]
    pub fn item_type(mut self, value: ItemType) -> Self {
        self.filters.item_type = Some(value);
        self
    }

    /// Restrict by category (trimmed, bounded, blank becomes unset).
    pub fn category(mut self, value: Option<&str>) -> Result<Self> {
        self.filters.category = clean_category(value)?;
        Ok(self)
    }

    /// Restrict by tags (bounded, deduplicated case-insensitively).
    pub fn tags(mut self, value: &[String]) -> Result<Self> {
        self.filters.tags = clean_tags(Some(value))?;
        Ok(self)
    }

    /// Inclusive lower bound on `updated_at`.
    #[must_use]
    pub fn updated_after(mut self, value: DateTime<Utc>) -> Self {
        self.filters.updated_after = Some(value);
        self
    }

    /// Inclusive upper bound on `updated_at`.
    #[must_use]
    pub fn updated_before(mut self, value: DateTime<Utc>) -> Self {
        self.filters.updated_before = Some(value);
        self
    }

    /// Restrict by security level; `secret` is rejected.
    pub fn security_level(mut self, value: SecurityLevel) -> Result<Self> {
        if value == SecurityLevel::Secret {
            return Err(IwError::validation(
                "security_level",
                "secret items are not available to retrieval",
            ));
        }
        self.filters.security_level = Some(value);
        Ok(self)
    }

    /// Finish the filter, checking the time window.
    pub fn build(self) -> Result<SearchFilters> {
        if let (Some(after), Some(before)) =
            (self.filters.updated_after, self.filters.updated_before)
        {
            if before < after {
                return Err(IwError::validation(
                    "updated_before",
                    "updated_before must not be earlier than updated_after",
                ));
            }
        }
        Ok(self.filters)
    }
}

/// One chunk matched by the full-text channel.
#[derive(Debug, Clone, PartialEq)]
pub struct ChunkSearchHit {
    chunk_id: ChunkId,
    item_id: ItemId,
    document_id: DocumentId,
    title: String,
    primary_type: ItemType,
    category: Option<String>,
    tags: Vec<String>,
    content: String,
    snippet: String,
    updated_at: DateTime<Utc>,
    source_locator: Option<String>,
    cloud_policy: CloudPolicy,
    security_level: SecurityLevel,
    bm25_rank: f64,
}

impl ChunkSearchHit {
    /// Build one chunk-level full-text hit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chunk_id: ChunkId,
        item_id: ItemId,
        document_id: DocumentId,
        title: &str,
        primary_type: ItemType,
        category: Option<&str>,
        tags: Vec<String>,
        content: &str,
        snippet: &str,
        updated_at: DateTime<Utc>,
        source_locator: Option<&str>,
        cloud_policy: CloudPolicy,
        security_level: SecurityLevel,
        bm25_rank: f64,
    ) -> Self {
        Self {
            chunk_id,
            item_id,
            document_id,
            title: title.to_owned(),
            primary_type,
            category: category.map(str::to_owned),
            tags,
            content: content.to_owned(),
            snippet: snippet.to_owned(),
            updated_at,
            source_locator: source_locator.map(str::to_owned),
            cloud_policy,
            security_level,
            bm25_rank,
        }
    }

    /// The matched chunk.
    pub fn chunk_id(&self) -> ChunkId {
        self.chunk_id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The document the chunk belongs to.
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// Item title at query time.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Item type at query time.
    pub fn primary_type(&self) -> ItemType {
        self.primary_type
    }

    /// Item category at query time.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// Item tags at query time.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Full chunk text.
    pub fn content(&self) -> &str {
        &self.content
    }

    /// Highlighted excerpt around the match.
    pub fn snippet(&self) -> &str {
        &self.snippet
    }

    /// When the item was last updated.
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Locator inside the source document (page, sheet, timestamp).
    pub fn source_locator(&self) -> Option<&str> {
        self.source_locator.as_deref()
    }

    /// Whether the content may be sent to a cloud model.
    pub fn cloud_policy(&self) -> CloudPolicy {
        self.cloud_policy
    }

    /// Data classification of the owning item.
    pub fn security_level(&self) -> SecurityLevel {
        self.security_level
    }

    /// BM25 rank as reported by FTS5 (lower is better; `0.0` on the LIKE path).
    pub fn bm25_rank(&self) -> f64 {
        self.bm25_rank
    }
}

/// One chunk matched by the vector channel (cosine similarity).
#[derive(Debug, Clone, PartialEq)]
pub struct VectorHit {
    chunk_id: ChunkId,
    item_id: ItemId,
    document_id: DocumentId,
    title: String,
    primary_type: ItemType,
    category: Option<String>,
    tags: Vec<String>,
    content: String,
    updated_at: DateTime<Utc>,
    source_locator: Option<String>,
    cloud_policy: CloudPolicy,
    security_level: SecurityLevel,
    similarity: f64,
}

impl VectorHit {
    /// Build one chunk-level vector hit.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        chunk_id: ChunkId,
        item_id: ItemId,
        document_id: DocumentId,
        title: &str,
        primary_type: ItemType,
        category: Option<&str>,
        tags: Vec<String>,
        content: &str,
        updated_at: DateTime<Utc>,
        source_locator: Option<&str>,
        cloud_policy: CloudPolicy,
        security_level: SecurityLevel,
        similarity: f64,
    ) -> Self {
        Self {
            chunk_id,
            item_id,
            document_id,
            title: title.to_owned(),
            primary_type,
            category: category.map(str::to_owned),
            tags,
            content: content.to_owned(),
            updated_at,
            source_locator: source_locator.map(str::to_owned),
            cloud_policy,
            security_level,
            similarity,
        }
    }

    /// The matched chunk.
    pub fn chunk_id(&self) -> ChunkId {
        self.chunk_id
    }

    /// The owning item.
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    /// The document the chunk belongs to.
    pub fn document_id(&self) -> DocumentId {
        self.document_id
    }

    /// Item title at query time.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// Item type at query time.
    pub fn primary_type(&self) -> ItemType {
        self.primary_type
    }

    /// Item category at query time.
    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }

    /// Item tags at query time.
    pub fn tags(&self) -> &[String] {
        &self.tags
    }

    /// Full chunk text.
    pub fn content(&self) -> &str {
        &self.content
    }

    /// When the item was last updated.
    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }

    /// Locator inside the source document (page, sheet, timestamp).
    pub fn source_locator(&self) -> Option<&str> {
        self.source_locator.as_deref()
    }

    /// Whether the content may be sent to a cloud model.
    pub fn cloud_policy(&self) -> CloudPolicy {
        self.cloud_policy
    }

    /// Data classification of the owning item.
    pub fn security_level(&self) -> SecurityLevel {
        self.security_level
    }

    /// Cosine similarity in `[-1, 1]`; higher is better.
    pub fn similarity(&self) -> f64 {
        self.similarity
    }
}
