//! Parsing settings: validation, merge and `app_metadata` persistence.
//!
//! Every test uses a throw-away database under [`inflow_testkit::TempDataDir`]; no
//! real user data directory is touched and no configured program is executed.
//! Corrupt stored payloads are written through `Db::write` so the production
//! `load_settings` fallback path is exercised for real instead of being mocked.

use std::path::Path;

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError};
use inflow_parsing::{
    load_settings, merge_settings, save_settings, ParsingSettings, PARSING_SETTINGS_KEY,
    PARSING_SETTINGS_VERSION,
};
use inflow_storage::db::Db;
use inflow_testkit::TempDataDir;
use serde_json::{json, Map, Value};

fn temp_db() -> (TempDataDir, Db) {
    let directory = TempDataDir::new();
    let database = Db::open(directory.join("db.sqlite")).expect("open the temporary database");
    (directory, database)
}

fn patch(pairs: &[(&str, Value)]) -> JsonMap {
    let mut map = Map::new();
    for (key, value) in pairs {
        map.insert((*key).to_owned(), value.clone());
    }
    map
}

/// Non-default settings that fill every field with a distinguishable value.
fn custom_settings() -> ParsingSettings {
    ParsingSettings::default()
        .merge(&patch(&[
            ("ocr_engine", json!("windows")),
            (
                "tesseract_path",
                json!(r" C:\Program Files\Tesseract\tesseract.exe "),
            ),
            ("ocr_languages", json!(" eng+chi_sim ")),
            ("windows_ocr_language", json!(" zh-Hans-CN ")),
            ("asr_engine", json!(" whisper_cpp ")),
            (
                "asr_command",
                json!(r" C:\Program Files\Whisper\whisper-cli.exe "),
            ),
            ("asr_model", json!(r" C:\模型\ggml-small.bin ")),
            ("asr_language", json!(" en ")),
            ("faster_whisper_model", json!(" small ")),
            ("model_renderer", json!(" software ")),
            ("model_snapshot_size", json!(" 1024 ")),
            ("model_snapshot_views", json!(" sheet ")),
        ]))
        .expect("valid custom settings")
}

fn write_raw_metadata(database: &Db, value: &str) {
    database
        .write(|transaction| {
            transaction
                .execute(
                    "INSERT INTO app_metadata(key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    (PARSING_SETTINGS_KEY, value),
                )
                .map_err(|error| IwError::storage(format!("raw metadata write failed: {error}")))?;
            Ok(())
        })
        .expect("write the raw settings row");
}

fn read_raw_metadata(database: &Db) -> Option<String> {
    database
        .read(|connection| {
            let value: Option<String> = connection
                .query_row(
                    "SELECT value FROM app_metadata WHERE key = ?1",
                    (PARSING_SETTINGS_KEY,),
                    |row| row.get::<_, Option<String>>(0),
                )
                .map_err(|error| IwError::storage(format!("raw metadata read failed: {error}")))?;
            Ok(value)
        })
        .expect("read the raw settings row")
}

fn settings_row_count(database: &Db) -> i64 {
    database
        .read(|connection| {
            connection
                .query_row(
                    "SELECT COUNT(*) FROM app_metadata WHERE key = ?1",
                    (PARSING_SETTINGS_KEY,),
                    |row| row.get(0),
                )
                .map_err(|error| IwError::storage(format!("metadata count failed: {error}")))
        })
        .expect("count the settings row")
}

#[test]
fn defaults_match_the_frozen_twelve_field_settings_shape() {
    let settings = ParsingSettings::default();
    assert_eq!(settings.ocr_engine(), "auto");
    assert_eq!(settings.tesseract_path(), "");
    assert_eq!(settings.ocr_languages(), "chi_sim+eng");
    assert_eq!(settings.windows_ocr_language(), "");
    assert_eq!(settings.asr_engine(), "auto");
    assert_eq!(settings.asr_command(), "");
    assert_eq!(settings.asr_model(), "");
    assert_eq!(settings.asr_language(), "zh");
    assert_eq!(settings.faster_whisper_model(), "base");
    assert_eq!(settings.model_renderer(), "auto");
    assert_eq!(settings.model_snapshot_size(), "640");
    assert_eq!(settings.model_snapshot_views(), "single");
    assert_eq!(settings.model_snapshot_edge_px(), 640);
    assert_eq!(settings.model_snapshot_views(), "single");
    assert_eq!(
        settings,
        ParsingSettings::from_map(&JsonMap::new()).expect("empty map")
    );

    let map = settings.to_map();
    assert_eq!(map.len(), 12);
    let mut keys: Vec<&str> = map.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "asr_command",
            "asr_engine",
            "asr_language",
            "asr_model",
            "faster_whisper_model",
            "model_renderer",
            "model_snapshot_size",
            "model_snapshot_views",
            "ocr_engine",
            "ocr_languages",
            "tesseract_path",
            "windows_ocr_language",
        ]
    );
}

#[test]
fn settings_round_trip_through_app_metadata_with_deterministic_compact_json() {
    let (directory, database) = temp_db();
    assert_eq!(
        load_settings(&database).expect("missing row loads defaults"),
        ParsingSettings::default()
    );
    assert_eq!(settings_row_count(&database), 0, "loading must not insert");

    save_settings(&database, &ParsingSettings::default()).expect("save defaults");
    let default_raw = read_raw_metadata(&database).expect("stored default settings");
    assert_eq!(
        default_raw,
        r#"{"asr_command":"","asr_engine":"auto","asr_language":"zh","asr_model":"","faster_whisper_model":"base","model_renderer":"auto","model_snapshot_size":"640","model_snapshot_views":"single","ocr_engine":"auto","ocr_languages":"chi_sim+eng","tesseract_path":"","version":1,"windows_ocr_language":""}"#,
        "stored JSON must be deterministic compact UTF-8 with sorted keys"
    );
    assert_eq!(settings_row_count(&database), 1);
    let decoded: Value = serde_json::from_str(&default_raw).expect("stored JSON is valid");
    assert_eq!(decoded["version"], json!(1));
    assert_ne!(decoded["version"], json!("1"), "version must stay numeric");

    let custom = custom_settings();
    save_settings(&database, &custom).expect("save custom settings");
    assert_eq!(
        load_settings(&database).expect("load custom settings"),
        custom
    );
    let first_raw = read_raw_metadata(&database).expect("stored custom settings");
    assert!(
        first_raw.contains(r#""asr_command":"C:\\Program Files\\Whisper\\whisper-cli.exe""#),
        "JSON must escape Windows path separators once: {first_raw}"
    );
    assert!(
        first_raw.contains(r#"C:\\模型\\ggml-small.bin"#),
        "UTF-8 text must not be \\u-escaped: {first_raw}"
    );
    let reparsed: Value = serde_json::from_str(&first_raw).expect("stored JSON is valid");
    assert_eq!(
        serde_json::to_string(&reparsed).expect("re-encode stored JSON"),
        first_raw,
        "stored JSON must be compact with no formatting whitespace"
    );
    assert_eq!(
        settings_row_count(&database),
        1,
        "saving must upsert one row"
    );

    // Saving the same value again is byte-identical, and the default payload is
    // reproducible after another upsert.
    save_settings(&database, &custom).expect("save custom settings again");
    assert_eq!(
        read_raw_metadata(&database).expect("re-read custom settings"),
        first_raw
    );
    save_settings(&database, &ParsingSettings::default()).expect("restore defaults");
    assert_eq!(
        read_raw_metadata(&database).expect("re-read default settings"),
        default_raw
    );

    // The row survives a database restart.
    drop(database);
    let reopened = Db::open(directory.join("db.sqlite")).expect("reopen the database");
    assert_eq!(
        load_settings(&reopened).expect("load after restart"),
        ParsingSettings::default()
    );
}

#[test]
fn load_falls_back_to_defaults_for_every_unusable_payload() {
    let (_directory, database) = temp_db();
    let default = ParsingSettings::default();
    assert_eq!(
        load_settings(&database).expect("missing settings"),
        default,
        "a missing row must fall back to defaults"
    );

    let unusable = [
        "",
        "not json",
        "[]",
        r#""parsing-settings""#,
        "null",
        "42",
        "true",
        r#"{"version":2}"#,
        r#"{"version":0}"#,
        r#"{"version":"1"}"#,
        r#"{"version":1.5}"#,
        r#"{"version":true}"#,
        r#"{"version":{"value":1}}"#,
        r#"{"version":1,"ocr_engine":"magic"}"#,
        r#"{"version":1,"asr_engine":"faster_whisper"}"#,
        r#"{"version":1,"asr_engine":"whisper"}"#,
        r#"{"version":1,"unknown":"x"}"#,
        r#"{"version":1,"tesseract_path":5}"#,
        r#"{"version":1,"asr_engine":null}"#,
        r#"{"version":1,"asr_language":["zh"]}"#,
        r#"{"version":1,"windows_ocr_language":123}"#,
    ];
    for payload in unusable {
        write_raw_metadata(&database, payload);
        assert_eq!(
            load_settings(&database).expect("load after unusable payload"),
            default,
            "payload {payload:?} must fall back to defaults"
        );
    }
}

#[test]
fn load_accepts_legacy_payload_without_version_and_explicit_nulls() {
    let (_directory, database) = temp_db();
    write_raw_metadata(
        &database,
        r#"{"ocr_engine":"off","asr_engine":"off","asr_language":"en","tesseract_path":null,"asr_command":null,"asr_model":null,"ocr_languages":"eng","windows_ocr_language":null,"faster_whisper_model":null}"#,
    );
    let loaded = load_settings(&database).expect("legacy payload without version");
    assert_eq!(loaded.ocr_engine(), "off");
    assert_eq!(loaded.asr_engine(), "off");
    assert_eq!(loaded.asr_language(), "en");
    assert_eq!(loaded.ocr_languages(), "eng");
    assert_eq!(loaded.tesseract_path(), "");
    assert_eq!(loaded.windows_ocr_language(), "");
    assert_eq!(loaded.asr_command(), "");
    assert_eq!(loaded.asr_model(), "");
    assert_eq!(loaded.faster_whisper_model(), "base");
    assert_eq!(loaded.model_renderer(), "auto");
    assert_eq!(loaded.model_snapshot_size(), "640");
    assert_eq!(loaded.model_snapshot_views(), "single");

    // A stored v1 payload from before 3D settings were added must also keep working.
    write_raw_metadata(
        &database,
        r#"{"asr_command":"","asr_engine":"auto","asr_language":"zh","asr_model":"","faster_whisper_model":"base","ocr_engine":"windows","ocr_languages":"chi_sim+eng","tesseract_path":"","version":1,"windows_ocr_language":""}"#,
    );
    let legacy_v1 = load_settings(&database).expect("v1 payload without 3D keys");
    assert_eq!(legacy_v1.ocr_engine(), "windows");
    assert_eq!(legacy_v1.model_renderer(), "auto");
    assert_eq!(legacy_v1.model_snapshot_size(), "640");
    assert_eq!(legacy_v1.model_snapshot_views(), "single");
}

#[test]
fn map_decoding_trims_normalises_and_applies_field_defaults() {
    let settings = ParsingSettings::default()
        .merge(&patch(&[
            ("ocr_engine", json!(" WINDOWS ")),
            ("tesseract_path", json!("  C:\\Tools\\tesseract.exe  ")),
            ("ocr_languages", json!("   ")),
            ("windows_ocr_language", json!(" zh-Hans-CN ")),
            ("asr_engine", json!(" Whisper_Cpp ")),
            ("asr_command", json!("  C:\\Tools\\whisper-cli.exe  ")),
            ("asr_model", json!("  C:\\Models\\模型.bin  ")),
            ("asr_language", json!("   ")),
            ("faster_whisper_model", json!("   ")),
        ]))
        .expect("valid normalisation patch");
    assert_eq!(settings.ocr_engine(), "windows");
    assert_eq!(settings.tesseract_path(), r"C:\Tools\tesseract.exe");
    assert_eq!(settings.ocr_languages(), "chi_sim+eng");
    assert_eq!(settings.windows_ocr_language(), "zh-Hans-CN");
    assert_eq!(settings.asr_engine(), "whisper_cpp");
    assert_eq!(settings.asr_command(), r"C:\Tools\whisper-cli.exe");
    assert_eq!(settings.asr_model(), r"C:\Models\模型.bin");
    assert_eq!(settings.asr_language(), "zh");
    assert_eq!(settings.faster_whisper_model(), "base");

    // One patch only overrides the fields it names.
    let partial = settings
        .merge(&patch(&[("asr_language", json!(" ja "))]))
        .expect("partial patch");
    assert_eq!(partial.asr_language(), "ja");
    assert_eq!(partial.ocr_engine(), "windows");
    assert_eq!(partial.asr_command(), r"C:\Tools\whisper-cli.exe");
}

#[test]
fn map_decoding_rejects_unknown_fields_and_non_text_values() {
    let unknown = ParsingSettings::from_map(&patch(&[
        ("unknown", json!("x")),
        ("another", json!(1)),
        ("ocr_engine", json!("auto")),
    ]))
    .expect_err("unknown fields must be rejected");
    assert_eq!(unknown.code(), ErrorCode::ValidationError);
    assert_eq!(unknown.details()["field"], "settings");
    assert_eq!(unknown.details()["unknown"], json!(["another", "unknown"]));

    for (field, value) in [
        ("ocr_engine", json!(5)),
        ("tesseract_path", json!(["x"])),
        ("ocr_languages", json!({"lang": "eng"})),
        ("windows_ocr_language", json!(false)),
        ("asr_engine", json!(7)),
        ("asr_command", json!([])),
        ("asr_model", json!(1.5)),
        ("asr_language", json!({})),
        ("faster_whisper_model", json!(1.5)),
    ] {
        let error = ParsingSettings::from_map(&patch(&[(field, value)]))
            .expect_err("non-text values must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{field}");
        assert_eq!(
            error.details()["field"],
            json!(format!("settings.{field}")),
            "{field}"
        );
    }

    // The stored payload has no `version` key: `from_map` is the field decoder.
    let version =
        ParsingSettings::from_map(&patch(&[("version", json!(PARSING_SETTINGS_VERSION))]))
            .expect_err("version is storage metadata, not a field");
    assert_eq!(version.details()["field"], "settings");
    assert_eq!(version.details()["unknown"], json!(["version"]));

    // Null is the old empty-text marker; it still fails mode validation.
    assert_eq!(
        ParsingSettings::from_map(&patch(&[("tesseract_path", Value::Null)]))
            .expect("null path becomes empty")
            .tesseract_path(),
        ""
    );
    let mode = ParsingSettings::from_map(&patch(&[("ocr_engine", Value::Null)]))
        .expect_err("an empty OCR mode is invalid");
    assert_eq!(mode.details()["field"], "ocr_engine");
}

#[test]
fn engine_modes_are_restricted_and_retired_python_engines_are_explicit_errors() {
    assert_eq!(
        ParsingSettings::from_map(&patch(&[("ocr_engine", json!(" TESSERACT "))]))
            .expect("case/space normalisation")
            .ocr_engine(),
        "tesseract"
    );
    for mode in ["windows", "apple_vision", "tesseract", "off", "auto"] {
        assert_eq!(
            ParsingSettings::from_map(&patch(&[("ocr_engine", json!(mode))]))
                .expect("allowed OCR mode")
                .ocr_engine(),
            mode
        );
    }
    for mode in ["whisper_cpp", "off", "auto"] {
        assert_eq!(
            ParsingSettings::from_map(&patch(&[("asr_engine", json!(mode))]))
                .expect("allowed ASR mode")
                .asr_engine(),
            mode
        );
    }
    for mode in ["magic", "", "faster-whisper", "openai"] {
        let error = ParsingSettings::from_map(&patch(&[("ocr_engine", json!(mode))]))
            .expect_err("unexpected OCR mode must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "mode {mode:?}");
        assert_eq!(error.details()["field"], "ocr_engine");
        assert_eq!(
            error.details()["allowed"],
            json!(["apple_vision", "auto", "off", "tesseract", "windows"])
        );
    }
    for mode in ["faster_whisper", "whisper", "Faster_Whisper", "magic"] {
        let error = ParsingSettings::from_map(&patch(&[("asr_engine", json!(mode))]))
            .expect_err("invalid ASR mode must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "mode {mode:?}");
        assert_eq!(error.details()["field"], "asr_engine");
        assert_eq!(
            error.details()["allowed"],
            json!(["auto", "off", "whisper_cpp"])
        );
        let message = error.message();
        assert!(
            message.contains("retired") || message.contains("must be one of"),
            "unexpected message for {mode:?}: {message}"
        );
    }
    let retired = ParsingSettings::default()
        .merge(&patch(&[("asr_engine", json!("faster_whisper"))]))
        .expect_err("merge must reject a retired engine");
    assert_eq!(retired.details()["field"], "asr_engine");
    assert!(
        retired.message().contains("retired"),
        "retired engines must be named as such: {}",
        retired.message()
    );
}

#[test]
fn text_fields_reject_nul_and_overlong_values_at_the_documented_limits() {
    let text_fields = [
        "tesseract_path",
        "ocr_languages",
        "windows_ocr_language",
        "asr_command",
        "asr_model",
        "asr_language",
        "faster_whisper_model",
    ];
    for field in text_fields {
        let error = ParsingSettings::from_map(&patch(&[(field, json!("bad\u{0}value"))]))
            .expect_err("NUL must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{field}");
        assert_eq!(error.details()["field"], field, "{field}");
    }
    for (field, maximum) in [
        ("tesseract_path", 1024),
        ("asr_command", 1024),
        ("ocr_languages", 100),
        ("windows_ocr_language", 100),
        ("asr_language", 100),
        ("asr_model", 260),
        ("faster_whisper_model", 260),
    ] {
        let at_limit = Value::String("字".repeat(maximum));
        ParsingSettings::default()
            .merge(&patch(&[(field, at_limit)]))
            .unwrap_or_else(|error| panic!("{field} at {maximum} chars must be accepted: {error}"));
        let too_long = Value::String("字".repeat(maximum + 1));
        let error = ParsingSettings::default()
            .merge(&patch(&[(field, too_long)]))
            .expect_err("over-long value must be rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError, "{field}");
        assert_eq!(error.details()["field"], field, "{field}");
    }
}

#[test]
fn merge_applies_patches_atomically_and_a_failed_merge_is_not_persisted() {
    let (_directory, database) = temp_db();
    let current = custom_settings();
    let merged = merge_settings(
        &current,
        &patch(&[
            ("asr_language", json!("ja")),
            ("ocr_languages", json!("jpn")),
        ]),
    )
    .expect("valid partial patch");
    assert_eq!(merged.asr_language(), "ja");
    assert_eq!(merged.ocr_languages(), "jpn");
    assert_eq!(merged.ocr_engine(), current.ocr_engine());
    assert_eq!(merged.asr_command(), current.asr_command());
    assert_eq!(
        merged.faster_whisper_model(),
        current.faster_whisper_model()
    );

    let rejected = current
        .merge(&patch(&[("ocr_engine", json!("magic"))]))
        .expect_err("invalid patch");
    assert_eq!(rejected.code(), ErrorCode::ValidationError);
    assert_eq!(
        current.ocr_engine(),
        "windows",
        "failed merge must not mutate"
    );

    save_settings(&database, &current).expect("save the current settings");
    let before = load_settings(&database).expect("reload the current settings");
    let error =
        merge_settings(&before, &patch(&[("unknown", json!(1))])).expect_err("unknown patch field");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(
        load_settings(&database).expect("reload after the failed update"),
        before,
        "a failed merge must not change the persisted value"
    );
}

#[cfg(windows)]
fn program_name(base: &str) -> String {
    format!("{base}.cmd")
}

#[cfg(not(windows))]
fn program_name(base: &str) -> String {
    format!("{base}.sh")
}

#[cfg(windows)]
fn marker_program(marker: &Path) -> String {
    format!("@echo off\r\necho executed > \"{}\"\r\n", marker.display())
}

#[cfg(not(windows))]
fn marker_program(marker: &Path) -> String {
    format!("#!/bin/sh\necho executed > '{}'\n", marker.display())
}

#[test]
fn loading_settings_never_executes_the_configured_programs() {
    let directory = TempDataDir::new();
    let database = Db::open(directory.join("db.sqlite")).expect("open the database");
    let marker = directory.join("executed.txt");
    let program = directory.join(program_name("parsing-settings-probe"));
    std::fs::write(&program, marker_program(&marker)).expect("write the probe program");

    let configured = ParsingSettings::default()
        .merge(&patch(&[
            ("ocr_engine", json!("tesseract")),
            ("tesseract_path", json!(program.to_string_lossy())),
            ("asr_engine", json!("whisper_cpp")),
            ("asr_command", json!(program.to_string_lossy())),
            (
                "asr_model",
                json!(directory.join("model.bin").to_string_lossy()),
            ),
        ]))
        .expect("valid probe settings");
    save_settings(&database, &configured).expect("save the probe settings");

    assert_eq!(
        load_settings(&database).expect("load the probe settings"),
        configured
    );
    assert!(
        !marker.exists(),
        "loading settings must be data-only and never run the configured programs"
    );
}
