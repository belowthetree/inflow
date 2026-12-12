//! Full-text search over chunks and documents (M1, task A2).
//!
//! ## Two retrieval paths, chosen before the query runs
//!
//! Both FTS5 tables use `tokenize='trigram'`. S6 (plan appendix A) measured that
//! trigram is strictly better than `unicode61` for Chinese for terms of three
//! or more characters — and that it **silently returns zero rows for shorter
//! terms** (`记忆`, `索引`, `向量` are the most common Chinese query shapes). So
//! the path is selected up front, never by "try MATCH, then LIKE":
//!
//! | condition | path |
//! | --- | --- |
//! | every term is at least 3 characters ([`should_use_fts`]) | FTS5 `MATCH` + `ORDER BY bm25(...)` |
//! | anything shorter (including every 1–2 character CJK term) | `LIKE '%term%'` over the base table |
//!
//! The `LIKE` path is **not** a degraded mode (§9.6): it is the correct reader
//! for terms the trigram index cannot answer, and it is the only path that sees
//! `documents` / `chunks` rows whose text is shorter than one trigram.
//!
//! ## `LIKE` escaping is chosen **per term**
//!
//! The Python baseline escapes `%`, `_` and `\` and appends `ESCAPE '\'`, but S6
//! measured that adding `ESCAPE` to a `LIKE` against a trigram table disables
//! SQLite's trigram `LIKE` optimisation (`0:` full scan): 2.85 ms → 23.8 ms on
//! 20k rows. Both properties matter, so the two are separated per term:
//!
//! * a term **without** `%`, `_` or `\` ([`term_needs_escape`] is false) uses a
//!   bare `LIKE ?` with [`like_pattern`] — the fast, indexable shape;
//! * a term **containing** one of those characters uses
//!   `LIKE ? ESCAPE '\'` with [`like_pattern_escaped`], so the character stays a
//!   literal instead of becoming a wildcard, matching Python.
//!
//! Values are always **bound**, so SQL injection is impossible in either shape.
//! [`tokenize_search_query`] only keeps word characters (`\w` in the legacy
//! Python implementation, i.e. Unicode alphanumerics plus `_`), so `_` is the
//! one escape-triggering character a normal query can contain.
//!
//! ## Visibility
//!
//! Every query applies the same fixed predicates before scoring: soft-deleted
//! items are invisible and `security_level = 'secret'` items are **never**
//! reachable through search (§9.6's hard constraint, mirrored from
//! `sql_filters.py`). Filters can narrow the result set, never widen it; a
//! secret filter is rejected even though [`SearchFilters`] already refuses to
//! build one.
//!
//! ## Ranking
//!
//! FTS5's `bm25()` returns a negative number where *lower is better*. Document
//! level results expose `score = -bm25` (higher is better, §9.6 / the legacy
//! `SearchResult.score`), chunk level results keep the raw `bm25_rank` so the
//! fusion layer can rank chunks without another inversion. The `LIKE` path has
//! no relevance signal in SQLite, so it reports `0.0` and orders by
//! `updated_at DESC` exactly like the Python baseline.

use std::collections::HashSet;

use rusqlite::types::Value;
use rusqlite::{params_from_iter, Connection};
use serde_json::Value as JsonValue;

use inflow_domain::enums::{CloudPolicy, ItemType, SecurityLevel};
use inflow_domain::ids::{ChunkId, DocumentId, ItemId};
use inflow_domain::models::SearchResult;
use inflow_domain::retrieval::{ChunkSearchHit, SearchFilters};
use inflow_domain::{ErrorCode, IwError, Result};

use crate::db::{ts_from_micros, ts_to_micros};

/// Maximum number of distinct terms accepted from one query.
pub const MAX_QUERY_TERMS: usize = 32;

/// Maximum length of one term, counted in Unicode scalar values.
pub const MAX_TERM_LENGTH: usize = 128;

/// Default number of text characters in a generated snippet.
pub const DEFAULT_SNIPPET_CHARS: usize = 180;

/// Number of context characters kept on each side of a snippet match.
const SNIPPET_MIN_CONTEXT: usize = 20;

/// Extraction of literal search terms from user text.
///
/// Mirrors `src/infoworld/storage/search.py::tokenize_search_query`: a term is a
/// run of word characters (Unicode alphanumerics plus `_`), operators such as
/// `OR`, `NEAR`, `*`, `-`, `^` and `:` never reach the query builder, and terms
/// are deduplicated case-insensitively while keeping the first spelling.
///
/// # Errors
///
/// `invalid_query` with `details["field"] = "query"` when no word character is
/// present, when there are more than [`MAX_QUERY_TERMS`] raw terms
/// (`details["max_terms"]`), or when a raw term is longer than
/// [`MAX_TERM_LENGTH`] characters (`details["max_term_length"]`).
pub fn tokenize_search_query(query: &str) -> Result<Vec<String>> {
    let mut raw: Vec<String> = Vec::new();
    let mut current = String::new();
    for ch in query.chars() {
        if is_word_character(ch) {
            current.push(ch);
        } else if !current.is_empty() {
            raw.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        raw.push(current);
    }

    if raw.is_empty() {
        return Err(IwError::invalid_query(
            "query",
            "query must contain at least one word character",
        ));
    }
    if raw.len() > MAX_QUERY_TERMS {
        return Err(IwError::invalid_query(
            "query",
            format!("query must contain at most {MAX_QUERY_TERMS} terms"),
        )
        .with_detail("max_terms", MAX_QUERY_TERMS));
    }

    let mut normalized: Vec<String> = Vec::with_capacity(raw.len());
    let mut seen: HashSet<String> = HashSet::with_capacity(raw.len());
    for token in raw {
        if token.chars().count() > MAX_TERM_LENGTH {
            return Err(IwError::invalid_query(
                "query",
                format!("each query term must be at most {MAX_TERM_LENGTH} characters"),
            )
            .with_detail("max_term_length", MAX_TERM_LENGTH));
        }
        // Case-insensitive deduplication; the first spelling wins, exactly like
        // the Python `str.casefold()` key.
        if seen.insert(token.to_lowercase()) {
            normalized.push(token);
        }
    }
    Ok(normalized)
}

/// Whether `ch` belongs to the legacy `\w` token class.
///
/// Python's `re.UNICODE \w` is `str.isalnum()` plus underscore; using
/// `char::is_alphanumeric` keeps CJK ideographs, kana and Hangul together as
/// single unsegmented terms, which is what lets [`contains_cjk`] work.
fn is_word_character(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Build a quoted, `AND`-joined FTS5 `MATCH` expression from safe tokens.
///
/// Every token becomes a double-quoted FTS5 string, so `OR`, `NEAR`, `*`, `-`,
/// `^` and `:` are literals, not operators. A token containing a double quote or
/// a NUL cannot be represented safely and is rejected instead of being escaped.
///
/// # Errors
///
/// `invalid_query` when `tokens` is empty or a token contains `"` / NUL.
pub fn build_fts_match(tokens: &[String]) -> Result<String> {
    if tokens.is_empty() {
        return Err(IwError::invalid_query(
            "query",
            "query must contain at least one search term",
        ));
    }
    let mut quoted: Vec<String> = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.contains('"') || token.contains('\0') {
            return Err(IwError::invalid_query(
                "query",
                "query contains an invalid term",
            ));
        }
        quoted.push(format!("\"{token}\""));
    }
    Ok(quoted.join(" AND "))
}

/// Whether a token contains a script that does not break on whitespace.
///
/// Covers kana, CJK extension A, CJK unified ideographs, compatibility
/// ideographs, Hangul and the supplementary-plane CJK extensions, matching the
/// legacy `_CJK_RE`. Used for diagnostics and by callers that want to explain
/// why a query took the `LIKE` path; path selection itself only cares about
/// term length.
pub fn contains_cjk(token: &str) -> bool {
    token.chars().any(|ch| {
        let code = ch as u32;
        (0x3040..=0x30ff).contains(&code)
            || (0x3400..=0x4dbf).contains(&code)
            || (0x4e00..=0x9fff).contains(&code)
            || (0xf900..=0xfaff).contains(&code)
            || (0xac00..=0xd7af).contains(&code)
            || (0x20000..=0x2fa1f).contains(&code)
    })
}

/// Whether every term is long enough for the `trigram` tokenizer.
///
/// `trigram` indexes three-character sequences; a term shorter than three
/// characters can never match, so such a query must read the base table with
/// `LIKE` instead (S6). An empty token list is not an FTS query.
pub fn should_use_fts(tokens: &[String]) -> bool {
    !tokens.is_empty() && tokens.iter().all(|token| token.chars().count() >= 3)
}

/// Whether a term contains a character that `LIKE` treats specially.
///
/// `%` (any run), `_` (any single character) and the escape character itself
/// must be escaped to stay literal; everything else can use the fast bare
/// pattern.
pub fn term_needs_escape(token: &str) -> bool {
    token.contains(['%', '_', '\\'])
}

/// Build the bound `%term%` pattern for the **fast** `LIKE ?` shape.
///
/// No escaping is applied and the SQL must **not** carry an `ESCAPE` clause, so
/// the trigram `LIKE` optimisation stays available (S6). Callers must only use
/// this for terms where [`term_needs_escape`] is false; otherwise `%` / `_` keep
/// their wildcard meaning. [`like_pattern_escaped`] is the literal-safe sibling.
pub fn like_pattern(token: &str) -> String {
    format!("%{token}%")
}

/// Build the bound `%term%` pattern with `%`, `_` and `\` escaped for
/// `LIKE ? ESCAPE '\'`.
///
/// This is the Python `escape_like` + `like_pattern` pair: user text containing
/// wildcard characters is matched literally, at the cost of the trigram fast
/// path for that one term (see the module docs).
pub fn like_pattern_escaped(token: &str) -> String {
    format!("%{}%", escape_like(token))
}

/// Escape `LIKE` wildcards with a backslash, for `ESCAPE '\'`.
fn escape_like(token: &str) -> String {
    token
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Build a readable plain-text snippet around the first matching term.
///
/// Equivalent to `src/infoworld/storage/search.py::make_snippet`, with all
/// lengths counted in Unicode scalar values:
///
/// * runs of whitespace collapse to one space and the text is trimmed;
/// * the earliest occurrence of any token wins, matched case-insensitively;
/// * the match is wrapped in `[...]` and at least [`SNIPPET_MIN_CONTEXT`]
///   characters of context are kept on each side;
/// * `…` marks a cut at the start and/or end;
/// * when nothing matches the text is returned whole when it fits, otherwise
///   truncated to `max_chars` characters with a trailing `…`.
#[must_use]
pub fn make_snippet(text: &str, tokens: &[String], max_chars: usize) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return String::new();
    }

    let chars: Vec<char> = clean.chars().collect();
    // Lower-case projection with a back-map, so a character whose lowercase form
    // expands (`İ` -> `i` + combining dot) still maps to one original position.
    // Most scripts are 1:1, but this keeps the highlighted span in the original
    // spelling without assuming it.
    let mut folded: Vec<char> = Vec::with_capacity(chars.len());
    let mut origin: Vec<usize> = Vec::with_capacity(chars.len());
    for (index, ch) in chars.iter().enumerate() {
        for lower in ch.to_lowercase() {
            folded.push(lower);
            origin.push(index);
        }
    }

    let mut best: Option<(usize, usize)> = None;
    for token in tokens {
        if token.is_empty() {
            continue;
        }
        let needle: Vec<char> = token.to_lowercase().chars().collect();
        if needle.is_empty() || needle.len() > folded.len() {
            continue;
        }
        let found = folded
            .windows(needle.len())
            .position(|window| window == needle.as_slice());
        if let Some(position) = found {
            let start = origin[position];
            let end = origin[position + needle.len() - 1] + 1;
            if best.is_none_or(|(best_start, _)| start < best_start) {
                best = Some((start, end));
            }
        }
    }

    match best {
        None => {
            if chars.len() <= max_chars {
                return clean;
            }
            let truncated: String = chars[..max_chars].iter().collect();
            format!("{}…", truncated.trim_end())
        }
        Some((start, end)) => {
            let match_chars = end - start;
            let context = (max_chars.saturating_sub(match_chars) / 2).max(SNIPPET_MIN_CONTEXT);
            let window_start = start.saturating_sub(context);
            let window_end = (end + context).min(chars.len());
            let prefix = if window_start > 0 { "…" } else { "" };
            let suffix = if window_end < chars.len() { "…" } else { "" };
            let before: String = chars[window_start..start].iter().collect();
            let matched: String = chars[start..end].iter().collect();
            let after: String = chars[end..window_end].iter().collect();
            format!("{prefix}{before}[{matched}]{after}{suffix}")
        }
    }
}

// ---------------------------------------------------------------------------
// Document-level search (legacy `SearchRepository.search` semantics)
// ---------------------------------------------------------------------------

/// Search whole documents and return one hit per document, best score first.
///
/// This is the historical document-level channel (title + canonical text). The
/// FTS path reads `documents_fts`; the short-term path reads `documents` joined
/// to `items` — it never queries an FTS table, because that is exactly the case
/// the trigram index cannot answer. Both paths exclude soft-deleted items,
/// `secret` items and anything the filters do not select.
///
/// # Errors
///
/// `invalid_query` for an empty/abusive query or a secret security filter, and
/// `storage_error` when SQLite reports a failure.
pub fn search_documents(
    conn: &Connection,
    query: &str,
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>> {
    let tokens = tokenize_search_query(query)?;
    reject_secret_filter(filters)?;
    if limit == 0 {
        return Ok(Vec::new());
    }
    if should_use_fts(&tokens) {
        let mut results = search_documents_fts(conn, &tokens, limit, filters)?;
        let cap = usize_from_u32(limit);
        if results.len() < cap {
            let mut seen: HashSet<DocumentId> =
                results.iter().map(SearchResult::document_id).collect();
            for hit in search_documents_like(conn, &tokens, limit, filters)? {
                if seen.insert(hit.document_id()) {
                    results.push(hit);
                    if results.len() >= cap {
                        break;
                    }
                }
            }
        }
        Ok(results)
    } else {
        search_documents_like(conn, &tokens, limit, filters)
    }
}

fn search_documents_fts(
    conn: &Connection,
    tokens: &[String],
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>> {
    let mut clauses: Vec<String> = vec![
        "documents_fts MATCH ?".to_owned(),
        "d.revision = i.current_revision".to_owned(),
        "i.deleted_at IS NULL".to_owned(),
        "i.security_level <> 'secret'".to_owned(),
    ];
    let mut params: Vec<Value> = vec![Value::Text(build_fts_match(tokens)?)];
    push_filters(&mut clauses, &mut params, filters);
    params.push(Value::Integer(headroom(limit)));

    let sql = format!(
        "SELECT d.id AS document_id, d.item_id AS item_id, i.title AS title, \
         i.primary_type AS primary_type, i.updated_at AS updated_at, \
         CASE WHEN snippet(documents_fts, 3, '[', ']', '…', 24) = '' \
              THEN substr(d.canonical_text, 1, 180) \
              ELSE snippet(documents_fts, 3, '[', ']', '…', 24) END AS snippet, \
         bm25(documents_fts) AS rank \
         FROM documents_fts \
         JOIN documents d ON d.id = documents_fts.document_id \
         JOIN items i ON i.id = d.item_id \
         WHERE {} \
         ORDER BY bm25(documents_fts), i.updated_at DESC, d.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare document full-text search", error))?;
    let rows = statement
        .query_map(params_from_iter(params), |row| {
            Ok(DocumentRow {
                document_id: row.get(0)?,
                item_id: row.get(1)?,
                title: row.get(2)?,
                primary_type: row.get(3)?,
                updated_at: row.get(4)?,
                snippet: row.get(5)?,
                rank: row.get(6)?,
            })
        })
        .map_err(|error| storage_error("failed to run document full-text search", error))?;

    let mut results: Vec<SearchResult> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let limit = usize_from_u32(limit);
    for row in rows {
        let row =
            row.map_err(|error| storage_error("failed to read a document search row", error))?;
        if !seen.insert(row.document_id.clone()) {
            continue;
        }
        // `bm25()` is lower-is-better; expose the legacy higher-is-better score.
        let score = -row.rank;
        results.push(document_result(row, score)?);
        if results.len() >= limit {
            break;
        }
    }
    Ok(results)
}

fn search_documents_like(
    conn: &Connection,
    tokens: &[String],
    limit: u32,
    filters: &SearchFilters,
) -> Result<Vec<SearchResult>> {
    let mut clauses: Vec<String> = vec![
        "d.revision = i.current_revision".to_owned(),
        "i.deleted_at IS NULL".to_owned(),
        "i.security_level <> 'secret'".to_owned(),
    ];
    let mut params: Vec<Value> = Vec::new();
    push_filters(&mut clauses, &mut params, filters);
    for token in tokens {
        push_like_clause(
            &mut clauses,
            &mut params,
            "d.canonical_text",
            "i.title",
            token,
        );
    }
    params.push(Value::Integer(i64::from(limit)));

    let sql = format!(
        "SELECT d.id AS document_id, d.item_id AS item_id, i.title AS title, \
         i.primary_type AS primary_type, i.updated_at AS updated_at, \
         d.canonical_text AS body \
         FROM documents d JOIN items i ON i.id = d.item_id \
         WHERE {} \
         ORDER BY i.updated_at DESC, d.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare document LIKE search", error))?;
    let rows = statement
        .query_map(params_from_iter(params), |row| {
            Ok((
                DocumentRow {
                    document_id: row.get(0)?,
                    item_id: row.get(1)?,
                    title: row.get(2)?,
                    primary_type: row.get(3)?,
                    updated_at: row.get(4)?,
                    snippet: String::new(),
                    rank: 0.0,
                },
                row.get::<_, String>(5)?,
            ))
        })
        .map_err(|error| storage_error("failed to run document LIKE search", error))?;

    let mut results: Vec<SearchResult> = Vec::new();
    for row in rows {
        let (row, body) =
            row.map_err(|error| storage_error("failed to read a document search row", error))?;
        results.push(document_result(
            DocumentRow {
                snippet: make_snippet(&body, tokens, DEFAULT_SNIPPET_CHARS),
                ..row
            },
            0.0,
        )?);
    }
    Ok(results)
}

/// One document row shared by both document-level paths.
struct DocumentRow {
    document_id: String,
    item_id: String,
    title: String,
    primary_type: String,
    updated_at: i64,
    snippet: String,
    rank: f64,
}

fn document_result(row: DocumentRow, score: f64) -> Result<SearchResult> {
    SearchResult::new(
        ItemId::parse(&row.item_id, "item_id")?,
        DocumentId::parse(&row.document_id, "document_id")?,
        &row.title,
        &row.snippet,
        score,
        ItemType::parse(&row.primary_type, "items.primary_type")?,
        ts_from_micros(row.updated_at)?,
    )
}

// ---------------------------------------------------------------------------
// Chunk-level search (hybrid retrieval)
// ---------------------------------------------------------------------------

/// Search indexed chunks inside one index generation.
///
/// The caller passes the **active** generation (see
/// [`crate::index::active_generation`]); no other generation is ever consulted,
/// so a half-built rebuild cannot leak into retrieval (§9.4). The function is
/// deliberately independent of `index_generations.status` so tests and
/// diagnostics can compare two generations; production callers must pass the
/// active one.
///
/// The FTS path returns `bm25_rank` as reported by FTS5 (negative, lower is
/// better). The `LIKE` path returns `0.0`, because SQLite has no relevance
/// signal for it — that is the same contract the Python fusion layer relied on.
///
/// # Errors
///
/// `invalid_query` for an empty/abusive query or a secret security filter, and
/// `storage_error` when SQLite reports a failure.
pub fn search_chunks(
    conn: &Connection,
    query: &str,
    limit: u32,
    generation: i64,
    filters: &SearchFilters,
) -> Result<Vec<ChunkSearchHit>> {
    let tokens = tokenize_search_query(query)?;
    reject_secret_filter(filters)?;
    if generation <= 0 || limit == 0 {
        return Ok(Vec::new());
    }
    if should_use_fts(&tokens) {
        let mut hits = search_chunks_fts(conn, &tokens, limit, generation, filters)?;
        let cap = usize_from_u32(limit);
        if hits.len() < cap {
            let mut seen: HashSet<ChunkId> = hits.iter().map(ChunkSearchHit::chunk_id).collect();
            for hit in search_chunks_like(conn, &tokens, limit, generation, filters)? {
                if seen.insert(hit.chunk_id()) {
                    hits.push(hit);
                    if hits.len() >= cap {
                        break;
                    }
                }
            }
        }
        Ok(hits)
    } else {
        search_chunks_like(conn, &tokens, limit, generation, filters)
    }
}

fn search_chunks_fts(
    conn: &Connection,
    tokens: &[String],
    limit: u32,
    generation: i64,
    filters: &SearchFilters,
) -> Result<Vec<ChunkSearchHit>> {
    let mut clauses: Vec<String> = vec![
        "chunks_fts MATCH ?".to_owned(),
        "c.generation = ?".to_owned(),
        "d.revision = i.current_revision".to_owned(),
        "i.deleted_at IS NULL".to_owned(),
        "i.security_level <> 'secret'".to_owned(),
    ];
    let mut params: Vec<Value> = vec![
        Value::Text(build_fts_match(tokens)?),
        Value::Integer(generation),
    ];
    push_filters(&mut clauses, &mut params, filters);
    params.push(Value::Integer(i64::from(limit)));

    let sql = format!(
        "SELECT c.id AS chunk_id, c.item_id AS item_id, \
         c.document_id AS document_id, c.content AS content, \
         i.title AS title, i.primary_type AS primary_type, \
         i.category AS category, i.tags_json AS tags_json, \
         i.updated_at AS updated_at, i.cloud_policy AS cloud_policy, \
         i.security_level AS security_level, d.source_locator AS source_locator, \
         CASE WHEN snippet(chunks_fts, 4, '[', ']', '…', 24) = '' \
              THEN substr(c.content, 1, 180) \
              ELSE snippet(chunks_fts, 4, '[', ']', '…', 24) END AS snippet, \
         bm25(chunks_fts) AS rank \
         FROM chunks_fts \
         JOIN chunks c ON c.id = chunks_fts.chunk_id \
         JOIN documents d ON d.id = c.document_id \
         JOIN items i ON i.id = c.item_id \
         WHERE {} \
         ORDER BY rank ASC, i.updated_at DESC, c.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare chunk full-text search", error))?;
    let rows = statement
        .query_map(params_from_iter(params), chunk_row)
        .map_err(|error| storage_error("failed to run chunk full-text search", error))?;
    collect_chunk_hits(rows, tokens, false)
}

fn search_chunks_like(
    conn: &Connection,
    tokens: &[String],
    limit: u32,
    generation: i64,
    filters: &SearchFilters,
) -> Result<Vec<ChunkSearchHit>> {
    let mut clauses: Vec<String> = vec![
        "c.generation = ?".to_owned(),
        "d.revision = i.current_revision".to_owned(),
        "i.deleted_at IS NULL".to_owned(),
        "i.security_level <> 'secret'".to_owned(),
    ];
    let mut params: Vec<Value> = vec![Value::Integer(generation)];
    push_filters(&mut clauses, &mut params, filters);
    for token in tokens {
        push_like_clause(&mut clauses, &mut params, "c.content", "i.title", token);
    }
    params.push(Value::Integer(i64::from(limit)));

    let sql = format!(
        "SELECT c.id AS chunk_id, c.item_id AS item_id, \
         c.document_id AS document_id, c.content AS content, \
         i.title AS title, i.primary_type AS primary_type, \
         i.category AS category, i.tags_json AS tags_json, \
         i.updated_at AS updated_at, i.cloud_policy AS cloud_policy, \
         i.security_level AS security_level, d.source_locator AS source_locator, \
         c.content AS body, 0.0 AS rank \
         FROM chunks c \
         JOIN documents d ON d.id = c.document_id \
         JOIN items i ON i.id = c.item_id \
         WHERE {} \
         ORDER BY i.updated_at DESC, c.ordinal ASC, c.id ASC LIMIT ?",
        clauses.join(" AND ")
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| storage_error("failed to prepare chunk LIKE search", error))?;
    let rows = statement
        .query_map(params_from_iter(params), chunk_row)
        .map_err(|error| storage_error("failed to run chunk LIKE search", error))?;
    collect_chunk_hits(rows, tokens, true)
}

/// One chunk row shared by both chunk-level paths.
struct ChunkRow {
    chunk_id: String,
    item_id: String,
    document_id: String,
    content: String,
    title: String,
    primary_type: String,
    category: Option<String>,
    tags_json: String,
    updated_at: i64,
    cloud_policy: String,
    security_level: String,
    source_locator: Option<String>,
    snippet: String,
    rank: f64,
}

fn chunk_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ChunkRow> {
    Ok(ChunkRow {
        chunk_id: row.get(0)?,
        item_id: row.get(1)?,
        document_id: row.get(2)?,
        content: row.get(3)?,
        title: row.get(4)?,
        primary_type: row.get(5)?,
        category: row.get(6)?,
        tags_json: row.get(7)?,
        updated_at: row.get(8)?,
        cloud_policy: row.get(9)?,
        security_level: row.get(10)?,
        source_locator: row.get(11)?,
        snippet: row.get(12)?,
        rank: row.get(13)?,
    })
}

fn collect_chunk_hits(
    rows: rusqlite::MappedRows<'_, impl FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<ChunkRow>>,
    tokens: &[String],
    is_like_path: bool,
) -> Result<Vec<ChunkSearchHit>> {
    let mut hits: Vec<ChunkSearchHit> = Vec::new();
    for row in rows {
        let row = row.map_err(|error| storage_error("failed to read a chunk search row", error))?;
        let snippet = if is_like_path {
            make_snippet(&row.content, tokens, DEFAULT_SNIPPET_CHARS)
        } else {
            row.snippet.clone()
        };
        hits.push(ChunkSearchHit::new(
            ChunkId::parse(&row.chunk_id, "chunk_id")?,
            ItemId::parse(&row.item_id, "item_id")?,
            DocumentId::parse(&row.document_id, "document_id")?,
            &row.title,
            ItemType::parse(&row.primary_type, "items.primary_type")?,
            row.category.as_deref(),
            parse_tags(&row.tags_json)?,
            &row.content,
            &snippet,
            ts_from_micros(row.updated_at)?,
            row.source_locator.as_deref(),
            CloudPolicy::parse(&row.cloud_policy, "items.cloud_policy")?,
            SecurityLevel::parse(&row.security_level, "items.security_level")?,
            row.rank,
        ));
    }
    Ok(hits)
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Convert a [`SearchFilters`] into bound SQL clauses, in the Python order.
///
/// Tags use `json_each` and require the item to carry **every** filtered tag,
/// which is the `sql_filters.py` semantic. All values are bound; only fixed
/// column aliases are interpolated.
fn push_filters(clauses: &mut Vec<String>, params: &mut Vec<Value>, filters: &SearchFilters) {
    if let Some(item_type) = filters.item_type() {
        clauses.push("i.primary_type = ?".to_owned());
        params.push(Value::Text(item_type.as_str().to_owned()));
    }
    if let Some(category) = filters.category() {
        clauses.push("i.category = ?".to_owned());
        params.push(Value::Text(category.to_owned()));
    }
    for tag in filters.tags() {
        clauses.push(
            "EXISTS (SELECT 1 FROM json_each(i.tags_json) AS jf WHERE jf.value = ?)".to_owned(),
        );
        params.push(Value::Text(tag.clone()));
    }
    if let Some(after) = filters.updated_after() {
        clauses.push("i.updated_at >= ?".to_owned());
        params.push(Value::Integer(ts_to_micros(after)));
    }
    if let Some(before) = filters.updated_before() {
        clauses.push("i.updated_at <= ?".to_owned());
        params.push(Value::Integer(ts_to_micros(before)));
    }
    if let Some(level) = filters.security_level() {
        clauses.push("i.security_level = ?".to_owned());
        params.push(Value::Text(level.as_str().to_owned()));
    }
}

/// Append one term's `LIKE` predicate using the correct shape for its content.
///
/// Terms without `%`, `_` or `\` stay on the bare `LIKE ?` fast path; only a
/// term that actually contains a wildcard/escape character pays for
/// `ESCAPE '\'`. The predicate covers content, item title, category and tags so
/// pipeline-derived or user-edited classification metadata participates in
/// keyword recall without modifying canonical document text.
fn push_like_clause(
    clauses: &mut Vec<String>,
    params: &mut Vec<Value>,
    content_column: &str,
    title_column: &str,
    token: &str,
) {
    if term_needs_escape(token) {
        let pattern = like_pattern_escaped(token);
        for _ in 0..4 {
            params.push(Value::Text(pattern.clone()));
        }
        clauses.push(format!(
            "({content_column} LIKE ? ESCAPE '\\' OR {title_column} LIKE ? ESCAPE '\\' \
             OR COALESCE(i.category, '') LIKE ? ESCAPE '\\' \
             OR EXISTS (SELECT 1 FROM json_each(i.tags_json) AS jt WHERE jt.value LIKE ? ESCAPE '\\'))"
        ));
    } else {
        let pattern = like_pattern(token);
        for _ in 0..4 {
            params.push(Value::Text(pattern.clone()));
        }
        clauses.push(format!(
            "({content_column} LIKE ? OR {title_column} LIKE ? \
             OR COALESCE(i.category, '') LIKE ? \
             OR EXISTS (SELECT 1 FROM json_each(i.tags_json) AS jt WHERE jt.value LIKE ?))"
        ));
    }
}

/// `SearchFilters` cannot normally hold `secret`, but retrieval must never
/// honour it if a future constructor loosens that rule.
fn reject_secret_filter(filters: &SearchFilters) -> Result<()> {
    if filters.security_level() == Some(SecurityLevel::Secret) {
        return Err(IwError::invalid_query(
            "security_level",
            "secret items are not available to full-text search",
        ));
    }
    Ok(())
}

/// Row cap for document-level FTS, mirroring Python's
/// `headroom = min(max(limit * 4, limit), 400)`: a document can contribute many
/// ranked chunks, so the scan reads deeper than the requested page before
/// deduplicating by document.
fn headroom(limit: u32) -> i64 {
    i64::from(limit.saturating_mul(4).min(400))
}

fn usize_from_u32(value: u32) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

/// Parse the `items.tags_json` array exactly like the Python `_load_tags`
/// helper: a JSON array is required, every element is rendered as text.
fn parse_tags(raw: &str) -> Result<Vec<String>> {
    let decoded: Vec<JsonValue> = serde_json::from_str(raw).map_err(|_| {
        IwError::storage("stored items.tags_json is not a valid JSON array")
            .with_detail("field", "items.tags")
    })?;
    Ok(decoded
        .into_iter()
        .map(|value| match value {
            JsonValue::String(text) => text,
            other => other.to_string(),
        })
        .collect())
}

fn storage_error(context: &str, error: rusqlite::Error) -> IwError {
    IwError::new(ErrorCode::StorageError, format!("{context}: {error}"))
}
