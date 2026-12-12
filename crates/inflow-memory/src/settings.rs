//! `app_metadata.memory_settings` version 1.
//!
//! Behaviour learning is opt-in and the defaults are the safe defaults: no
//! behaviour events are recorded, no free-text query is stored, and no history
//! is backfilled. Every semantic change is validated, merged atomically,
//! persisted with a bumped `settings_revision`, and described by a canonical
//! `settings_hash` so derived snapshots and cursors can be invalidated instead
//! of silently reused under a different formula.

use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, Transaction};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use inflow_domain::{IwError, Result};
use inflow_storage::db::{read_metadata, storage_error, ts_to_micros, write_metadata};

use crate::contracts::{canonical_json, sha256_hex};
use crate::outbox::{MemoryOutbox, OutboxAppend};
use crate::timezones::resolve_time_zone;

/// `app_metadata` key holding the canonical settings payload.
pub const MEMORY_SETTINGS_KEY: &str = "memory_settings";
/// The only supported persisted settings version.
pub const MEMORY_SETTINGS_VERSION: u32 = 1;

const MAX_RETENTION_DAYS: u32 = 3_650;
const MAX_MONTHS: u32 = 120;
const MAX_CONTEXT_ENTRIES: u32 = 50;
const MAX_CONTEXT_CHARS: u32 = 100_000;
const MAX_HALF_LIFE_DAYS: u32 = 3_650;
const MAX_BURST_SECONDS: u32 = 3_600;
const MAX_INTEGRITY_AGE_DAYS: u32 = 365;
const MAX_SETTINGS_REVISION: u32 = 1_000_000;
const WINDOW_CHOICES: [u32; 3] = [7, 30, 90];

const SETTING_KEYS: [&str; 15] = [
    "version",
    "demand_collection_enabled",
    "store_query_text",
    "session_preference_candidates",
    "event_retention_days",
    "daily_snapshot_retention_days",
    "monthly_snapshot_retention_months",
    "settings_revision",
    "burst_seconds",
    "half_life_days",
    "high_frequency",
    "max_context_entries",
    "max_context_chars",
    "integrity_check_max_age_days",
    "time_zone",
];

const PATCH_KEYS: [&str; 13] = [
    "demand_collection_enabled",
    "store_query_text",
    "session_preference_candidates",
    "event_retention_days",
    "daily_snapshot_retention_days",
    "monthly_snapshot_retention_months",
    "burst_seconds",
    "half_life_days",
    "high_frequency",
    "max_context_entries",
    "max_context_chars",
    "integrity_check_max_age_days",
    "time_zone",
];

const HIGH_FREQUENCY_KEYS: [&str; 4] = [
    "window_days",
    "min_count",
    "min_active_days",
    "min_distinct_sessions",
];

/// Deterministic promotion thresholds for a derived demand entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighFrequencyThresholds {
    pub window_days: u32,
    pub min_count: u32,
    pub min_active_days: u32,
    pub min_distinct_sessions: u32,
}

impl Default for HighFrequencyThresholds {
    fn default() -> Self {
        Self {
            window_days: 30,
            min_count: 5,
            min_active_days: 3,
            min_distinct_sessions: 3,
        }
    }
}

impl HighFrequencyThresholds {
    /// Build a validated threshold set.
    pub fn new(
        window_days: u32,
        min_count: u32,
        min_active_days: u32,
        min_distinct_sessions: u32,
    ) -> Result<Self> {
        let thresholds = Self {
            window_days,
            min_count,
            min_active_days,
            min_distinct_sessions,
        };
        thresholds.validate()?;
        Ok(thresholds)
    }

    /// Validate the window choice and every threshold range.
    pub fn validate(&self) -> Result<()> {
        if !WINDOW_CHOICES.contains(&self.window_days) {
            return Err(IwError::validation(
                "settings.high_frequency.window_days",
                "window_days must be one of 7, 30, 90",
            )
            .with_detail("allowed", json!(WINDOW_CHOICES)));
        }
        check_range(
            self.min_count,
            "settings.high_frequency.min_count",
            "high_frequency.min_count",
            1,
            1_000,
        )?;
        check_range(
            self.min_active_days,
            "settings.high_frequency.min_active_days",
            "high_frequency.min_active_days",
            1,
            90,
        )?;
        check_range(
            self.min_distinct_sessions,
            "settings.high_frequency.min_distinct_sessions",
            "high_frequency.min_distinct_sessions",
            1,
            90,
        )?;
        Ok(())
    }

    /// JSON object used in the persisted settings payload.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "window_days": self.window_days,
            "min_count": self.min_count,
            "min_active_days": self.min_active_days,
            "min_distinct_sessions": self.min_distinct_sessions,
        })
    }

    /// Decode a full or partial threshold object, filling omitted keys.
    pub fn from_value(value: &Value) -> Result<Self> {
        let Value::Object(map) = value else {
            return Err(IwError::validation(
                "settings.high_frequency",
                "high_frequency must be an object",
            ));
        };
        let unknown = unknown_keys(map, &HIGH_FREQUENCY_KEYS);
        if !unknown.is_empty() {
            return Err(IwError::validation(
                "settings.high_frequency",
                "unknown high_frequency setting",
            )
            .with_detail("unknown", json!(unknown)));
        }
        let window_days = match map.get("window_days") {
            None => 30,
            Some(raw) => {
                let value = uint_setting(
                    raw,
                    "settings.high_frequency.window_days",
                    "high_frequency.window_days",
                )?;
                if !WINDOW_CHOICES.contains(&value) {
                    return Err(IwError::validation(
                        "settings.high_frequency.window_days",
                        "window_days must be one of 7, 30, 90",
                    )
                    .with_detail("allowed", json!(WINDOW_CHOICES)));
                }
                value
            }
        };
        let thresholds = Self {
            window_days,
            min_count: ranged_setting(
                map,
                "min_count",
                "settings.high_frequency.min_count",
                "high_frequency.min_count",
                5,
                1,
                1_000,
            )?,
            min_active_days: ranged_setting(
                map,
                "min_active_days",
                "settings.high_frequency.min_active_days",
                "high_frequency.min_active_days",
                3,
                1,
                90,
            )?,
            min_distinct_sessions: ranged_setting(
                map,
                "min_distinct_sessions",
                "settings.high_frequency.min_distinct_sessions",
                "high_frequency.min_distinct_sessions",
                3,
                1,
                90,
            )?,
        };
        thresholds.validate()?;
        Ok(thresholds)
    }
}

/// Validated, versioned memory settings payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemorySettings {
    pub version: u32,
    pub demand_collection_enabled: bool,
    pub store_query_text: bool,
    /// Opt-in for session-end candidate preferences derived from cited entry
    /// labels. Off by default; a candidate never reaches context or retrieval
    /// until the user confirms it.
    pub session_preference_candidates: bool,
    pub event_retention_days: u32,
    pub daily_snapshot_retention_days: u32,
    pub monthly_snapshot_retention_months: u32,
    pub settings_revision: u32,
    pub burst_seconds: u32,
    pub half_life_days: u32,
    pub high_frequency: HighFrequencyThresholds,
    pub max_context_entries: u32,
    pub max_context_chars: u32,
    pub integrity_check_max_age_days: u32,
    pub time_zone: String,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            version: MEMORY_SETTINGS_VERSION,
            // Product decision 3: a fresh library collects behaviour by default,
            // while query text stays off (only normalised hashes are stored).
            demand_collection_enabled: true,
            store_query_text: false,
            // Session-end preference candidates are opt-in: a fresh library
            // never derives a preference from what an answer cited.
            session_preference_candidates: false,
            event_retention_days: 180,
            daily_snapshot_retention_days: 90,
            monthly_snapshot_retention_months: 12,
            settings_revision: 1,
            burst_seconds: 60,
            half_life_days: 30,
            high_frequency: HighFrequencyThresholds::default(),
            max_context_entries: 6,
            max_context_chars: 2_000,
            integrity_check_max_age_days: 7,
            time_zone: "system".to_owned(),
        }
    }
}

impl MemorySettings {
    /// Validate every persisted field, including the time zone.
    pub fn validate(&self) -> Result<()> {
        if self.version != MEMORY_SETTINGS_VERSION {
            return Err(IwError::validation(
                "settings.version",
                "unsupported memory settings version",
            )
            .with_detail("supported", MEMORY_SETTINGS_VERSION));
        }
        check_range(
            self.event_retention_days,
            "settings.event_retention_days",
            "event_retention_days",
            1,
            MAX_RETENTION_DAYS,
        )?;
        check_range(
            self.daily_snapshot_retention_days,
            "settings.daily_snapshot_retention_days",
            "daily_snapshot_retention_days",
            1,
            MAX_RETENTION_DAYS,
        )?;
        check_range(
            self.monthly_snapshot_retention_months,
            "settings.monthly_snapshot_retention_months",
            "monthly_snapshot_retention_months",
            1,
            MAX_MONTHS,
        )?;
        check_range(
            self.settings_revision,
            "settings.settings_revision",
            "settings_revision",
            1,
            MAX_SETTINGS_REVISION,
        )?;
        check_range(
            self.burst_seconds,
            "settings.burst_seconds",
            "burst_seconds",
            1,
            MAX_BURST_SECONDS,
        )?;
        check_range(
            self.half_life_days,
            "settings.half_life_days",
            "half_life_days",
            1,
            MAX_HALF_LIFE_DAYS,
        )?;
        check_range(
            self.max_context_entries,
            "settings.max_context_entries",
            "max_context_entries",
            1,
            MAX_CONTEXT_ENTRIES,
        )?;
        check_range(
            self.max_context_chars,
            "settings.max_context_chars",
            "max_context_chars",
            1,
            MAX_CONTEXT_CHARS,
        )?;
        check_range(
            self.integrity_check_max_age_days,
            "settings.integrity_check_max_age_days",
            "integrity_check_max_age_days",
            1,
            MAX_INTEGRITY_AGE_DAYS,
        )?;
        self.high_frequency.validate()?;
        if self.time_zone.trim().is_empty() {
            return Err(IwError::validation(
                "settings.time_zone",
                "time_zone must be text",
            ));
        }
        // Validated once here so a persisted setting can never be unresolvable
        // at query time.
        let _ = resolve_time_zone(&self.time_zone)?;
        Ok(())
    }

    /// Canonical JSON object of the persisted payload.
    #[must_use]
    pub fn to_value(&self) -> Value {
        json!({
            "version": self.version,
            "demand_collection_enabled": self.demand_collection_enabled,
            "store_query_text": self.store_query_text,
            "session_preference_candidates": self.session_preference_candidates,
            "event_retention_days": self.event_retention_days,
            "daily_snapshot_retention_days": self.daily_snapshot_retention_days,
            "monthly_snapshot_retention_months": self.monthly_snapshot_retention_months,
            "settings_revision": self.settings_revision,
            "burst_seconds": self.burst_seconds,
            "half_life_days": self.half_life_days,
            "high_frequency": self.high_frequency.to_value(),
            "max_context_entries": self.max_context_entries,
            "max_context_chars": self.max_context_chars,
            "integrity_check_max_age_days": self.integrity_check_max_age_days,
            "time_zone": self.time_zone,
        })
    }

    /// Decode a full or partial payload, filling omitted keys with defaults.
    pub fn from_value(value: &Value) -> Result<Self> {
        let Value::Object(map) = value else {
            return Err(IwError::validation(
                "settings",
                "memory settings must be an object",
            ));
        };
        let unknown = unknown_keys(map, &SETTING_KEYS);
        if !unknown.is_empty() {
            return Err(IwError::validation("settings", "unknown memory setting")
                .with_detail("unknown", json!(unknown)));
        }
        let version = version_setting(map)?;
        if version != MEMORY_SETTINGS_VERSION {
            return Err(IwError::validation(
                "settings.version",
                "unsupported memory settings version",
            )
            .with_detail("supported", MEMORY_SETTINGS_VERSION));
        }
        let settings = Self {
            version,
            // A library that never stored the key predates the opt-out and is
            // treated as collecting; an explicit `false` is preserved.
            demand_collection_enabled: bool_setting(map, "demand_collection_enabled", true)?,
            store_query_text: bool_setting(map, "store_query_text", false)?,
            session_preference_candidates: bool_setting(
                map,
                "session_preference_candidates",
                false,
            )?,
            event_retention_days: ranged_setting(
                map,
                "event_retention_days",
                "settings.event_retention_days",
                "event_retention_days",
                180,
                1,
                MAX_RETENTION_DAYS,
            )?,
            daily_snapshot_retention_days: ranged_setting(
                map,
                "daily_snapshot_retention_days",
                "settings.daily_snapshot_retention_days",
                "daily_snapshot_retention_days",
                90,
                1,
                MAX_RETENTION_DAYS,
            )?,
            monthly_snapshot_retention_months: ranged_setting(
                map,
                "monthly_snapshot_retention_months",
                "settings.monthly_snapshot_retention_months",
                "monthly_snapshot_retention_months",
                12,
                1,
                MAX_MONTHS,
            )?,
            settings_revision: ranged_setting(
                map,
                "settings_revision",
                "settings.settings_revision",
                "settings_revision",
                1,
                1,
                MAX_SETTINGS_REVISION,
            )?,
            burst_seconds: ranged_setting(
                map,
                "burst_seconds",
                "settings.burst_seconds",
                "burst_seconds",
                60,
                1,
                MAX_BURST_SECONDS,
            )?,
            half_life_days: ranged_setting(
                map,
                "half_life_days",
                "settings.half_life_days",
                "half_life_days",
                30,
                1,
                MAX_HALF_LIFE_DAYS,
            )?,
            high_frequency: match map.get("high_frequency") {
                Some(raw) => HighFrequencyThresholds::from_value(raw)?,
                None => HighFrequencyThresholds::default(),
            },
            max_context_entries: ranged_setting(
                map,
                "max_context_entries",
                "settings.max_context_entries",
                "max_context_entries",
                6,
                1,
                MAX_CONTEXT_ENTRIES,
            )?,
            max_context_chars: ranged_setting(
                map,
                "max_context_chars",
                "settings.max_context_chars",
                "max_context_chars",
                2_000,
                1,
                MAX_CONTEXT_CHARS,
            )?,
            integrity_check_max_age_days: ranged_setting(
                map,
                "integrity_check_max_age_days",
                "settings.integrity_check_max_age_days",
                "integrity_check_max_age_days",
                7,
                1,
                MAX_INTEGRITY_AGE_DAYS,
            )?,
            time_zone: time_zone_setting(map)?,
        };
        settings.validate()?;
        Ok(settings)
    }

    /// Canonical hash of the whole persisted payload.
    ///
    /// `settings_revision` is included: every accepted settings write
    /// invalidates dependent snapshots and cursors instead of reusing a result
    /// produced under an earlier revision.
    #[must_use]
    pub fn settings_hash(&self) -> String {
        // The payload contains only JSON primitives, so canonical serialisation
        // cannot fail; the fallback keeps this accessor total without panicking.
        let canonical = canonical_json(&self.to_value()).unwrap_or_else(|_| String::from("{}"));
        format!("sha256:{}", sha256_hex(&canonical))
    }

    /// Validate a partial update and return a new, revision-bumped settings.
    pub fn with_patch(&self, patch: &Value) -> Result<Self> {
        merge_memory_settings(self, patch)
    }
}

/// Return the merged settings; every accepted update bumps `settings_revision`.
pub fn merge_memory_settings(current: &MemorySettings, patch: &Value) -> Result<MemorySettings> {
    let Value::Object(patch_map) = patch else {
        return Err(IwError::validation(
            "settings",
            "settings patch must be an object",
        ));
    };
    if patch_map.is_empty() {
        return Err(IwError::validation(
            "settings",
            "settings patch must change at least one setting",
        ));
    }
    let unknown = unknown_keys(patch_map, &PATCH_KEYS);
    if !unknown.is_empty() {
        return Err(IwError::validation("settings", "unknown memory setting")
            .with_detail("unknown", json!(unknown)));
    }
    let mut merged = match current.to_value() {
        Value::Object(map) => map,
        _ => {
            return Err(IwError::internal(
                "memory settings payload must be an object",
            ))
        }
    };
    merged.remove("version");
    let revision = current.settings_revision.checked_add(1).ok_or_else(|| {
        IwError::validation(
            "settings.settings_revision",
            "settings revision is out of range",
        )
    })?;
    merged.insert("settings_revision".to_owned(), json!(revision));
    for (key, raw) in patch_map {
        let value = match key.as_str() {
            "demand_collection_enabled" | "store_query_text" | "session_preference_candidates" => {
                match raw {
                    Value::Bool(value) => Value::Bool(*value),
                    _ => {
                        return Err(IwError::validation(
                            format!("settings.{key}"),
                            format!("{key} must be a boolean"),
                        ));
                    }
                }
            }
            "high_frequency" => HighFrequencyThresholds::from_value(raw)?.to_value(),
            "time_zone" => {
                let Value::String(value) = raw else {
                    return Err(IwError::validation(
                        "settings.time_zone",
                        "time_zone must be text",
                    ));
                };
                let cleaned = value.trim();
                if cleaned.is_empty() {
                    return Err(IwError::validation(
                        "settings.time_zone",
                        "time_zone must be text",
                    ));
                }
                let _ = resolve_time_zone(cleaned)?;
                Value::String(cleaned.to_owned())
            }
            _ => raw.clone(),
        };
        merged.insert(key.clone(), value);
    }
    merged.insert("version".to_owned(), json!(MEMORY_SETTINGS_VERSION));
    MemorySettings::from_value(&Value::Object(merged))
}

/// Load settings; a missing/corrupt payload falls back to the safe defaults.
///
/// A database failure is returned as a stable `storage_error` instead of being
/// hidden behind defaults.
pub fn load_memory_settings(conn: &Connection) -> Result<MemorySettings> {
    let Some(text) = read_metadata(conn, MEMORY_SETTINGS_KEY)? else {
        return Ok(MemorySettings::default());
    };
    match serde_json::from_str::<Value>(&text) {
        Ok(value) => Ok(MemorySettings::from_value(&value).unwrap_or_default()),
        Err(_) => Ok(MemorySettings::default()),
    }
}

/// Persist the full payload canonically in the caller's transaction.
pub fn save_memory_settings(tx: &Transaction<'_>, settings: &MemorySettings) -> Result<()> {
    settings.validate()?;
    let encoded = canonical_json(&settings.to_value())?;
    write_metadata(tx, MEMORY_SETTINGS_KEY, &encoded)
}

/// Return the API/DTO payload (non-sensitive settings plus `settings_hash`).
#[must_use]
pub fn memory_settings_payload(settings: &MemorySettings) -> Value {
    let mut payload = settings.to_value();
    if let Value::Object(map) = &mut payload {
        map.insert(
            "settings_hash".to_owned(),
            Value::String(settings.settings_hash()),
        );
    }
    payload
}

/// Result of one atomic settings update.
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsUpdate {
    pub settings: MemorySettings,
    pub snapshots_marked_stale: usize,
    pub cursors_removed: usize,
    pub outbox_sequence: Option<i64>,
}

/// Merge, persist, audit, invalidate and enqueue one settings change atomically.
///
/// This is the combination helper later milestones use; it never opens its own
/// transaction and is not wired into the core facade yet. Every statement runs
/// in the caller's transaction, so a failure leaves neither a new revision nor a
/// half-invalidated snapshot/cursor set behind.
pub fn apply_memory_settings_update(
    tx: &Transaction<'_>,
    current: &MemorySettings,
    patch: &Value,
    actor: &str,
    now: DateTime<Utc>,
) -> Result<SettingsUpdate> {
    let updated = merge_memory_settings(current, patch)?;
    save_memory_settings(tx, &updated)?;

    if updated.demand_collection_enabled && !current.demand_collection_enabled {
        record_settings_audit(
            tx,
            "collection_enabled",
            actor,
            None,
            None,
            &Map::new(),
            now,
        )?;
    } else if current.demand_collection_enabled && !updated.demand_collection_enabled {
        record_settings_audit(
            tx,
            "collection_disabled",
            actor,
            None,
            None,
            &Map::new(),
            now,
        )?;
    }
    if updated.store_query_text && !current.store_query_text {
        record_settings_audit(
            tx,
            "query_text_enabled",
            actor,
            None,
            None,
            &Map::new(),
            now,
        )?;
    }
    // The candidate derivation gate is audited on both transitions; the row
    // carries no labels, titles or session content.
    if updated.session_preference_candidates && !current.session_preference_candidates {
        record_settings_audit(
            tx,
            "session_preference_candidates_enabled",
            actor,
            None,
            None,
            &Map::new(),
            now,
        )?;
    } else if current.session_preference_candidates && !updated.session_preference_candidates {
        record_settings_audit(
            tx,
            "session_preference_candidates_disabled",
            actor,
            None,
            None,
            &Map::new(),
            now,
        )?;
    }
    let mut details = Map::new();
    details.insert(
        "settings_revision".to_owned(),
        json!(updated.settings_revision),
    );
    details.insert(
        "operation".to_owned(),
        Value::String("update_memory_settings".to_owned()),
    );
    record_settings_audit(
        tx,
        "settings_update",
        actor,
        Some("memory_settings"),
        Some(MEMORY_SETTINGS_KEY),
        &details,
        now,
    )?;

    // The payload is preserved; later snapshots milestones may enrich the
    // coverage reason, but a readable snapshot must never survive a settings
    // revision.
    let snapshots_marked_stale = tx
        .execute(
            "UPDATE memory_snapshots SET state = 'stale', stale_at = ?1 \
             WHERE state = 'ready'",
            params![ts_to_micros(now)],
        )
        .map_err(|error| storage_error("failed to invalidate memory snapshots", &error))?;
    // Cursors are bound to the previous settings hash.
    let cursors_removed = tx
        .execute("DELETE FROM memory_cursors", [])
        .map_err(|error| storage_error("failed to invalidate memory cursors", &error))?;

    let mut payload = Map::new();
    payload.insert(
        "settings_revision".to_owned(),
        json!(updated.settings_revision),
    );
    let mut watermark = Map::new();
    watermark.insert(
        "settings_revision".to_owned(),
        json!(updated.settings_revision),
    );
    watermark.insert(
        "settings_hash".to_owned(),
        Value::String(updated.settings_hash()),
    );
    let outbox_sequence = MemoryOutbox.append(
        tx,
        OutboxAppend {
            aggregate_type: "memory_settings",
            aggregate_id: MEMORY_SETTINGS_KEY,
            operation: "update",
            payload: Some(&payload),
            watermark: Some(&watermark),
        },
        now,
    )?;
    Ok(SettingsUpdate {
        settings: updated,
        snapshots_marked_stale,
        cursors_removed,
        outbox_sequence,
    })
}

fn record_settings_audit(
    tx: &Transaction<'_>,
    operation: &str,
    actor: &str,
    target_kind: Option<&str>,
    target_id: Option<&str>,
    details: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<()> {
    let actor = actor.trim();
    if actor.is_empty() || actor.chars().count() > 64 {
        return Err(IwError::validation(
            "actor",
            "audit actor must be 1-64 characters",
        ));
    }
    let details_json = canonical_json(&Value::Object(details.clone()))?;
    tx.execute(
        "INSERT INTO memory_audit(\
         id, operation, actor, outcome, target_kind, target_id, details_json, created_at\
         ) VALUES (?1, ?2, ?3, 'ok', ?4, ?5, ?6, ?7)",
        params![
            Uuid::now_v7().to_string(),
            operation,
            actor,
            target_kind,
            target_id,
            details_json,
            ts_to_micros(now),
        ],
    )
    .map_err(|error| storage_error("failed to record a memory settings audit", &error))?;
    Ok(())
}

fn unknown_keys(map: &Map<String, Value>, allowed: &[&str]) -> Vec<String> {
    let mut unknown: Vec<String> = map
        .keys()
        .filter(|key| !allowed.contains(&key.as_str()))
        .cloned()
        .collect();
    unknown.sort();
    unknown
}

fn uint_setting(raw: &Value, field: &str, name: &str) -> Result<u32> {
    let Value::Number(number) = raw else {
        return Err(IwError::validation(
            field,
            format!("{name} must be an integer"),
        ));
    };
    let Some(value) = number.as_u64() else {
        return Err(IwError::validation(
            field,
            format!("{name} must be an integer"),
        ));
    };
    u32::try_from(value)
        .map_err(|_| IwError::validation(field, format!("{name} must be an integer")))
}

fn ranged_setting(
    map: &Map<String, Value>,
    key: &str,
    field: &str,
    name: &str,
    default: u32,
    minimum: u32,
    maximum: u32,
) -> Result<u32> {
    match map.get(key) {
        None => Ok(default),
        Some(raw) => {
            let value = uint_setting(raw, field, name)?;
            check_range(value, field, name, minimum, maximum)?;
            Ok(value)
        }
    }
}

fn check_range(value: u32, field: &str, name: &str, minimum: u32, maximum: u32) -> Result<()> {
    if !(minimum..=maximum).contains(&value) {
        return Err(IwError::validation(
            field,
            format!("{name} must be between {minimum} and {maximum}"),
        )
        .with_detail("minimum", minimum)
        .with_detail("maximum", maximum));
    }
    Ok(())
}

fn bool_setting(map: &Map<String, Value>, key: &str, default: bool) -> Result<bool> {
    match map.get(key) {
        None => Ok(default),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(IwError::validation(
            format!("settings.{key}"),
            format!("{key} must be a boolean"),
        )),
    }
}

fn version_setting(map: &Map<String, Value>) -> Result<u32> {
    match map.get("version") {
        None => Ok(MEMORY_SETTINGS_VERSION),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(raw) if raw == u64::from(MEMORY_SETTINGS_VERSION) => Ok(MEMORY_SETTINGS_VERSION),
            Some(_) => Err(IwError::validation(
                "settings.version",
                "unsupported memory settings version",
            )
            .with_detail("supported", MEMORY_SETTINGS_VERSION)),
            None => Err(IwError::validation(
                "settings.version",
                "version must be an integer",
            )),
        },
        Some(_) => Err(IwError::validation(
            "settings.version",
            "version must be an integer",
        )),
    }
}

fn time_zone_setting(map: &Map<String, Value>) -> Result<String> {
    match map.get("time_zone") {
        None => Ok("system".to_owned()),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(value.clone()),
        Some(_) => Err(IwError::validation(
            "settings.time_zone",
            "time_zone must be text",
        )),
    }
}
