//! `DemandProjector` refresh/rebuild/apply/list/feedback service methods.

use super::*;

impl DemandProjector {
    /// Build a projector rooted at the application data directory (used only to
    /// resolve the local suppression-signing key).
    #[must_use]
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
        }
    }

    /// The application data directory this projector was built with.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Return whether one window clears the configured high-frequency bar.
    ///
    /// The decayed score, pin state and confirmation never participate: they
    /// must not be able to replace the deterministic thresholds.
    #[must_use]
    pub fn thresholds_met(window: &DemandWindowDto, settings: &MemorySettings) -> bool {
        let thresholds = &settings.high_frequency;
        window.qualified_count >= i64::from(thresholds.min_count)
            && window.active_days >= i64::from(thresholds.min_active_days)
            && window.distinct_sessions >= i64::from(thresholds.min_distinct_sessions)
    }

    /// Return the demand entry bound to one identity, creating a derived
    /// candidate when none exists.
    ///
    /// `None` means the identity is covered by a forget suppression: the caller
    /// must not recreate it. The subject is copied from the validated identity,
    /// never re-inferred from free text.
    pub fn ensure_entry(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        now: DateTime<Utc>,
    ) -> Result<Option<DemandEntry>> {
        Ok(self
            .ensure_entry_inner(tx, identity, now)?
            .map(|(entry, _created)| entry))
    }

    /// Return the current entry projection, or `None` when it does not exist.
    pub fn get_entry(&self, conn: &Connection, entry_id: &str) -> Result<Option<DemandEntry>> {
        let entry_id = canonical_entry_id(entry_id)?;
        find_entry(conn, &entry_id)
    }

    /// Recompute the three windows and apply the deterministic state machine.
    ///
    /// Rolling rows and a real status transition share the caller's transaction;
    /// a counter-only refresh never creates a semantic revision.
    pub fn refresh_entry(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let entry_id = canonical_entry_id(entry_id)?;
        let as_of = truncate_micros(as_of);
        let entry =
            find_entry(tx, &entry_id)?.ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        let zone = resolve_time_zone(&settings.time_zone)?;
        self.refresh_entry_inner(tx, entry, settings, as_of, &zone)
    }

    /// Refresh up to `limit` existing demand entries.
    ///
    /// Preparation is read-only and runs for every entry first; an entry whose
    /// stored projection is invalid is reported by a stable code and skipped.
    /// The writes for the remaining entries then run in the caller's transaction,
    /// so a counter refresh never leaves a half-applied window set.
    pub fn refresh_all(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        limit: u32,
    ) -> Result<DemandRebuildReport> {
        validate_batch_limit(limit)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let entry_ids = select_demand_entry_ids(tx, limit)?;
        let mut prepared = Vec::with_capacity(entry_ids.len());
        let mut failures = Vec::new();
        for entry_id in &entry_ids {
            match find_entry(tx, entry_id) {
                Ok(Some(entry)) => match self.prepare_refresh(
                    tx,
                    entry,
                    settings,
                    as_of,
                    &zone,
                    observation,
                    watermark,
                ) {
                    Ok(value) => prepared.push(value),
                    Err(error) => failures.push(DemandFailure {
                        entry_id: Some(entry_id.clone()),
                        code: error_code(&error),
                    }),
                },
                Ok(None) => {}
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id.clone()),
                    code: error_code(&error),
                }),
            }
        }
        let mut refreshed = Vec::with_capacity(prepared.len());
        for value in prepared {
            let entry_id = value.entry.entry_id.clone();
            self.apply_refresh(tx, value, settings, as_of)?;
            refreshed.push(entry_id);
        }
        Ok(DemandRebuildReport {
            refreshed: refreshed.len(),
            created: 0,
            failed: failures.len(),
            failures,
            entry_ids: refreshed,
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint: MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?,
            event_watermark: watermark,
        })
    }

    /// Replay all retained qualified events into the current projection.
    ///
    /// The replay creates missing derived candidate entries (unless the identity
    /// is suppressed), recomputes every window and re-applies the threshold /
    /// confirmation / archive state machine. It never overwrites a user pin,
    /// reject, valid confirmation or manual archive: those live on the entry and
    /// are re-evaluated, not reset. The demands checkpoint only advances when
    /// the pass is complete so a failed pass can be retried.
    pub fn rebuild(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandRebuildReport> {
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let identities = self.replay_identities(tx)?;
        let mut prepared = Vec::new();
        let mut failures = Vec::new();
        let mut created = 0_usize;
        let mut seen = BTreeSet::new();
        for identity in &identities {
            let (entry, was_created) = match self.ensure_entry_inner(tx, identity, as_of) {
                Ok(Some(value)) => value,
                Ok(None) => continue,
                Err(error) => {
                    let existing = self.find_demand_entry_id(tx, identity)?;
                    if let Some(entry_id) = &existing {
                        seen.insert(entry_id.clone());
                    }
                    failures.push(DemandFailure {
                        entry_id: existing,
                        code: error_code(&error),
                    });
                    continue;
                }
            };
            let entry_id = entry.entry_id.clone();
            seen.insert(entry_id.clone());
            match self.prepare_refresh(tx, entry, settings, as_of, &zone, observation, watermark) {
                Ok(value) => {
                    if was_created {
                        created += 1;
                    }
                    prepared.push(value);
                }
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id),
                    code: error_code(&error),
                }),
            }
        }
        // Existing user-created demand entries have no replayed events; they
        // still need their rolling counters refreshed.
        for entry_id in select_demand_entry_ids(tx, u32::MAX)? {
            if seen.contains(&entry_id) {
                continue;
            }
            let entry = match find_entry(tx, &entry_id) {
                Ok(Some(entry)) => entry,
                Ok(None) => continue,
                Err(error) => {
                    failures.push(DemandFailure {
                        entry_id: Some(entry_id),
                        code: error_code(&error),
                    });
                    continue;
                }
            };
            seen.insert(entry_id.clone());
            match self.prepare_refresh(tx, entry, settings, as_of, &zone, observation, watermark) {
                Ok(value) => prepared.push(value),
                Err(error) => failures.push(DemandFailure {
                    entry_id: Some(entry_id),
                    code: error_code(&error),
                }),
            }
        }
        let mut refreshed = Vec::with_capacity(prepared.len());
        for value in prepared {
            let entry_id = value.entry.entry_id.clone();
            self.apply_refresh(tx, value, settings, as_of)?;
            refreshed.push(entry_id);
        }
        let checkpoint = if failures.is_empty() {
            advance_demands_checkpoint(tx, as_of)?
        } else {
            MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?
        };
        if failures.is_empty() {
            record_audit(
                tx,
                "rebuild",
                "system",
                Some("memory_scope"),
                Some("global"),
                &Map::from_iter([("operation".to_owned(), Value::String("current".to_owned()))]),
                as_of,
            )?;
        }
        Ok(DemandRebuildReport {
            refreshed: refreshed.len(),
            created,
            failed: failures.len(),
            failures,
            entry_ids: refreshed,
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint,
            event_watermark: watermark,
        })
    }

    /// Apply one recorded event to the demand projection.
    ///
    /// `None` means the event cannot or must not promote a demand (open,
    /// folded duplicate, secret or unknown policy); the caller gets a redacted
    /// answer and nothing is written.
    pub fn apply_event(
        &self,
        tx: &Transaction<'_>,
        event_id: &str,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<Option<DemandItemDto>> {
        let as_of = truncate_micros(as_of);
        let event_id = clean_identifier(event_id, "event_id", 80)?;
        let row =
            find_event(tx, &event_id)?.ok_or_else(|| memory_not_found("memory event not found"))?;
        let identity = match self.event_identity(&row)? {
            Some(identity) => identity,
            None => return Ok(None),
        };
        self.ensure_and_refresh(tx, &identity, settings, as_of)
    }

    /// Consume pending `memory_event` outbox rows for the demands projection.
    ///
    /// Each row is applied idempotently (windows are recomputed from events) and
    /// the demands checkpoint advances in the same transaction. A missing or
    /// corrupt event is failed closed and reported instead of being counted.
    pub fn apply_pending_events(
        &self,
        tx: &Transaction<'_>,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        limit: u32,
    ) -> Result<DemandApplyReport> {
        validate_batch_limit(limit)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let pending = pending_event_rows(tx, as_of, limit)?;
        let scanned = pending.len();
        let mut applied = 0_usize;
        let mut failures = Vec::new();
        let mut done = Vec::new();
        let mut refreshed = BTreeSet::new();
        for (sequence, event_id) in pending {
            let row = match find_event(tx, &event_id) {
                Ok(Some(row)) => row,
                Ok(None) => {
                    fail_outbox(tx, sequence, ErrorCode::MemoryNotFound, as_of)?;
                    failures.push(DemandApplyFailure {
                        sequence,
                        code: ErrorCode::MemoryNotFound.as_str().to_owned(),
                    });
                    continue;
                }
                Err(error) => return Err(error),
            };
            match self.event_identity(&row) {
                Ok(Some(identity)) => {
                    match self.ensure_and_refresh(tx, &identity, settings, as_of) {
                        Ok(Some(item)) => {
                            applied += 1;
                            refreshed.insert(item.entry_id);
                            done.push(sequence);
                        }
                        Ok(None) => done.push(sequence),
                        Err(error) => return Err(error),
                    }
                }
                Ok(None) => done.push(sequence),
                Err(error) if is_validation_error(&error) => {
                    fail_outbox(tx, sequence, ErrorCode::MemoryInvalidQuery, as_of)?;
                    failures.push(DemandApplyFailure {
                        sequence,
                        code: ErrorCode::MemoryInvalidQuery.as_str().to_owned(),
                    });
                }
                Err(error) => return Err(error),
            }
        }
        if !done.is_empty() {
            MemoryOutbox.mark_done(tx, &done, &[PROJECTION_DEMANDS], as_of)?;
        }
        Ok(DemandApplyReport {
            scanned,
            applied,
            refreshed: refreshed.len(),
            failed: failures.len(),
            failures,
            entry_ids: refreshed.into_iter().collect(),
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            checkpoint: MemoryOutbox.checkpoint(tx, PROJECTION_DEMANDS)?,
            event_watermark: event_watermark(tx)?,
        })
    }

    /// List demand entries with their persisted windows.
    ///
    /// Ordering is fixed: `pinned DESC, qualified_count DESC, decayed_score
    /// DESC, updated_at DESC, id DESC`, where the counters come from the
    /// threshold-driving window. A window that was never projected is returned
    /// as an explicit `partial` zero placeholder instead of being invented.
    pub fn list_demands(
        &self,
        conn: &Connection,
        settings: &MemorySettings,
        query: &DemandListQuery,
        as_of: DateTime<Utc>,
    ) -> Result<DemandListDto> {
        if query.limit == 0 || query.limit > MAX_DEMAND_LIMIT {
            return Err(IwError::validation(
                "limit",
                format!("limit must be 1-{MAX_DEMAND_LIMIT}"),
            ));
        }
        let requested = normalize_windows(&query.windows)?;
        let status = match &query.status {
            None => None,
            Some(value) => Some(MemoryStatus::parse(value)?),
        };
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(conn)?;
        let watermark = event_watermark(conn)?;
        let driving_days = settings.high_frequency.window_days;
        let mut fetch_days: Vec<u32> = requested.clone();
        for days in [driving_days, 90] {
            if !fetch_days.contains(&days) {
                fetch_days.push(days);
            }
        }
        fetch_days.sort_unstable();
        let entry_ids = select_sorted_demand_entries(conn, driving_days, status, query.limit)?;
        let stored = load_demand_rows(conn, &entry_ids, &fetch_days)?;
        let mut demands = Vec::with_capacity(entry_ids.len());
        for entry_id in &entry_ids {
            let Some(entry) = find_entry(conn, entry_id)? else {
                continue;
            };
            let by_days = windows_for_entry(
                &stored,
                entry_id,
                &fetch_days,
                settings,
                as_of,
                &zone,
                observation,
                watermark,
            )?;
            let activity_state = read_activity_state(&entry, &by_days)?;
            let emerging = emerging(&entry, &by_days, settings)?;
            let windows = requested
                .iter()
                .filter_map(|days| by_days.get(days).cloned())
                .collect();
            demands.push(build_item_dto(entry, windows, activity_state, emerging));
        }
        Ok(DemandListDto {
            count: demands.len(),
            demands,
            limit: query.limit,
            windows: requested,
            status: status.map(|value| value.as_str().to_owned()),
            as_of,
            time_zone: zone.name().to_owned(),
            algorithm_version: DEMAND_ALGORITHM_VERSION.to_owned(),
            settings_hash: settings.settings_hash(),
            backfill_status: DEMAND_BACKFILL_STATUS_NONE.to_owned(),
            observation_started_at: observation,
        })
    }

    /// Read one demand entry with the requested windows (defaults to 7/30/90).
    pub fn get_demand(
        &self,
        conn: &Connection,
        entry_id: &str,
        settings: &MemorySettings,
        windows: &[u32],
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let entry_id = canonical_entry_id(entry_id)?;
        let entry = find_entry(conn, &entry_id)?
            .ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        let requested = normalize_windows(windows)?;
        let as_of = truncate_micros(as_of);
        let zone = resolve_time_zone(&settings.time_zone)?;
        let observation = observation_started_at(conn)?;
        let watermark = event_watermark(conn)?;
        let driving_days = settings.high_frequency.window_days;
        let mut fetch_days = requested.clone();
        for days in [driving_days, 90] {
            if !fetch_days.contains(&days) {
                fetch_days.push(days);
            }
        }
        fetch_days.sort_unstable();
        let stored = load_demand_rows(conn, std::slice::from_ref(&entry.entry_id), &fetch_days)?;
        let by_days = windows_for_entry(
            &stored,
            &entry.entry_id,
            &fetch_days,
            settings,
            as_of,
            &zone,
            observation,
            watermark,
        )?;
        let activity_state = read_activity_state(&entry, &by_days)?;
        let emerging = emerging(&entry, &by_days, settings)?;
        let windows = requested
            .iter()
            .filter_map(|days| by_days.get(days).cloned())
            .collect();
        Ok(build_item_dto(entry, windows, activity_state, emerging))
    }

    /// Apply one trusted confirm/reject/pin/unpin with a complete revision.
    ///
    /// `expected_revision` is mandatory optimistic concurrency: a stale caller
    /// gets `memory_revision_conflict` instead of overwriting another change.
    /// Confirm and pin fail closed while the identity is suppressed; a rejected
    /// entry must be restored by the user before it can be confirmed.
    pub fn apply_feedback(
        &self,
        tx: &Transaction<'_>,
        entry_id: &str,
        action: MemoryFeedbackAction,
        expected_revision: u32,
        actor: &str,
        now: DateTime<Utc>,
    ) -> Result<DemandEntry> {
        let entry_id = canonical_entry_id(entry_id)?;
        let now = truncate_micros(now);
        let entry =
            find_entry(tx, &entry_id)?.ok_or_else(|| memory_not_found("memory entry not found"))?;
        if entry.kind != MemoryKind::Demand {
            return Err(only_demands_error());
        }
        if expected_revision != entry.current_revision {
            return Err(IwError::new(
                ErrorCode::MemoryRevisionConflict,
                "memory entry revision conflict",
            )
            .with_detail("entry_id", entry.entry_id.clone())
            .with_detail("expected_revision", expected_revision)
            .with_detail("current_revision", entry.current_revision));
        }
        let actor = validate_actor(actor)?;
        let next_revision = entry
            .current_revision
            .checked_add(1)
            .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
        let preserving_confirmation = entry.confirmation_is_valid();
        let (revision, reason, audit) = match action {
            MemoryFeedbackAction::Confirm => {
                if entry.status == MemoryStatus::Rejected {
                    return Err(IwError::new(
                        ErrorCode::MemoryInvalidQuery,
                        "a rejected entry must be restored before it can be confirmed",
                    )
                    .with_detail("field", "status"));
                }
                if self.entry_suppressed(tx, &entry)? {
                    return Err(suppressed_error(&entry.entry_id));
                }
                (
                    EntryRevision {
                        status: MemoryStatus::Active,
                        pinned: entry.pinned,
                        confirmation: ConfirmationFields::bound(
                            now,
                            next_revision,
                            entry.content_hash.clone(),
                            entry.evidence_epoch,
                        ),
                    },
                    "confirm",
                    "entry_confirm",
                )
            }
            MemoryFeedbackAction::Reject => (
                EntryRevision {
                    status: MemoryStatus::Rejected,
                    pinned: entry.pinned,
                    confirmation: ConfirmationFields::cleared(),
                },
                "reject",
                "entry_reject",
            ),
            MemoryFeedbackAction::Pin => {
                if self.entry_suppressed(tx, &entry)? {
                    return Err(suppressed_error(&entry.entry_id));
                }
                (
                    EntryRevision {
                        status: entry.status,
                        pinned: true,
                        confirmation: if preserving_confirmation {
                            ConfirmationFields::bound(
                                entry.user_confirmed_at.unwrap_or(now),
                                next_revision,
                                entry.content_hash.clone(),
                                entry.evidence_epoch,
                            )
                        } else {
                            ConfirmationFields::cleared()
                        },
                    },
                    "pin",
                    "entry_pin",
                )
            }
            MemoryFeedbackAction::Unpin => (
                EntryRevision {
                    status: entry.status,
                    pinned: false,
                    confirmation: if preserving_confirmation {
                        ConfirmationFields::bound(
                            entry.user_confirmed_at.unwrap_or(now),
                            next_revision,
                            entry.content_hash.clone(),
                            entry.evidence_epoch,
                        )
                    } else {
                        ConfirmationFields::cleared()
                    },
                },
                "unpin",
                "entry_unpin",
            ),
        };
        let updated = apply_entry_revision(tx, &entry, &revision, &actor, reason, now)?;
        record_audit(
            tx,
            audit,
            &actor,
            Some("memory_entry"),
            Some(&updated.entry_id),
            &Map::from_iter([
                ("entry_revision".to_owned(), json!(updated.current_revision)),
                (
                    "operation".to_owned(),
                    Value::String(action.as_str().to_owned()),
                ),
            ]),
            now,
        )?;
        append_entry_outbox(
            tx,
            "feedback",
            &updated,
            &Map::from_iter([
                ("entry_revision".to_owned(), json!(updated.current_revision)),
                (
                    "operation".to_owned(),
                    Value::String(action.as_str().to_owned()),
                ),
            ]),
            now,
        )?;
        Ok(updated)
    }

    // ------------------------------------------------------------------
    // Window computation
    // ------------------------------------------------------------------

    fn refresh_entry_inner(
        &self,
        tx: &Transaction<'_>,
        entry: DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
    ) -> Result<DemandItemDto> {
        let observation = observation_started_at(tx)?;
        let watermark = event_watermark(tx)?;
        let prepared =
            self.prepare_refresh(tx, entry, settings, as_of, zone, observation, watermark)?;
        self.apply_refresh(tx, prepared, settings, as_of)
    }

    /// Read-only half of a refresh: compute windows and the transition.
    fn prepare_refresh(
        &self,
        conn: &Connection,
        entry: DemandEntry,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
        zone: &MemoryTimeZone,
        observation: Option<DateTime<Utc>>,
        watermark: i64,
    ) -> Result<PreparedRefresh> {
        let windows =
            self.compute_windows(conn, &entry, settings, as_of, zone, observation, watermark)?;
        let suppressed = self.entry_suppressed(conn, &entry)?;
        let transition = evaluate_transition(&entry, &windows, settings, suppressed)?;
        Ok(PreparedRefresh {
            entry,
            windows,
            transition,
        })
    }

    /// Write half of a refresh; runs in the caller's transaction.
    fn apply_refresh(
        &self,
        tx: &Transaction<'_>,
        prepared: PreparedRefresh,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<DemandItemDto> {
        let PreparedRefresh {
            entry,
            windows,
            transition,
        } = prepared;
        for window in &windows {
            upsert_demand_row(tx, &entry.entry_id, window)?;
        }
        let mut current = entry;
        if transition.status != current.status {
            let next_revision = current
                .current_revision
                .checked_add(1)
                .ok_or_else(|| IwError::internal("memory entry revision is out of range"))?;
            let revision = EntryRevision {
                status: transition.status,
                pinned: current.pinned,
                confirmation: if current.confirmation_is_valid() {
                    ConfirmationFields::bound(
                        current.user_confirmed_at.unwrap_or(as_of),
                        next_revision,
                        current.content_hash.clone(),
                        current.evidence_epoch,
                    )
                } else {
                    ConfirmationFields::cleared()
                },
            };
            let reason = transition.reason.unwrap_or("evaluate");
            current = apply_entry_revision(tx, &current, &revision, "rule", reason, as_of)?;
            record_audit(
                tx,
                "entry_update",
                "rule",
                Some("memory_entry"),
                Some(&current.entry_id),
                &Map::from_iter([
                    ("entry_revision".to_owned(), json!(current.current_revision)),
                    ("operation".to_owned(), Value::String(reason.to_owned())),
                ]),
                as_of,
            )?;
            append_entry_outbox(
                tx,
                "update",
                &current,
                &Map::from_iter([
                    ("entry_revision".to_owned(), json!(current.current_revision)),
                    ("operation".to_owned(), Value::String(reason.to_owned())),
                ]),
                as_of,
            )?;
        }
        touch_statistics(tx, &current.entry_id, &windows, as_of)?;
        let fresh = find_entry(tx, &current.entry_id)?
            .ok_or_else(|| memory_not_found("memory entry not found"))?;
        let emerging = emerging_from_windows(&fresh, &windows, settings)?;
        Ok(build_item_dto(
            fresh,
            windows,
            transition.activity_state,
            emerging,
        ))
    }

    // ------------------------------------------------------------------
    // Rebuild / apply helpers
    // ------------------------------------------------------------------

    fn ensure_and_refresh(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        settings: &MemorySettings,
        as_of: DateTime<Utc>,
    ) -> Result<Option<DemandItemDto>> {
        let Some(entry) = self.ensure_entry(tx, identity, as_of)? else {
            return Ok(None);
        };
        self.refresh_entry(tx, &entry.entry_id, settings, as_of)
            .map(Some)
    }

    fn ensure_entry_inner(
        &self,
        tx: &Transaction<'_>,
        identity: &DemandIdentity,
        now: DateTime<Utc>,
    ) -> Result<Option<(DemandEntry, bool)>> {
        let now = truncate_micros(now);
        if let Some(existing) = self.find_demand_entry(tx, identity)? {
            return Ok(Some((existing, false)));
        }
        if self.identity_suppressed(tx, &identity.intent, &identity.subject_json)? {
            return Ok(None);
        }
        let filters: Vec<JsonMap> = decode_subject(&identity.subject_json);
        let label = if filters.is_empty() {
            identity.subject_type.clone()
        } else {
            filters
                .iter()
                .filter_map(|filter| {
                    let kind = filter.get("type").and_then(Value::as_str)?;
                    let value = filter.get("value").and_then(Value::as_str)?;
                    Some(format!("{kind}={value}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        let title = truncate_chars(
            &format!("Frequent {}: {label}", identity.intent),
            MAX_MEMORY_TITLE_CHARS,
        );
        let content = format!(
            "Repeated explicit {} actions on {label}. Derived only from counted behaviour \
             events; no query text is stored.",
            identity.intent
        );
        let intent = MemoryIntent::parse(&identity.intent)?;
        let content_hash = entry_content_hash(
            MemoryKind::Demand,
            &title,
            &content,
            Some(intent),
            &identity.subject_json,
        )?;
        let security = self
            .evidence_security(tx, &identity.intent, &identity.subject_hash)?
            .to_owned();
        let security_level = SecurityLevel::parse(&security, "security_level")?;
        let entry = DemandEntry {
            entry_id: Uuid::now_v7().to_string(),
            kind: MemoryKind::Demand,
            status: MemoryStatus::Candidate,
            origin: ActorKind::Rule,
            is_derived: true,
            title,
            content,
            intent: Some(intent),
            subject_json: identity.subject_json.clone(),
            subject_hash: Some(identity.subject_hash.clone()),
            security_level,
            cloud_policy: CloudPolicy::LocalOnly,
            pinned: false,
            user_confirmed_at: None,
            confirmed_revision: None,
            confirmed_content_hash: None,
            confirmed_evidence_epoch: None,
            current_revision: 1,
            content_hash,
            algorithm_version: Some(DEMAND_ALGORITHM_VERSION.to_owned()),
            evidence_state: MemoryEvidenceState::Supported,
            evidence_epoch: 0,
            last_evidence_at: None,
            last_activity_at: None,
            created_at: now,
            updated_at: now,
        };
        insert_entry(tx, &entry)?;
        insert_revision(tx, &entry, "rule", "create", now)?;
        record_audit(
            tx,
            "entry_create",
            "rule",
            Some("memory_entry"),
            Some(&entry.entry_id),
            &Map::from_iter([("entry_revision".to_owned(), json!(1))]),
            now,
        )?;
        append_entry_outbox(
            tx,
            "create",
            &entry,
            &Map::from_iter([("entry_revision".to_owned(), json!(1))]),
            now,
        )?;
        Ok(Some((entry, true)))
    }

    fn find_demand_entry(
        &self,
        conn: &Connection,
        identity: &DemandIdentity,
    ) -> Result<Option<DemandEntry>> {
        match self.find_demand_entry_id(conn, identity)? {
            None => Ok(None),
            Some(entry_id) => find_entry(conn, &entry_id),
        }
    }

    fn find_demand_entry_id(
        &self,
        conn: &Connection,
        identity: &DemandIdentity,
    ) -> Result<Option<String>> {
        conn.query_row(
            "SELECT id FROM memory_entries WHERE kind = 'demand' AND intent = ?1 \
             AND subject_hash = ?2 \
             ORDER BY (status = 'rejected') ASC, updated_at DESC, id DESC LIMIT 1",
            params![identity.intent, identity.subject_hash],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| storage_error("failed to look up a demand entry", &error))
    }

    fn evidence_security(
        &self,
        conn: &Connection,
        intent: &str,
        subject_hash: &str,
    ) -> Result<&'static str> {
        let private: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM memory_events WHERE intent = ?1 AND subject_hash = ?2 \
                 AND security_level = 'private' LIMIT 1",
                params![intent, subject_hash],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to read demand evidence policy", &error))?;
        Ok(if private.is_some() {
            "private"
        } else {
            "normal"
        })
    }

    // ------------------------------------------------------------------
    // Suppression
    // ------------------------------------------------------------------

    fn entry_suppressed(&self, conn: &Connection, entry: &DemandEntry) -> Result<bool> {
        let intent = entry.demand_intent()?.as_str();
        self.identity_suppressed(conn, intent, &entry.subject_json)
    }

    fn identity_suppressed(
        &self,
        conn: &Connection,
        intent: &str,
        subject_json: &str,
    ) -> Result<bool> {
        let total: i64 = conn
            .query_row("SELECT COUNT(*) FROM memory_suppressions", [], |row| {
                row.get(0)
            })
            .map_err(|error| storage_error("failed to read memory suppressions", &error))?;
        if total == 0 {
            return Ok(false);
        }
        // A suppression cannot be verified without its signing key: fail closed
        // rather than creating a replacement key that would resurrect forgotten
        // semantics.
        let key = read_suppression_key(&self.data_dir)?;
        let encoded = canonical_subject_json(subject_json)?;
        let intent = MemoryIntent::parse(intent)?.as_str().to_owned();
        let signature = compute_demand_signature(key.bytes(), &intent, &encoded)?;
        let found: Option<i64> = conn
            .query_row(
                "SELECT 1 FROM memory_suppressions WHERE signature = ?1",
                [signature],
                |row| row.get(0),
            )
            .optional()
            .map_err(|error| storage_error("failed to look up a memory suppression", &error))?;
        Ok(found.is_some())
    }
}
