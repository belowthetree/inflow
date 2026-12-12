//! Pipeline settings validation and `app_metadata` persistence (T1).
//!
//! Settings live in the existing `app_metadata` table under
//! [`PIPELINE_SETTINGS_KEY`], so no pipeline-specific DDL is needed. The wire
//! shape is the frozen [`PipelineSettings`] contract: `version = 1`, a global
//! `enabled` flag and one entry per declared stage, in definition order.
//!
//! ## Two different failure policies
//!
//! * [`save_settings`] is the explicit user write: it strictly rejects an
//!   unknown version, an unknown/duplicate/missing stage, an unknown option, a
//!   value of the wrong kind and an out-of-range value. Nothing is persisted on
//!   error.
//! * [`load_settings`] is the background read: a missing row means the defaults,
//!   while unreadable or invalid stored JSON fails **closed** — the pipeline is
//!   globally disabled and every stage is disabled, so a corrupt setting can
//!   never widen what an Agent stage is allowed to do. A genuine database error
//!   is still returned.
//!
//! Missing options inside an otherwise well-formed stage are filled from the
//! definition defaults. This keeps an older saved payload usable when a new
//! option is added to a stage; unknown options are still rejected.
//!
//! Missing *stages* are filled the same way, but only for a payload that
//! predates the stage: the declared stages it does know must be a prefix of the
//! declared list in ordinal order. An empty list or a hole in the middle is
//! corrupt, not old, and still fails closed.

use std::collections::{BTreeMap, BTreeSet};

use rusqlite::Transaction;

use inflow_domain::{IwError, Result};
use inflow_storage::db::{read_metadata, write_metadata, Db};

use crate::contracts::{
    PipelineOptionDefinition, PipelineOptionKind, PipelineSettingValue, PipelineSettings,
    PipelineSettingsView, PipelineStageSetting, StageDefinition, PIPELINE_SETTINGS_VERSION,
};

/// `app_metadata` key holding the persisted pipeline settings.
pub const PIPELINE_SETTINGS_KEY: &str = "pipeline_settings";

/// Largest accepted text option value (no built-in stage currently uses one).
const MAX_OPTION_TEXT_CHARS: usize = 500;

/// Build the default settings for `definitions`.
///
/// The pipeline and every declared stage are enabled; every option starts at
/// its declared default. Stages are ordered by ordinal (then id, to stay
/// deterministic if a caller passes duplicate ordinals).
#[must_use]
pub fn default_settings(definitions: &[StageDefinition]) -> PipelineSettings {
    PipelineSettings {
        version: PIPELINE_SETTINGS_VERSION,
        enabled: true,
        stages: sorted_definitions(definitions)
            .into_iter()
            .map(default_stage_setting)
            .collect(),
    }
}

/// One enabled stage populated with the declared option defaults.
#[must_use]
pub fn default_stage_setting(definition: &StageDefinition) -> PipelineStageSetting {
    PipelineStageSetting {
        id: definition.id.clone(),
        enabled: true,
        options: definition
            .options
            .iter()
            .map(|option| (option.key.clone(), option.default.clone()))
            .collect(),
    }
}

/// The fail-closed settings used when a stored payload is unusable.
///
/// All declared stages keep their default options but are disabled, and the
/// global switch is off. Callers may still render this as a normal view; the
/// important property is that no Agent work can run.
#[must_use]
pub fn fail_closed_settings(definitions: &[StageDefinition]) -> PipelineSettings {
    let mut settings = default_settings(definitions);
    settings.enabled = false;
    for stage in &mut settings.stages {
        stage.enabled = false;
    }
    settings
}

/// Strictly validate `settings` against `definitions`.
///
/// Returns the canonical form: stages ordered by ordinal, every declared option
/// present, and missing options filled from defaults. The input is not mutated.
///
/// # Errors
///
/// `validation_error` for a non-1 version, an unknown/duplicate/missing stage,
/// an unknown option, a value of the wrong kind or an out-of-range value.
pub fn validate_settings(
    settings: &PipelineSettings,
    definitions: &[StageDefinition],
) -> Result<PipelineSettings> {
    if settings.version != PIPELINE_SETTINGS_VERSION {
        return Err(IwError::validation(
            "version",
            format!("pipeline settings version must be {PIPELINE_SETTINGS_VERSION}"),
        )
        .with_detail("version", settings.version));
    }

    let declared: BTreeMap<&str, &StageDefinition> = definition_index(definitions)?;
    let mut seen_stages: BTreeSet<&str> = BTreeSet::new();
    for stage in &settings.stages {
        if !declared.contains_key(stage.id.as_str()) {
            return Err(IwError::validation(
                "stage_id",
                format!("unknown pipeline stage '{}'", stage.id),
            )
            .with_detail("stage_id", stage.id.clone()));
        }
        if !seen_stages.insert(stage.id.as_str()) {
            return Err(IwError::validation(
                "stage_id",
                format!("pipeline stage '{}' appears more than once", stage.id),
            )
            .with_detail("stage_id", stage.id.clone()));
        }
    }
    let missing: Vec<String> = declared
        .keys()
        .filter(|id| !seen_stages.contains(**id))
        .map(|id| (*id).to_owned())
        .collect();
    if !missing.is_empty() {
        return Err(IwError::validation(
            "stages",
            "pipeline settings must describe every declared stage",
        )
        .with_detail("missing", missing));
    }

    let mut stages = Vec::with_capacity(declared.len());
    for definition in sorted_definitions(definitions) {
        // Presence was checked above, so this lookup cannot miss.
        let Some(stored) = settings
            .stages
            .iter()
            .find(|stage| stage.id == definition.id)
        else {
            return Err(IwError::validation(
                "stages",
                "pipeline settings must describe every declared stage",
            )
            .with_detail("missing", definition.id.clone()));
        };
        let mut options: BTreeMap<String, PipelineSettingValue> = definition
            .options
            .iter()
            .map(|option| (option.key.clone(), option.default.clone()))
            .collect();
        for (key, value) in &stored.options {
            let Some(option) = definition.options.iter().find(|option| option.key == *key) else {
                return Err(IwError::validation(
                    "stage_options",
                    format!(
                        "stage '{}' does not declare option '{}'",
                        definition.id, key
                    ),
                )
                .with_detail("stage_id", definition.id.clone())
                .with_detail("option", key.clone()));
            };
            validate_option_value(definition, option, value)?;
            options.insert(key.clone(), value.clone());
        }
        stages.push(PipelineStageSetting {
            id: definition.id.clone(),
            enabled: stored.enabled,
            options,
        });
    }

    Ok(PipelineSettings {
        version: PIPELINE_SETTINGS_VERSION,
        enabled: settings.enabled,
        stages,
    })
}

/// Persist `settings` after strict validation.
///
/// The stored JSON is the canonical form returned by [`validate_settings`], so
/// a setting save is also a normalisation. Nothing is written when validation
/// fails.
///
/// # Errors
///
/// The validation errors of [`validate_settings`] plus `storage_error` when the
/// upsert fails.
pub fn save_settings(
    db: &Db,
    settings: &PipelineSettings,
    definitions: &[StageDefinition],
) -> Result<PipelineSettings> {
    let validated = validate_settings(settings, definitions)?;
    db.write(|transaction| save_settings_in(transaction, &validated))?;
    Ok(validated)
}

/// Write already-validated settings inside the caller's transaction.
///
/// The caller owns the transaction boundary, so a pipeline-settings write can
/// commit atomically with the rows it describes. `settings` is stored verbatim:
/// callers must pass the canonical form returned by [`validate_settings`] when
/// the payload came from user input.
///
/// # Errors
///
/// `internal_error` when the payload cannot be encoded, `storage_error` when the
/// upsert fails.
pub fn save_settings_in(transaction: &Transaction<'_>, settings: &PipelineSettings) -> Result<()> {
    let encoded = serde_json::to_string(settings).map_err(|error| {
        IwError::internal(format!("failed to encode pipeline settings: {error}"))
    })?;
    write_metadata(transaction, PIPELINE_SETTINGS_KEY, &encoded)
}

/// Load persisted settings for background use.
///
/// A missing row returns [`default_settings`]. Unreadable JSON, a non-object
/// payload, an unknown version or an invalid field returns
/// [`fail_closed_settings`] instead of an error. A database failure is returned
/// as a `storage_error` so it is not mistaken for a corrupt setting.
///
/// # Errors
///
/// `storage_error` when the `app_metadata` row cannot be read at all.
pub fn load_settings(db: &Db, definitions: &[StageDefinition]) -> Result<PipelineSettings> {
    let stored = db.read(|connection| read_metadata(connection, PIPELINE_SETTINGS_KEY))?;
    Ok(match stored {
        None => default_settings(definitions),
        Some(raw) => decode_stored(&raw, definitions),
    })
}

/// Load settings and wrap them in the wire view used by the settings page.
///
/// Corrupt stored settings are rendered fail-closed (see [`load_settings`]),
/// never as a permissive default.
///
/// # Errors
///
/// `storage_error` when the settings row cannot be read.
pub fn settings_view(db: &Db, definitions: &[StageDefinition]) -> Result<PipelineSettingsView> {
    let settings = load_settings(db, definitions)?;
    Ok(PipelineSettingsView {
        settings,
        definitions: sorted_definitions(definitions)
            .into_iter()
            .cloned()
            .collect(),
    })
}

fn decode_stored(raw: &str, definitions: &[StageDefinition]) -> PipelineSettings {
    let parsed: std::result::Result<PipelineSettings, _> = serde_json::from_str(raw);
    match parsed {
        Ok(settings) => {
            // Additive stages (for example `semantic_index`) must not invalidate
            // an older payload. Stages the payload predates get their enabled
            // defaults; an unknown/duplicate stage, or a gap that is not simply
            // "older", still fails validation and falls back to the fail-closed
            // snapshot.
            let settings = with_missing_stage_defaults(settings, definitions);
            validate_settings(&settings, definitions)
                .unwrap_or_else(|_| fail_closed_settings(definitions))
        }
        Err(_) => fail_closed_settings(definitions),
    }
}

/// Fill stages that the stored payload predates with their declared defaults.
///
/// Only a payload that is a prefix of the declared stage list in ordinal order
/// is widened: every declared stage up to the newest stage the payload knows
/// must already be present, and only stages after it may be missing. Any other
/// gap (an empty list, a hole in the middle) is corruption rather than age, so
/// the payload is returned untouched and strict validation keeps failing closed
/// — a damaged setting must never widen what an Agent stage is allowed to do.
fn with_missing_stage_defaults(
    settings: PipelineSettings,
    definitions: &[StageDefinition],
) -> PipelineSettings {
    let ordered = sorted_definitions(definitions);
    let present: BTreeSet<&str> = settings
        .stages
        .iter()
        .map(|stage| stage.id.as_str())
        .collect();
    let Some(newest_known) = ordered
        .iter()
        .rposition(|definition| present.contains(definition.id.as_str()))
    else {
        // No declared stage at all: an empty list or only unknown ids. Strict
        // validation rejects both.
        return settings;
    };
    if ordered[..=newest_known]
        .iter()
        .any(|definition| !present.contains(definition.id.as_str()))
    {
        return settings;
    }
    let missing: Vec<&StageDefinition> = ordered[newest_known + 1..]
        .iter()
        .copied()
        .filter(|definition| !present.contains(definition.id.as_str()))
        .collect();
    if missing.is_empty() {
        return settings;
    }
    let mut stages = settings.stages;
    stages.extend(missing.into_iter().map(default_stage_setting));
    PipelineSettings { stages, ..settings }
}

fn definition_index(definitions: &[StageDefinition]) -> Result<BTreeMap<&str, &StageDefinition>> {
    let mut index: BTreeMap<&str, &StageDefinition> = BTreeMap::new();
    let mut ordinals = BTreeSet::new();
    for definition in definitions {
        if index.insert(definition.id.as_str(), definition).is_some() {
            return Err(IwError::validation(
                "stage_id",
                format!(
                    "stage definition '{}' is declared more than once",
                    definition.id
                ),
            )
            .with_detail("stage_id", definition.id.clone()));
        }
        if !ordinals.insert(definition.ordinal) {
            return Err(IwError::validation(
                "ordinal",
                format!(
                    "stage definition ordinal {} is declared more than once",
                    definition.ordinal
                ),
            )
            .with_detail("ordinal", definition.ordinal));
        }
    }
    Ok(index)
}

fn sorted_definitions(definitions: &[StageDefinition]) -> Vec<&StageDefinition> {
    let mut sorted: Vec<&StageDefinition> = definitions.iter().collect();
    sorted.sort_by(|left, right| {
        left.ordinal
            .cmp(&right.ordinal)
            .then_with(|| left.id.cmp(&right.id))
    });
    sorted
}

fn validate_option_value(
    definition: &StageDefinition,
    option: &PipelineOptionDefinition,
    value: &PipelineSettingValue,
) -> Result<()> {
    let mismatch = |expected: &str| {
        IwError::validation(
            "stage_options",
            format!(
                "stage '{}' option '{}' must be {expected}",
                definition.id, option.key
            ),
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone())
        .with_detail("expected", expected.to_owned())
    };

    match (&option.kind, value) {
        (PipelineOptionKind::Boolean, PipelineSettingValue::Bool(_)) => Ok(()),
        (PipelineOptionKind::Integer, PipelineSettingValue::Number(number)) => {
            if !number.is_finite() || number.fract() != 0.0 {
                return Err(mismatch("an integer"));
            }
            check_bounds(definition, option, *number)
        }
        (PipelineOptionKind::Number, PipelineSettingValue::Number(number)) => {
            if !number.is_finite() {
                return Err(mismatch("a finite number"));
            }
            check_bounds(definition, option, *number)
        }
        (PipelineOptionKind::Text, PipelineSettingValue::Text(text)) => {
            if text.contains('\0') {
                return Err(IwError::validation(
                    "stage_options",
                    format!(
                        "stage '{}' option '{}' must not contain a NUL byte",
                        definition.id, option.key
                    ),
                )
                .with_detail("stage_id", definition.id.clone())
                .with_detail("option", option.key.clone()));
            }
            if text.chars().count() > MAX_OPTION_TEXT_CHARS {
                return Err(IwError::validation(
                    "stage_options",
                    format!(
                        "stage '{}' option '{}' must be at most 500 characters",
                        definition.id, option.key
                    ),
                )
                .with_detail("stage_id", definition.id.clone())
                .with_detail("option", option.key.clone()));
            }
            Ok(())
        }
        _ => Err(mismatch(match option.kind {
            PipelineOptionKind::Boolean => "a boolean",
            PipelineOptionKind::Integer => "an integer",
            PipelineOptionKind::Number => "a finite number",
            PipelineOptionKind::Text => "text",
        })),
    }
}

fn check_bounds(
    definition: &StageDefinition,
    option: &PipelineOptionDefinition,
    value: f64,
) -> Result<()> {
    if option.min.is_some_and(|min| value < min) || option.max.is_some_and(|max| value > max) {
        return Err(IwError::validation(
            "stage_options",
            format!(
                "stage '{}' option '{}' is outside its allowed range",
                definition.id, option.key
            ),
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone())
        .with_detail("min", option.min)
        .with_detail("max", option.max));
    }
    Ok(())
}
