//! Literal keyset-paged `find`, revision-bound `read` and audience authorisation.

use super::*;

/// Filters for the literal, keyset-paged `find` surface.
#[derive(Debug, Clone)]
pub struct FindQuery<'a> {
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub origin: Option<ActorKind>,
    pub intent: Option<MemoryIntent>,
    pub query: Option<&'a str>,
    pub subject: Option<&'a [JsonMap]>,
    pub pinned: Option<bool>,
    pub derived: Option<bool>,
    pub limit: u32,
    pub cursor: Option<&'a str>,
    pub audience: MemoryAudience,
}

impl Default for FindQuery<'_> {
    fn default() -> Self {
        Self {
            kind: None,
            status: None,
            origin: None,
            intent: None,
            query: None,
            subject: None,
            pinned: None,
            derived: None,
            limit: DEFAULT_FIND_LIMIT,
            cursor: None,
            audience: MemoryAudience::Local,
        }
    }
}

/// One revision-bound `read` request.
#[derive(Debug, Clone)]
pub struct ReadQuery<'a> {
    pub reference: &'a str,
    pub offset: u32,
    pub limit: u32,
    pub audience: MemoryAudience,
}

impl<'a> ReadQuery<'a> {
    /// Read a ref from its beginning with the default page size.
    #[must_use]
    pub fn new(reference: &'a str) -> Self {
        Self {
            reference,
            offset: 0,
            limit: DEFAULT_READ_LIMIT,
            audience: MemoryAudience::Local,
        }
    }
}

impl EntryService {
    // ------------------------------------------------------------------
    // Find
    // ------------------------------------------------------------------
    /// Structured, literal (case-sensitive), keyset-paged entry search.
    pub fn find(
        &self,
        tx: &Transaction<'_>,
        request: &FindQuery<'_>,
        settings: &MemorySettings,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let now = truncate_micros(now);
        if !(1..=MAX_FIND_LIMIT).contains(&request.limit) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                format!("limit must be between 1 and {MAX_FIND_LIMIT}"),
            )
            .with_detail("field", "limit"));
        }
        let mut query = request.query;
        if let Some(text) = query {
            if text.chars().count() > MAX_FIND_QUERY_CHARS {
                return Err(IwError::new(
                    ErrorCode::MemoryInvalidQuery,
                    format!("query must be at most {MAX_FIND_QUERY_CHARS} characters"),
                )
                .with_detail("field", "query"));
            }
            if text.trim().is_empty() {
                query = None;
            }
        }
        let subject = match request.subject {
            Some(filters) => normalize_subject_filters(filters)?,
            None => Vec::new(),
        };
        let query_hash = find_query_hash(request, query, &subject)?;
        let head = outbox_head(tx)?;
        let mut boundary_max = ts_to_micros(now);
        let mut last_position: Option<Map<String, Value>> = None;
        if let Some(cursor) = request.cursor {
            let row = load_cursor(tx, cursor, now)?;
            validate_cursor_scope(tx, &row, &query_hash, request.audience, settings, now)?;
            let scope = parse_cursor_scope(&row.scope_json)?;
            let boundary = scope
                .get("boundary")
                .and_then(Value::as_object)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            let max_updated = boundary
                .get("max_updated_at")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            boundary_max = ts_to_micros(parse_utc_micros(max_updated)?);
            last_position = boundary.get("last").and_then(Value::as_object).cloned();
            tx.execute("DELETE FROM memory_cursors WHERE id = ?1", [&row.id])
                .map_err(|error| {
                    IwError::storage(format!("failed to consume a memory cursor: {error}"))
                })?;
        } else {
            tx.execute(
                "DELETE FROM memory_cursors WHERE expires_at <= ?1",
                [ts_to_micros(now)],
            )
            .map_err(|error| {
                IwError::storage(format!("failed to recycle memory cursors: {error}"))
            })?;
        }
        let mut where_clauses = vec!["security_level IN ('normal', 'private')".to_owned()];
        let mut sql_params: Vec<SqlValue> = Vec::new();
        if let Some(kind) = request.kind {
            where_clauses.push("kind = ?".to_owned());
            sql_params.push(SqlValue::Text(kind.as_str().to_owned()));
        }
        if let Some(status) = request.status {
            where_clauses.push("status = ?".to_owned());
            sql_params.push(SqlValue::Text(status.as_str().to_owned()));
        }
        if let Some(origin) = request.origin {
            where_clauses.push("origin = ?".to_owned());
            sql_params.push(SqlValue::Text(origin.as_str().to_owned()));
        }
        if let Some(intent) = request.intent {
            where_clauses.push("intent = ?".to_owned());
            sql_params.push(SqlValue::Text(intent.as_str().to_owned()));
        }
        if let Some(text) = query {
            where_clauses.push("(instr(title, ?) > 0 OR instr(content, ?) > 0)".to_owned());
            sql_params.push(SqlValue::Text(text.to_owned()));
            sql_params.push(SqlValue::Text(text.to_owned()));
        }
        for filter in &subject {
            where_clauses.push("instr(subject_json, ?) > 0".to_owned());
            sql_params.push(SqlValue::Text(filter_fragment(filter)?));
        }
        if request.audience == MemoryAudience::Cloud {
            where_clauses
                .push("cloud_policy = 'cloud_allowed' AND security_level = 'normal'".to_owned());
        }
        if let Some(pinned) = request.pinned {
            where_clauses.push("pinned = ?".to_owned());
            sql_params.push(SqlValue::Integer(i64::from(u8::from(pinned))));
        }
        if let Some(derived) = request.derived {
            where_clauses.push("is_derived = ?".to_owned());
            sql_params.push(SqlValue::Integer(i64::from(u8::from(derived))));
        }
        where_clauses.push("updated_at <= ?".to_owned());
        sql_params.push(SqlValue::Integer(boundary_max));
        if let Some(last) = &last_position {
            let pinned = last.get("pinned").and_then(Value::as_i64).unwrap_or(0);
            let updated_at = last
                .get("updated_at")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            let updated_at = ts_to_micros(parse_utc_micros(updated_at)?);
            let entry_id = last
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| cursor_expired("the memory cursor is not valid"))?;
            where_clauses.push(
                "(pinned < ? OR (pinned = ? AND (updated_at < ? OR \
                 (updated_at = ? AND id < ?))))"
                    .to_owned(),
            );
            sql_params.push(SqlValue::Integer(pinned));
            sql_params.push(SqlValue::Integer(pinned));
            sql_params.push(SqlValue::Integer(updated_at));
            sql_params.push(SqlValue::Integer(updated_at));
            sql_params.push(SqlValue::Text(entry_id.to_owned()));
        }
        let limit_plus_one = i64::from(request.limit) + 1;
        sql_params.push(SqlValue::Integer(limit_plus_one));
        let sql = format!(
            "SELECT id FROM memory_entries WHERE {} ORDER BY pinned DESC, updated_at DESC, \
             id DESC LIMIT ?",
            where_clauses.join(" AND ")
        );
        let mut statement = tx.prepare(&sql).map_err(|error| {
            IwError::storage(format!("failed to prepare the memory entry find: {error}"))
        })?;
        let ids = statement
            .query_map(params_from_iter(sql_params.iter()), |row| {
                row.get::<_, String>(0)
            })
            .map_err(|error| IwError::storage(format!("failed to read memory entries: {error}")))?
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(|error| {
                IwError::storage(format!("failed to decode memory entry ids: {error}"))
            })?;
        let has_more = ids.len() > request.limit as usize;
        let mut entries = Vec::with_capacity(ids.len().min(request.limit as usize));
        for id in ids.iter().take(request.limit as usize) {
            if let Some(entry) = self.store.get(tx, id)? {
                entries.push(entry);
            }
        }
        let mut next_cursor = None;
        if has_more {
            if let Some(last) = entries.last() {
                let scope = json!({
                    "v": 1,
                    "order": FIND_ORDER,
                    "boundary": {
                        "max_updated_at": format_utc_micros(now),
                        "last": {
                            "pinned": i64::from(u8::from(last.pinned)),
                            "updated_at": format_utc_micros(last.updated_at),
                            "id": last.entry_id,
                        },
                    },
                });
                next_cursor = Some(insert_cursor(
                    tx,
                    &query_hash,
                    &scope,
                    head,
                    request.audience,
                    settings,
                    now,
                )?);
            }
        }
        let mut payload_entries = Vec::with_capacity(entries.len());
        for entry in &entries {
            payload_entries.push(entry_dto_with_ref(entry)?);
        }
        let reasons = if has_more {
            json!([{"code": "truncated", "count": 1}])
        } else {
            json!([])
        };
        Ok(json!({
            "entries": payload_entries,
            "count": entries.len(),
            "limit": request.limit,
            "cursor": next_cursor,
            "audience": request.audience.as_str(),
            "coverage": {
                "state": if has_more { "partial" } else { "full" },
                "unknown_count": 0,
                "stale": false,
                "reasons": reasons,
            },
        }))
    }

    // ------------------------------------------------------------------
    // Read
    // ------------------------------------------------------------------
    /// Read the current or a retained old revision, split by Unicode code point.
    pub fn read(
        &self,
        conn: &Connection,
        request: &ReadQuery<'_>,
        now: DateTime<Utc>,
    ) -> Result<Value> {
        let _now = now;
        let decoded = decode_ref(request.reference)?;
        if !(1..=MAX_READ_LIMIT).contains(&request.limit) {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidQuery,
                format!("limit must be between 1 and {MAX_READ_LIMIT}"),
            )
            .with_detail("field", "limit"));
        }
        let entry_id = decoded.entry_id.to_string();
        let entry = self.store.get(conn, &entry_id)?.ok_or_else(|| {
            IwError::new(ErrorCode::MemoryNotFound, "memory entry not found")
                .with_detail("entry_id", entry_id.clone())
        })?;
        if decoded.revision > entry.current_revision {
            return Err(IwError::new(
                ErrorCode::MemoryInvalidRef,
                "memory ref points past the current revision",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("revision", decoded.revision));
        }
        let snapshot = if decoded.revision == entry.current_revision {
            entry.clone()
        } else {
            self.store
                .get_revision(conn, &entry.entry_id, decoded.revision)?
                .ok_or_else(|| {
                    IwError::new(
                        ErrorCode::MemoryInvalidRef,
                        "memory ref revision does not exist",
                    )
                    .with_detail("entry_id", entry.entry_id.clone())
                    .with_detail("revision", decoded.revision)
                })?
        };
        if snapshot.content_hash != decoded.content_hash {
            return Err(IwError::new(
                ErrorCode::MemorySourceChanged,
                "memory ref no longer matches the stored revision",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("revision", decoded.revision));
        }
        authorize(&entry, request.audience)?;
        let content_chars = snapshot.content.chars().collect::<Vec<_>>();
        let total = content_chars.len();
        let offset = request.offset as usize;
        let start = offset.min(total);
        let end = (offset + request.limit as usize).min(total);
        let chunk = content_chars[start..end].iter().collect::<String>();
        let next_offset = if end < total {
            u32::try_from(end).ok()
        } else {
            None
        };
        let mut entry_payload = snapshot.to_value();
        if let Value::Object(map) = &mut entry_payload {
            map.remove("content");
            map.insert("content_length".to_owned(), json!(total));
        }
        let mut reasons: Vec<Value> = Vec::new();
        if entry.evidence_state != MemoryEvidenceState::Supported {
            reasons.push(json!({
                "code": format!("evidence_{}", entry.evidence_state.as_str()),
                "count": 1,
            }));
        }
        let stale = matches!(
            entry.evidence_state,
            MemoryEvidenceState::Stale | MemoryEvidenceState::Quarantined
        );
        let coverage_state = if reasons.is_empty() {
            "full"
        } else {
            "partial"
        };
        Ok(json!({
            "ref": request.reference,
            "entry": entry_payload,
            "current": decoded.revision == entry.current_revision,
            "revision": snapshot.current_revision,
            "content": chunk,
            "offset": request.offset,
            "next_offset": next_offset,
            "audience": request.audience.as_str(),
            "coverage": {
                "state": coverage_state,
                "unknown_count": 0,
                "stale": stale,
                "reasons": reasons,
            },
        }))
    }
}

// ---------------------------------------------------------------------------
// Authorisation and cursor helpers
// ---------------------------------------------------------------------------

fn authorize(entry: &EntrySnapshot, audience: MemoryAudience) -> Result<()> {
    if entry.security_level == SecurityLevel::Secret {
        return Err(IwError::new(
            ErrorCode::MemoryNotFound,
            "memory entry not found",
        ));
    }
    if audience == MemoryAudience::Cloud
        && (entry.cloud_policy != CloudPolicy::CloudAllowed
            || entry.security_level != SecurityLevel::Normal)
    {
        return Err(IwError::new(
            ErrorCode::MemoryNotFound,
            "memory entry not found",
        ));
    }
    Ok(())
}

fn find_query_hash(
    request: &FindQuery<'_>,
    query: Option<&str>,
    subject: &[JsonMap],
) -> Result<String> {
    let mut filters = Map::new();
    filters.insert(
        "kind".to_owned(),
        request
            .kind
            .map_or(Value::Null, |kind| json!(kind.as_str())),
    );
    filters.insert(
        "status".to_owned(),
        request
            .status
            .map_or(Value::Null, |status| json!(status.as_str())),
    );
    filters.insert(
        "origin".to_owned(),
        request
            .origin
            .map_or(Value::Null, |origin| json!(origin.as_str())),
    );
    filters.insert(
        "intent".to_owned(),
        request
            .intent
            .map_or(Value::Null, |intent| json!(intent.as_str())),
    );
    filters.insert(
        "query".to_owned(),
        query.map_or(Value::Null, |text| json!(text)),
    );
    filters.insert(
        "subject".to_owned(),
        Value::Array(subject.iter().cloned().map(Value::Object).collect()),
    );
    filters.insert(
        "pinned".to_owned(),
        request.pinned.map_or(Value::Null, |value| json!(value)),
    );
    filters.insert(
        "derived".to_owned(),
        request.derived.map_or(Value::Null, |value| json!(value)),
    );
    let payload = json!({
        "v": 1,
        "filters": Value::Object(filters),
        "order": FIND_ORDER,
        "audience": request.audience.as_str(),
    });
    Ok(sha256_hex(&canonical_json(&payload)?))
}
