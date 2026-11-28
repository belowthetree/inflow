//! The M1.5 use-case facade: text capture, aggregate list, search and detail.
//!
//! [`IwCore`] owns the resolved data directory, the single [`Db`] handle of the
//! application and the text chunker. UI callers never receive a repository or a
//! connection (plan §9, invariant 16); every persistence step goes through
//! `iw-storage`.
//!
//! ## Startup order (frozen)
//!
//! [`IwCore::open`] resolves the data directory, **prepares** it (which includes
//! the DACL gate), opens the database and only then brings the structured index
//! up to date. A directory that cannot be restricted fails before any row is
//! written, so a core that cannot keep its data private never starts.
//!
//! ## One transaction per capture
//!
//! `capture_text` writes the item, its source, the document (including
//! `documents_fts`), the active-generation chunks (including `chunks_fts`) and
//! the first revision in a **single** [`Db::write`] transaction, using
//! [`iw_storage::index::index_document_in_transaction`]. There is deliberately
//! no second transaction and no post-commit indexing step, so a failure at any
//! step leaves no item behind.
//!
//! ## Reads are aggregate, never N+1
//!
//! `list` and `search` read their children with the batched
//! `*_for_items` queries of `iw-storage` inside one WAL snapshot; `search` first
//! deduplicates the ranked chunk hits by item while keeping the ranking order.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use sha2::{Digest, Sha256};

use iw_domain::enums::{ActorKind, CloudPolicy, ItemType, SecurityLevel, SourceKind, StorageMode};
use iw_domain::ids::{DocumentId, ItemId, RevisionId, SourceId};
use iw_domain::limits;
use iw_domain::models::{Document, Item, ItemDetail, JsonMap, Revision, Source};
use iw_domain::retrieval::SearchFilters;
use iw_domain::validate::{derive_title, normalize_title, utc_now};
use iw_domain::{IwError, Result};
use iw_storage::db::Db;
use iw_storage::index;
use iw_storage::paths::{prepare_data_dir, resolve_data_dir, DataPaths};
use iw_storage::repositories::{self, ListQuery};
use iw_storage::search::{search_chunks, tokenize_search_query};
use serde_json::Value;

use crate::dto::{CaptureTextInput, CaptureTextResult, ItemSource, LibraryItem};
use crate::text::{classify_text, TextChunker};

/// Largest page [`IwCore::list`] accepts (the legacy `list_details` maximum).
const MAX_LIST_LIMIT: u32 = 200;

/// Largest page [`IwCore::search`] accepts (the legacy `search_details` maximum).
const MAX_SEARCH_LIMIT: u32 = 100;

/// How many ranked candidates are read before de-duplicating items.
///
/// One item can contribute several matching chunks, so cutting the raw hits to
/// `limit` would let a single item fill the whole page. The legacy
/// `_search_fts`/`_search_like` read `min(limit * 4, 400)` candidates and only
/// then collapsed documents; this keeps that behaviour (plan §9.6).
const MAX_SEARCH_CANDIDATES: u32 = 400;

/// Title used when a text has no meaningful first line.
const UNTITLED_NOTE: &str = "Untitled note";

/// Parser id recorded on every `core.text` document.
const PARSER_ID: &str = "core.text";

/// Parser version recorded on every `core.text` document.
const PARSER_VERSION: &str = "1";

/// Source label the desktop shows for inline text.
const TEXT_SOURCE_LABEL: &str = "手动输入";

/// Source label the desktop shows when no source row exists.
const UNKNOWN_SOURCE_LABEL: &str = "未知来源";

/// File source label when neither the asset nor the path yields a name.
const FILE_SOURCE_LABEL: &str = "本地文件";

/// URL source label when the URI has no host.
const URL_SOURCE_LABEL: &str = "网页链接";

/// The M1.5 use-case facade over `iw-storage`.
///
/// The fields stay private: the only way to change data is through the use-case
/// methods below, so no caller can hold a connection or escape a transaction.
pub struct IwCore {
    paths: DataPaths,
    db: Db,
    chunker: TextChunker,
}

impl IwCore {
    /// Open (creating if needed) the library below the resolved data directory.
    ///
    /// The order is fixed: `resolve_data_dir` → `prepare_data_dir` (directory
    /// layout plus DACL gate) → `Db::open` → `index::ensure_current`. The ACL
    /// gate therefore runs before the database is opened for writing.
    ///
    /// # Errors
    ///
    /// `data_directory_error` / `runtime_acl_error` from the path layer,
    /// `schema_error` / `storage_error` from SQLite, and chunker/storage failures
    /// from the initial index build.
    pub fn open(explicit_data_dir: Option<&Path>) -> Result<Self> {
        let resolution = resolve_data_dir(explicit_data_dir)?;
        let paths = prepare_data_dir(&resolution)?;
        let db = Db::open(paths.database())?;
        let chunker = TextChunker::new();
        index::ensure_current(&db, &chunker)?;
        Ok(Self { paths, db, chunker })
    }

    /// The resolved data directory this core reads and writes.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        self.paths.root()
    }

    /// Persist inline text as a note with exactly one document and one revision.
    ///
    /// The text is stored verbatim; an explicit title is normalised by the
    /// domain layer (an explicit empty title is rejected) and a missing title is
    /// derived from the first meaningful line. Classification is local and
    /// deterministic (`笔记`, `text`, keyword tags). `secret` is refused before
    /// anything is written, and the whole capture commits or rolls back as one
    /// transaction.
    ///
    /// # Errors
    ///
    /// `validation_error` for empty/oversized text or an invalid title,
    /// `secret_not_supported` for a `secret` security level, plus storage
    /// failures from the single write transaction.
    pub fn capture_text(&self, input: CaptureTextInput) -> Result<CaptureTextResult> {
        let CaptureTextInput {
            text,
            title,
            security_level,
        } = input;

        if text.trim().is_empty() {
            return Err(IwError::validation("text", "text must not be empty"));
        }
        if text.chars().count() > limits::MAX_TEXT_CHARS {
            return Err(IwError::validation(
                "text",
                format!("text must be at most {} characters", limits::MAX_TEXT_CHARS),
            )
            .with_detail("max_length", limits::MAX_TEXT_CHARS));
        }
        let title = match title {
            Some(title) => normalize_title(&title)?,
            None => derive_title(&text, UNTITLED_NOTE),
        };
        let security_level = security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be stored in the M1 main database",
            )
            .with_detail("field", "security_level"));
        }

        let classification = classify_text(&title, &text);
        let now = utc_now();
        let item_id = ItemId::new_v7();
        let content_hash = sha256_hex(&text);
        let document_id = DocumentId::new_v7();

        let item = Item::from_parts(
            item_id,
            &title,
            ItemType::Note,
            security_level,
            CloudPolicy::LocalOnly,
            1,
            now,
            now,
            None,
            None,
            Some(classification.category),
            &classification.tags,
            Some(classification.format.as_str()),
        )?;
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            SourceKind::Text,
            &format!("inline:{item_id}"),
            now,
            None,
            JsonMap::new(),
        )?;
        let document = Document::from_parts(
            document_id,
            item_id,
            1,
            &text,
            PARSER_ID,
            PARSER_VERSION,
            &content_hash,
            now,
            None,
        )?;
        let revision = Revision::from_parts(
            RevisionId::new_v7(),
            item_id,
            1,
            capture_patch(document_id, &content_hash, &title),
            ActorKind::User,
            now,
        )?;

        let chunker = &self.chunker;
        self.db.write(|transaction| {
            repositories::insert_item(transaction, &item)?;
            repositories::add_source(transaction, &source)?;
            repositories::add_document(transaction, &document, item.title())?;
            // The active generation is read in this same transaction, and the
            // chunks join the item/document/revision writes (plan §9.2, §9.4).
            let generation = index::active_generation(transaction)?;
            index::index_document_in_transaction(transaction, chunker, &document, generation)?;
            repositories::add_revision(transaction, &revision)?;
            Ok(())
        })?;

        let detail = ItemDetail::new(
            item,
            vec![source],
            Vec::new(),
            vec![document],
            vec![revision],
        );
        Ok(CaptureTextResult {
            item: library_item(&detail),
            job_id: None,
        })
    }

    /// List the newest `limit` items starting at `offset`, with their children.
    ///
    /// `limit` must be 1–200 and `offset` may be any value; the result is ordered
    /// `created_at DESC, id DESC`. Related rows are loaded in batches inside one
    /// snapshot, never one query per row.
    ///
    /// # Errors
    ///
    /// `validation_error` (`details["field"] = "limit"`) outside 1–200, plus
    /// storage failures.
    pub fn list(&self, limit: u32, offset: u32) -> Result<Vec<LibraryItem>> {
        let limit = checked_limit(limit, MAX_LIST_LIMIT)?;
        self.db.snapshot(|connection| {
            let items =
                repositories::list_items(connection, &ListQuery::new(limit).with_offset(offset))?;
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let ids: Vec<ItemId> = items.iter().map(Item::id).collect();
            // `item_details` batches the child tables and keeps the
            // `created_at DESC, id DESC` order of `list_items`.
            let details = repositories::item_details(connection, &ids, false)?;
            Ok(details.iter().map(library_item).collect())
        })
    }

    /// Search the structured index and return one entry per matching item.
    ///
    /// `limit` must be 1–100. The query is tokenised by the storage layer, so
    /// operators are literal words and an empty/punctuation-only query is
    /// `invalid_query`; terms shorter than three characters take the `LIKE` path
    /// (the trigram index cannot answer them — S6).
    ///
    /// Ranking happens **before** items are collapsed: the storage layer is
    /// asked for `min(limit * 4, 400)` ranked hits, the first occurrence of each
    /// item wins, and the page is cut to `limit` only afterwards. A single item
    /// with many matching chunks therefore cannot crowd the other items out of a
    /// page, and the result never exceeds `limit`. Related rows are loaded in
    /// batches, never one query per item.
    ///
    /// # Errors
    ///
    /// `invalid_query` for an unusable query, `validation_error`
    /// (`details["field"] = "limit"`) outside 1–100, plus storage failures.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<LibraryItem>> {
        // Tokenise first so an empty query is `invalid_query` even when `limit`
        // is also out of range, matching the legacy error precedence.
        let _tokens = tokenize_search_query(query)?;
        let limit = checked_limit(limit, MAX_SEARCH_LIMIT)?;
        let candidates = limit.saturating_mul(4).min(MAX_SEARCH_CANDIDATES);
        let page = usize::try_from(limit).unwrap_or(usize::MAX);

        self.db.snapshot(|connection| {
            let generation = index::active_generation(connection)?;
            let hits = search_chunks(
                connection,
                query,
                candidates,
                generation,
                &SearchFilters::none(),
            )?;
            let mut ordered: Vec<ItemId> = Vec::with_capacity(hits.len().min(page));
            let mut seen: HashSet<ItemId> = HashSet::with_capacity(hits.len());
            for hit in &hits {
                if ordered.len() >= page {
                    break;
                }
                if seen.insert(hit.item_id()) {
                    ordered.push(hit.item_id());
                }
            }
            if ordered.is_empty() {
                return Ok(Vec::new());
            }

            let details = repositories::item_details(connection, &ordered, false)?;
            let mut by_id: HashMap<ItemId, ItemDetail> = details
                .into_iter()
                .map(|detail| (detail.item().id(), detail))
                .collect();
            Ok(ordered
                .iter()
                .filter_map(|item_id| by_id.remove(item_id))
                .map(|detail| library_item(&detail))
                .collect())
        })
    }

    /// Load one item with its latest-revision text, or `Ok(None)` when absent.
    ///
    /// A malformed id is a `validation_error` (`details["field"] = "item_id"`);
    /// an item that does not exist or is soft-deleted is `Ok(None)`, never an
    /// error, so the desktop can show "not found" without treating it as a
    /// failure.
    ///
    /// # Errors
    ///
    /// `validation_error` for a non-UUID id, plus storage failures.
    pub fn get_item(&self, item_id: &str) -> Result<Option<LibraryItem>> {
        let item_id = ItemId::parse(item_id, "item_id")?;
        self.db.snapshot(|connection| {
            Ok(repositories::item_detail(connection, item_id, false)?
                .as_ref()
                .map(library_item))
        })
    }
}

/// The revision patch of the first revision of a captured text.
fn capture_patch(document_id: DocumentId, content_hash: &str, title: &str) -> JsonMap {
    let mut details = JsonMap::new();
    details.insert(
        "document_id".to_owned(),
        Value::String(document_id.to_string()),
    );
    details.insert(
        "content_hash".to_owned(),
        Value::String(content_hash.to_owned()),
    );
    details.insert("title".to_owned(), Value::String(title.to_owned()));

    let mut patch = JsonMap::new();
    patch.insert(
        "operation".to_owned(),
        Value::String("capture_text".to_owned()),
    );
    patch.insert("details".to_owned(), Value::Object(details));
    patch
}

/// Map one aggregate detail to the wire DTO shared with the desktop.
///
/// The mapping mirrors the legacy desktop bridge: `content` is the
/// latest-revision canonical text (or `""` when no document exists), the first
/// source decides `kind`/`label`/`location`, and the first asset decides
/// `saveMode` (`inline` when there is none).
fn library_item(detail: &ItemDetail) -> LibraryItem {
    let item = detail.item();
    LibraryItem {
        id: item.id().to_string(),
        title: item.title().to_owned(),
        primary_type: item.primary_type(),
        content: detail
            .latest_document()
            .map_or_else(String::new, |document| document.canonical_text().to_owned()),
        tags: item.tags().to_vec(),
        category: item.category().map(str::to_owned),
        format: item.format(),
        source: item_source(detail),
        security_level: item.security_level(),
        save_mode: save_mode(detail),
        created_at: item.created_at(),
        updated_at: item.updated_at(),
        revision: item.current_revision(),
    }
}

/// Describe where the item came from, exactly like the legacy desktop mapping.
fn item_source(detail: &ItemDetail) -> ItemSource {
    let Some(source) = detail.sources().first() else {
        return ItemSource {
            kind: SourceKind::Text,
            label: UNKNOWN_SOURCE_LABEL.to_owned(),
            location: None,
        };
    };

    let location = Some(source.uri().to_owned()).filter(|uri| !uri.is_empty());
    let label = match source.kind() {
        SourceKind::File => detail
            .assets()
            .first()
            .map(|asset| asset.original_name().to_owned())
            .or_else(|| location.as_deref().and_then(file_name))
            .unwrap_or_else(|| FILE_SOURCE_LABEL.to_owned()),
        SourceKind::Url => location
            .as_deref()
            .map(url_label)
            .unwrap_or_else(|| URL_SOURCE_LABEL.to_owned()),
        SourceKind::Text => TEXT_SOURCE_LABEL.to_owned(),
    };
    ItemSource {
        kind: source.kind(),
        label,
        location,
    }
}

/// How the original bytes are retained; without an asset the item is inline.
fn save_mode(detail: &ItemDetail) -> StorageMode {
    detail
        .assets()
        .first()
        .map_or(StorageMode::Inline, |asset| asset.storage_mode())
}

/// The last non-empty path segment of `uri`.
fn file_name(uri: &str) -> Option<String> {
    uri.rsplit(['\\', '/'])
        .find(|segment| !segment.is_empty())
        .map(str::to_owned)
}

/// The host part of a URL, falling back to the legacy placeholder.
fn url_label(uri: &str) -> String {
    let without_scheme = uri.split_once("://").map_or(uri, |(_, rest)| rest);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    if host.is_empty() {
        URL_SOURCE_LABEL.to_owned()
    } else {
        host.to_owned()
    }
}

/// Validate one page size and attach the same details the legacy service used.
fn checked_limit(value: u32, maximum: u32) -> Result<u32> {
    if value < 1 || value > maximum {
        return Err(
            IwError::validation("limit", format!("limit must be between 1 and {maximum}"))
                .with_detail("max", maximum),
        );
    }
    Ok(value)
}

/// Lower-case SHA-256 hex digest of the exact text bytes.
fn sha256_hex(value: &str) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(value.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        // Writing into a String cannot fail.
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}
