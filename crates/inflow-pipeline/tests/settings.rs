//! Pipeline settings: defaults, strict validation, round-trip, fail-closed load.
//!
//! All databases live under `inflow_testkit::TempDataDir`; no real user data is
//! touched.

use std::path::PathBuf;

use inflow_domain::{ErrorCode, IwError};
use inflow_pipeline::contracts::{
    PipelineSettingValue, PipelineSettings, PipelineStageSetting, PIPELINE_SETTINGS_VERSION,
};
use inflow_pipeline::registry::builtin_definitions;
use inflow_pipeline::settings::{
    default_settings, fail_closed_settings, load_settings, save_settings, settings_view,
    validate_settings, PIPELINE_SETTINGS_KEY,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;

fn fixture() -> (TempDataDir, PathBuf, Db) {
    let dir = TempDataDir::new();
    let path = dir.path().join("infoworld.db");
    let db = Db::open(&path).expect("open fresh database");
    (dir, path, db)
}

fn option<'a>(
    settings: &'a PipelineSettings,
    stage_id: &str,
    key: &str,
) -> &'a PipelineSettingValue {
    settings
        .stages
        .iter()
        .find(|stage| stage.id == stage_id)
        .expect("declared stage")
        .options
        .get(key)
        .expect("declared option")
}

fn stage_setting<'a>(settings: &'a PipelineSettings, stage_id: &str) -> &'a PipelineStageSetting {
    settings
        .stages
        .iter()
        .find(|stage| stage.id == stage_id)
        .expect("declared stage")
}

fn mutate(
    settings: &PipelineSettings,
    change: impl FnOnce(&mut PipelineSettings),
) -> PipelineSettings {
    let mut changed = settings.clone();
    change(&mut changed);
    changed
}

fn replace_option(
    settings: &mut PipelineSettings,
    stage_id: &str,
    key: &str,
    value: PipelineSettingValue,
) {
    let stage = settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == stage_id)
        .expect("declared stage");
    stage.options.insert(key.to_owned(), value);
}

fn raw_write(db: &Db, value: &str) {
    db.write(|transaction| {
        transaction
            .execute(
                "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (PIPELINE_SETTINGS_KEY, value),
            )
            .map_err(|error| IwError::storage(format!("write raw settings: {error}")))?;
        Ok(())
    })
    .expect("write raw settings");
}

#[test]
fn defaults_enable_every_builtin_stage_with_definition_defaults() {
    let definitions = builtin_definitions();
    let settings = default_settings(&definitions);

    assert_eq!(settings.version, PIPELINE_SETTINGS_VERSION);
    assert!(settings.enabled);
    let ids: Vec<&str> = settings
        .stages
        .iter()
        .map(|stage| stage.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "semantic_classification",
            "relation_build",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ]
    );
    assert!(settings.stages.iter().all(|stage| stage.enabled));
    assert_eq!(
        option(&settings, "semantic_classification", "max_tags"),
        &PipelineSettingValue::Number(8.0)
    );
    assert_eq!(
        option(&settings, "semantic_classification", "allow_cloud"),
        &PipelineSettingValue::Bool(true)
    );
    assert_eq!(
        option(&settings, "relation_build", "min_score"),
        &PipelineSettingValue::Number(0.4)
    );
    assert_eq!(
        option(&settings, "relation_build", "max_candidates"),
        &PipelineSettingValue::Number(50.0)
    );
    assert_eq!(
        option(&settings, "narrative_update", "max_narratives"),
        &PipelineSettingValue::Number(4.0)
    );
    assert_eq!(
        option(&settings, "narrative_update", "max_items"),
        &PipelineSettingValue::Number(12.0)
    );
    assert_eq!(
        option(&settings, "narrative_update", "max_purpose_chars"),
        &PipelineSettingValue::Number(2000.0)
    );
    assert_eq!(
        option(&settings, "narrative_update", "allow_cloud"),
        &PipelineSettingValue::Bool(true)
    );

    let validated = validate_settings(&settings, &definitions).expect("defaults are valid");
    assert_eq!(validated, settings);
}

#[test]
fn save_load_round_trip_and_reopen() {
    let (dir, path, db) = fixture();
    let definitions = builtin_definitions();
    let base = default_settings(&definitions);
    let changed = mutate(&base, |settings| {
        replace_option(
            settings,
            "semantic_classification",
            "max_tags",
            PipelineSettingValue::Number(5.0),
        );
        replace_option(
            settings,
            "semantic_classification",
            "allow_cloud",
            PipelineSettingValue::Bool(true),
        );
        replace_option(
            settings,
            "relation_build",
            "min_score",
            PipelineSettingValue::Number(0.7),
        );
        stage_setting_mut(settings, "narrative_update").enabled = false;
    });

    let saved = save_settings(&db, &changed, &definitions).expect("save settings");
    let loaded = load_settings(&db, &definitions).expect("load settings");
    assert_eq!(loaded, saved);
    assert_eq!(loaded, changed);
    assert_eq!(
        option(&loaded, "semantic_classification", "max_tags"),
        &PipelineSettingValue::Number(5.0)
    );
    assert!(!stage_setting(&loaded, "narrative_update").enabled);

    let view = settings_view(&db, &definitions).expect("settings view");
    assert_eq!(view.settings, loaded);
    assert_eq!(view.definitions, definitions);

    drop(db);
    let reopened = Db::open(&path).expect("reopen database");
    let after_reopen = load_settings(&reopened, &definitions).expect("load after reopen");
    assert_eq!(after_reopen, changed);
    drop(reopened);
    drop(dir);
}

#[test]
fn missing_row_loads_defaults() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let loaded = load_settings(&db, &definitions).expect("load defaults");
    assert_eq!(loaded, default_settings(&definitions));
    drop(db);
    drop(dir);
}

#[test]
fn older_payload_without_a_new_stage_gets_its_enabled_defaults() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let mut older = default_settings(&definitions);
    older
        .stages
        .retain(|stage| stage.id != "semantic_index" && stage.id != "folder_synthesis");
    let encoded = serde_json::to_string(&older).expect("encode the older payload");
    db.write(|transaction| {
        inflow_storage::db::write_metadata(transaction, PIPELINE_SETTINGS_KEY, &encoded)
    })
    .expect("store the older payload");

    let loaded = load_settings(&db, &definitions).expect("load the older payload");
    let semantic = loaded
        .stages
        .iter()
        .find(|stage| stage.id == "semantic_index")
        .expect("the additive stage is filled in");
    assert!(semantic.enabled);
    assert_eq!(
        semantic.options.get("max_narratives"),
        Some(&PipelineSettingValue::Number(20.0))
    );
    assert_eq!(
        semantic.options.get("index_narratives"),
        Some(&PipelineSettingValue::Bool(true))
    );
    drop(db);
    drop(dir);
}

#[test]
fn a_payload_missing_a_middle_stage_still_fails_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let mut holed = default_settings(&definitions);
    holed.stages.retain(|stage| stage.id != "relation_build");
    let encoded = serde_json::to_string(&holed).expect("encode the holed payload");
    raw_write(&db, &encoded);

    let loaded = load_settings(&db, &definitions).expect("load the holed payload");
    assert_eq!(
        loaded,
        fail_closed_settings(&definitions),
        "a hole before the newest known stage is corruption, not an older payload"
    );
    drop(db);
    drop(dir);
}

#[test]
fn an_empty_stage_list_still_fails_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    raw_write(&db, r#"{"version":1,"enabled":true,"stages":[]}"#);

    let loaded = load_settings(&db, &definitions).expect("load the empty payload");
    assert_eq!(
        loaded,
        fail_closed_settings(&definitions),
        "an empty stage list must never widen the pipeline"
    );
    drop(db);
    drop(dir);
}

#[test]
fn invalid_settings_are_rejected() {
    let definitions = builtin_definitions();
    let base = default_settings(&definitions);

    let cases: Vec<(&str, PipelineSettings)> = vec![
        ("version", mutate(&base, |settings| settings.version = 2)),
        (
            "unknown stage",
            mutate(&base, |settings| {
                settings.stages.push(PipelineStageSetting {
                    id: "unknown_stage".to_owned(),
                    enabled: true,
                    options: Default::default(),
                });
            }),
        ),
        (
            "duplicate stage",
            mutate(&base, |settings| {
                let duplicate = settings.stages[0].clone();
                settings.stages.push(duplicate);
            }),
        ),
        (
            "missing stage",
            mutate(&base, |settings| {
                settings.stages.pop();
            }),
        ),
        (
            "unknown option",
            mutate(&base, |settings| {
                stage_setting_mut(settings, "relation_build")
                    .options
                    .insert("mystery".to_owned(), PipelineSettingValue::Bool(true));
            }),
        ),
        (
            "wrong kind for integer",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "semantic_classification",
                    "max_tags",
                    PipelineSettingValue::Bool(true),
                );
            }),
        ),
        (
            "fractional integer",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "semantic_classification",
                    "max_tags",
                    PipelineSettingValue::Number(2.5),
                );
            }),
        ),
        (
            "above maximum",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "semantic_classification",
                    "max_tags",
                    PipelineSettingValue::Number(13.0),
                );
            }),
        ),
        (
            "below minimum",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "relation_build",
                    "min_score",
                    PipelineSettingValue::Number(-0.1),
                );
            }),
        ),
        (
            "text for boolean",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "semantic_classification",
                    "allow_cloud",
                    PipelineSettingValue::Text("yes".to_owned()),
                );
            }),
        ),
        (
            "max_purpose_chars below minimum",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "narrative_update",
                    "max_purpose_chars",
                    PipelineSettingValue::Number(99.0),
                );
            }),
        ),
        (
            "max_purpose_chars above maximum",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "narrative_update",
                    "max_purpose_chars",
                    PipelineSettingValue::Number(10001.0),
                );
            }),
        ),
        (
            "fractional max_purpose_chars",
            mutate(&base, |settings| {
                replace_option(
                    settings,
                    "narrative_update",
                    "max_purpose_chars",
                    PipelineSettingValue::Number(2000.5),
                );
            }),
        ),
    ];

    for (label, settings) in cases {
        let error = validate_settings(&settings, &definitions)
            .expect_err(&format!("{label} must be rejected"));
        assert_eq!(error.code(), ErrorCode::ValidationError, "{label}");
    }
}

#[test]
fn rejected_save_writes_nothing() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let base = default_settings(&definitions);
    let bad = mutate(&base, |settings| settings.version = 7);

    let error = save_settings(&db, &bad, &definitions).expect_err("invalid save");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    let loaded = load_settings(&db, &definitions).expect("load after rejected save");
    assert_eq!(loaded, base);
    drop(db);
    drop(dir);
}

#[test]
fn corrupt_stored_settings_fail_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    raw_write(&db, "{ this is not json");
    let loaded = load_settings(&db, &definitions).expect("load corrupt");
    assert_eq!(loaded, fail_closed_settings(&definitions));
    assert!(!loaded.enabled);
    assert_eq!(loaded.version, PIPELINE_SETTINGS_VERSION);
    assert_eq!(loaded.stages.len(), definitions.len());
    assert!(loaded.stages.iter().all(|stage| !stage.enabled));
    // The declared options are still present (at their defaults) so the UI can
    // render the disabled stages.
    assert_eq!(
        option(&loaded, "semantic_classification", "max_tags"),
        &PipelineSettingValue::Number(8.0)
    );

    let view = settings_view(&db, &definitions).expect("view corrupt");
    assert_eq!(view.settings, loaded);
    drop(db);
    drop(dir);
}

#[test]
fn unknown_stored_version_fails_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let future = mutate(&default_settings(&definitions), |settings| {
        settings.version = PIPELINE_SETTINGS_VERSION + 1;
    });
    let encoded = serde_json::to_string(&future).expect("encode future settings");
    raw_write(&db, &encoded);

    let loaded = load_settings(&db, &definitions).expect("load future version");
    assert_eq!(loaded, fail_closed_settings(&definitions));
    drop(db);
    drop(dir);
}

#[test]
fn unknown_wire_fields_fail_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let closed = fail_closed_settings(&definitions);

    // Unknown top-level field (deny_unknown_fields on PipelineSettings).
    let mut value =
        serde_json::to_value(default_settings(&definitions)).expect("serialize settings");
    value["mystery"] = serde_json::Value::Bool(true);
    raw_write(
        &db,
        &serde_json::to_string(&value).expect("encode unknown top-level field"),
    );
    let loaded = load_settings(&db, &definitions).expect("load unknown top-level field");
    assert_eq!(loaded, closed, "unknown top-level field must fail closed");

    // Unknown stage field (deny_unknown_fields on PipelineStageSetting).
    let mut value =
        serde_json::to_value(default_settings(&definitions)).expect("serialize settings");
    value["stages"][0]["mystery"] = serde_json::Value::from(1);
    raw_write(
        &db,
        &serde_json::to_string(&value).expect("encode unknown stage field"),
    );
    let loaded = load_settings(&db, &definitions).expect("load unknown stage field");
    assert_eq!(loaded, closed, "unknown stage field must fail closed");
    drop(db);
    drop(dir);
}

#[test]
fn structurally_invalid_stored_settings_fail_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let invalid = mutate(&default_settings(&definitions), |settings| {
        let duplicate = settings.stages[0].clone();
        settings.stages.push(duplicate);
    });
    let encoded = serde_json::to_string(&invalid).expect("encode invalid settings");
    raw_write(&db, &encoded);

    let loaded = load_settings(&db, &definitions).expect("load invalid");
    assert_eq!(loaded, fail_closed_settings(&definitions));
    drop(db);
    drop(dir);
}

#[test]
fn load_reports_database_errors_instead_of_fail_closed() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    db.write(|transaction| {
        transaction
            .execute_batch("DROP TABLE app_metadata")
            .map_err(|error| IwError::storage(format!("drop metadata: {error}")))?;
        Ok(())
    })
    .expect("drop app_metadata");

    let error = load_settings(&db, &definitions).expect_err("database error must propagate");
    assert_eq!(error.code(), ErrorCode::StorageError);
    drop(db);
    drop(dir);
}

#[test]
fn missing_option_is_filled_from_the_definition_default() {
    let definitions = builtin_definitions();
    let base = default_settings(&definitions);
    let without_option = mutate(&base, |settings| {
        stage_setting_mut(settings, "relation_build")
            .options
            .remove("min_score");
    });
    let validated = validate_settings(&without_option, &definitions)
        .expect("missing option is forward-compatible");
    assert_eq!(
        option(&validated, "relation_build", "min_score"),
        &PipelineSettingValue::Number(0.4)
    );
}

#[test]
fn stored_payload_missing_max_purpose_chars_loads_with_default_2000() {
    let (dir, _path, db) = fixture();
    let definitions = builtin_definitions();
    let older = mutate(&default_settings(&definitions), |settings| {
        stage_setting_mut(settings, "narrative_update")
            .options
            .remove("max_purpose_chars");
    });
    let encoded = serde_json::to_string(&older).expect("encode older options payload");
    raw_write(&db, &encoded);

    let loaded = load_settings(&db, &definitions).expect("load payload missing new option");
    assert!(loaded.enabled);
    assert!(stage_setting(&loaded, "narrative_update").enabled);
    assert_eq!(
        option(&loaded, "narrative_update", "max_purpose_chars"),
        &PipelineSettingValue::Number(2000.0)
    );
    drop(db);
    drop(dir);
}

#[test]
fn definitions_are_ordered_by_ordinal_regardless_of_input_order() {
    let mut definitions = builtin_definitions();
    definitions.reverse();
    let settings = default_settings(&definitions);
    let ordinals: Vec<u32> = definitions
        .iter()
        .map(|definition| definition.ordinal)
        .collect();
    assert_eq!(ordinals, [50, 40, 30, 20, 10]);
    let ids: Vec<&str> = settings
        .stages
        .iter()
        .map(|stage| stage.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "semantic_classification",
            "relation_build",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ]
    );
    let validated = validate_settings(&settings, &definitions).expect("valid");
    assert_eq!(validated, settings);
}

fn stage_setting_mut<'a>(
    settings: &'a mut PipelineSettings,
    stage_id: &str,
) -> &'a mut PipelineStageSetting {
    settings
        .stages
        .iter_mut()
        .find(|stage| stage.id == stage_id)
        .expect("declared stage")
}
