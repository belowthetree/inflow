//! Persisted OCR/ASR settings: validation, merge and `app_metadata` storage.
//!
//! Settings live in the existing `app_metadata` table under the
//! [`PARSING_SETTINGS_KEY`] key, so no schema migration is needed. The stored
//! JSON keeps the Python shape (`version = 1` plus the same nine text fields) so
//! the M7 settings page can map it without a data migration. Rust only builds
//! `whisper-cli` for ASR: the retired Python `faster_whisper`/`whisper` modes
//! fail validation explicitly instead of being silently accepted or faked.
//!
//! The value type is always valid: fields are private and the only constructors
//! ([`ParsingSettings::from_map`], [`ParsingSettings::merge`]) normalise and
//! validate every field, mirroring `src/infoworld/parsing/settings.py`.
//!
//! Loading is deliberately data-only: it never runs a configured program and
//! only falls back to the defaults for a missing row, unreadable JSON, a
//! non-object payload, a version mismatch or an invalid field. A genuine
//! database failure is reported as a storage error rather than mistaken for a
//! corrupt setting.

use std::collections::BTreeMap;

use inflow_domain::models::JsonMap;
use inflow_domain::{limits, IwError, Result};
use inflow_storage::db::{read_metadata, write_metadata, Db};
use serde_json::Value;

/// `app_metadata` key holding the persisted parsing settings.
pub const PARSING_SETTINGS_KEY: &str = "parsing_settings";
/// Stored settings schema version written next to the nine fields.
pub const PARSING_SETTINGS_VERSION: u64 = 1;

/// Accepted OCR engine modes (sorted).
const OCR_ENGINE_MODES: [&str; 5] = ["apple_vision", "auto", "off", "tesseract", "windows"];
/// Accepted ASR engine modes after the Python engines were retired.
const ASR_ENGINE_MODES: [&str; 3] = ["auto", "off", "whisper_cpp"];
/// Accepted 3D model snapshot renderer modes.
const MODEL_RENDERER_MODES: [&str; 3] = ["auto", "off", "software"];
/// Accepted 3D model snapshot square edge sizes (pixels).
const MODEL_SNAPSHOT_SIZES: [&str; 3] = ["512", "640", "1024"];
/// Accepted 3D model snapshot view modes (`single` hero vs `sheet` hero + 2x2 turntable).
const MODEL_SNAPSHOT_VIEWS: [&str; 2] = ["sheet", "single"];
/// Python ASR modes that Rust must reject instead of constructing an engine.
const RETIRED_ASR_ENGINE_MODES: [&str; 2] = ["faster_whisper", "whisper"];

const DEFAULT_OCR_ENGINE: &str = "auto";
const DEFAULT_OCR_LANGUAGES: &str = "chi_sim+eng";
const DEFAULT_ASR_ENGINE: &str = "auto";
const DEFAULT_ASR_LANGUAGE: &str = "zh";
const DEFAULT_FASTER_WHISPER_MODEL: &str = "base";
const DEFAULT_MODEL_RENDERER: &str = "auto";
const DEFAULT_MODEL_SNAPSHOT_SIZE: &str = "640";
const DEFAULT_MODEL_SNAPSHOT_VIEWS: &str = "single";

/// The persisted field names, preserving the original nine fields plus 3D model settings.
const FIELD_NAMES: [&str; 12] = [
    "ocr_engine",
    "tesseract_path",
    "ocr_languages",
    "windows_ocr_language",
    "asr_engine",
    "asr_command",
    "asr_model",
    "asr_language",
    "faster_whisper_model",
    "model_renderer",
    "model_snapshot_size",
    "model_snapshot_views",
];

/// User-selectable OCR, ASR and 3D model snapshot engines and paths.
///
/// Values are validated and normalised by [`Self::from_map`]: text fields are
/// trimmed, blank language/model fields fall back to their defaults, engine
/// modes are lower-cased, and NUL bytes, over-long values, unknown keys and
/// non-text values are rejected with a `validation_error`. Legacy nine-field
/// payloads without the 3D fields load cleanly with defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsingSettings {
    ocr_engine: String,
    tesseract_path: String,
    ocr_languages: String,
    windows_ocr_language: String,
    asr_engine: String,
    asr_command: String,
    asr_model: String,
    asr_language: String,
    faster_whisper_model: String,
    model_renderer: String,
    model_snapshot_size: String,
    model_snapshot_views: String,
}

impl Default for ParsingSettings {
    fn default() -> Self {
        Self {
            ocr_engine: DEFAULT_OCR_ENGINE.to_owned(),
            tesseract_path: String::new(),
            ocr_languages: DEFAULT_OCR_LANGUAGES.to_owned(),
            windows_ocr_language: String::new(),
            asr_engine: DEFAULT_ASR_ENGINE.to_owned(),
            asr_command: String::new(),
            asr_model: String::new(),
            asr_language: DEFAULT_ASR_LANGUAGE.to_owned(),
            faster_whisper_model: DEFAULT_FASTER_WHISPER_MODEL.to_owned(),
            model_renderer: DEFAULT_MODEL_RENDERER.to_owned(),
            model_snapshot_size: DEFAULT_MODEL_SNAPSHOT_SIZE.to_owned(),
            model_snapshot_views: DEFAULT_MODEL_SNAPSHOT_VIEWS.to_owned(),
        }
    }
}

impl ParsingSettings {
    /// The selected OCR engine mode: `auto`, `windows`, `apple_vision`, `tesseract` or `off`.
    #[must_use]
    pub fn ocr_engine(&self) -> &str {
        &self.ocr_engine
    }

    /// Explicit Tesseract executable path; blank means "resolve from PATH".
    #[must_use]
    pub fn tesseract_path(&self) -> &str {
        &self.tesseract_path
    }

    /// Tesseract `-l` language list (never blank).
    #[must_use]
    pub fn ocr_languages(&self) -> &str {
        &self.ocr_languages
    }

    /// Optional Windows OCR BCP-47 language tag; blank uses the user profile.
    #[must_use]
    pub fn windows_ocr_language(&self) -> &str {
        &self.windows_ocr_language
    }

    /// The selected ASR engine mode: `auto`, `whisper_cpp` or `off`.
    #[must_use]
    pub fn asr_engine(&self) -> &str {
        &self.asr_engine
    }

    /// Explicit `whisper-cli` executable path; blank means env/PATH resolution.
    #[must_use]
    pub fn asr_command(&self) -> &str {
        &self.asr_command
    }

    /// Explicit whisper.cpp ggml model path.
    #[must_use]
    pub fn asr_model(&self) -> &str {
        &self.asr_model
    }

    /// Whisper language code (never blank).
    #[must_use]
    pub fn asr_language(&self) -> &str {
        &self.asr_language
    }

    /// Retained Python field for M7 settings-page mapping; Rust never builds a
    /// faster-whisper engine, so this value is not consumed by any engine.
    #[must_use]
    pub fn faster_whisper_model(&self) -> &str {
        &self.faster_whisper_model
    }

    /// The selected 3D model snapshot renderer mode: `auto`, `software` or `off`.
    #[must_use]
    pub fn model_renderer(&self) -> &str {
        &self.model_renderer
    }

    /// Snapshot output square edge in pixels (`"512"`, `"640"` or `"1024"`).
    #[must_use]
    pub fn model_snapshot_size(&self) -> &str {
        &self.model_snapshot_size
    }

    /// Parsed snapshot edge size in pixels.
    #[must_use]
    pub fn model_snapshot_edge_px(&self) -> u32 {
        self.model_snapshot_size
            .parse::<u32>()
            .unwrap_or(limits::DEFAULT_MODEL_SNAPSHOT_EDGE)
    }

    /// Snapshot view layout (`"single"` hero only, or `"sheet"` hero + 2x2 contact sheet).
    #[must_use]
    pub fn model_snapshot_views(&self) -> &str {
        &self.model_snapshot_views
    }

    /// Validate and decode a settings object.
    ///
    /// Unknown fields are rejected (before value conversion), `null` becomes an
    /// empty string like the Python `from_dict`, non-text values are rejected,
    /// and every field then gets the same normalisation as the Python dataclass.
    ///
    /// # Errors
    ///
    /// `validation_error` for an unknown field, a non-text value, an unknown
    /// engine mode, a NUL byte, or a value over its Unicode-character limit.
    pub fn from_map(value: &JsonMap) -> Result<Self> {
        let mut unknown: Vec<Value> = value
            .keys()
            .filter(|key| !FIELD_NAMES.contains(&key.as_str()))
            .map(|key| Value::String(key.clone()))
            .collect();
        if !unknown.is_empty() {
            unknown.sort_by(|left, right| left.as_str().cmp(&right.as_str()));
            return Err(IwError::validation("settings", "unknown parsing setting")
                .with_detail("unknown", Value::Array(unknown)));
        }

        let mut fields: BTreeMap<&str, String> = BTreeMap::new();
        for (key, raw) in value {
            let text = match raw {
                Value::Null => String::new(),
                Value::String(text) => text.clone(),
                _ => {
                    return Err(IwError::validation(
                        format!("settings.{key}"),
                        format!("{key} must be text"),
                    ))
                }
            };
            fields.insert(key.as_str(), text);
        }

        Ok(Self {
            ocr_engine: normalized_choice(
                field_value(&fields, "ocr_engine", DEFAULT_OCR_ENGINE),
                &OCR_ENGINE_MODES,
                "ocr_engine",
            )?,
            tesseract_path: text(
                field_value(&fields, "tesseract_path", ""),
                "tesseract_path",
                limits::MAX_SETTING_PATH_CHARS,
            )?,
            ocr_languages: text_with_default(
                field_value(&fields, "ocr_languages", DEFAULT_OCR_LANGUAGES),
                "ocr_languages",
                limits::MAX_SETTING_LANGUAGE_CHARS,
                DEFAULT_OCR_LANGUAGES,
            )?,
            windows_ocr_language: text(
                field_value(&fields, "windows_ocr_language", ""),
                "windows_ocr_language",
                limits::MAX_SETTING_LANGUAGE_CHARS,
            )?,
            asr_engine: asr_engine_choice(field_value(&fields, "asr_engine", DEFAULT_ASR_ENGINE))?,
            asr_command: text(
                field_value(&fields, "asr_command", ""),
                "asr_command",
                limits::MAX_SETTING_PATH_CHARS,
            )?,
            asr_model: text(
                field_value(&fields, "asr_model", ""),
                "asr_model",
                limits::MAX_SETTING_MODEL_CHARS,
            )?,
            asr_language: text_with_default(
                field_value(&fields, "asr_language", DEFAULT_ASR_LANGUAGE),
                "asr_language",
                limits::MAX_SETTING_LANGUAGE_CHARS,
                DEFAULT_ASR_LANGUAGE,
            )?,
            faster_whisper_model: text_with_default(
                field_value(
                    &fields,
                    "faster_whisper_model",
                    DEFAULT_FASTER_WHISPER_MODEL,
                ),
                "faster_whisper_model",
                limits::MAX_SETTING_MODEL_CHARS,
                DEFAULT_FASTER_WHISPER_MODEL,
            )?,
            model_renderer: normalized_choice_or_default(
                field_value(&fields, "model_renderer", DEFAULT_MODEL_RENDERER),
                &MODEL_RENDERER_MODES,
                "model_renderer",
                DEFAULT_MODEL_RENDERER,
            )?,
            model_snapshot_size: normalized_choice_or_default(
                field_value(&fields, "model_snapshot_size", DEFAULT_MODEL_SNAPSHOT_SIZE),
                &MODEL_SNAPSHOT_SIZES,
                "model_snapshot_size",
                DEFAULT_MODEL_SNAPSHOT_SIZE,
            )?,
            model_snapshot_views: normalized_choice_or_default(
                field_value(
                    &fields,
                    "model_snapshot_views",
                    DEFAULT_MODEL_SNAPSHOT_VIEWS,
                ),
                &MODEL_SNAPSHOT_VIEWS,
                "model_snapshot_views",
                DEFAULT_MODEL_SNAPSHOT_VIEWS,
            )?,
        })
    }

    /// Encode exactly the nine fields, without the storage-only `version`.
    #[must_use]
    pub fn to_map(&self) -> JsonMap {
        let mut map = JsonMap::new();
        for (key, value) in self.stored_fields() {
            map.insert(key.to_owned(), Value::String(value.to_owned()));
        }
        map
    }

    /// Apply a partial patch on top of the current values.
    ///
    /// The patch is validated against the full merged object, so a patch that
    /// only changes one field keeps every other value and a failed patch leaves
    /// `self` untouched (there is nothing to persist on the error path).
    ///
    /// # Errors
    ///
    /// Same `validation_error`s as [`Self::from_map`].
    pub fn merge(&self, patch: &JsonMap) -> Result<Self> {
        let mut merged = self.to_map();
        for (key, value) in patch {
            merged.insert(key.clone(), value.clone());
        }
        Self::from_map(&merged)
    }

    fn stored_fields(&self) -> [(&'static str, &str); 12] {
        [
            ("ocr_engine", &self.ocr_engine),
            ("tesseract_path", &self.tesseract_path),
            ("ocr_languages", &self.ocr_languages),
            ("windows_ocr_language", &self.windows_ocr_language),
            ("asr_engine", &self.asr_engine),
            ("asr_command", &self.asr_command),
            ("asr_model", &self.asr_model),
            ("asr_language", &self.asr_language),
            ("faster_whisper_model", &self.faster_whisper_model),
            ("model_renderer", &self.model_renderer),
            ("model_snapshot_size", &self.model_snapshot_size),
            ("model_snapshot_views", &self.model_snapshot_views),
        ]
    }

    /// Deterministic compact UTF-8 JSON with a numeric `version`.
    fn to_stored_json(&self) -> Result<String> {
        let mut payload: BTreeMap<&str, Value> = BTreeMap::new();
        for (key, value) in self.stored_fields() {
            payload.insert(key, Value::String(value.to_owned()));
        }
        payload.insert("version", Value::from(PARSING_SETTINGS_VERSION));
        serde_json::to_string(&payload).map_err(|error| {
            IwError::internal(format!("failed to encode parsing settings: {error}"))
        })
    }
}

/// Apply a partial patch on top of existing settings.
///
/// Mirrors the Python `merge_settings` helper; the pure value version is
/// [`ParsingSettings::merge`] and callers persist the result explicitly.
///
/// # Errors
///
/// Same `validation_error`s as [`ParsingSettings::from_map`].
pub fn merge_settings(current: &ParsingSettings, patch: &JsonMap) -> Result<ParsingSettings> {
    current.merge(patch)
}

/// Load persisted settings, falling back to the defaults for unusable values.
///
/// A missing row, invalid JSON, a non-object payload, a version other than
/// [`PARSING_SETTINGS_VERSION`] or an invalid field all fall back to
/// [`ParsingSettings::default`]. No configured program is executed.
///
/// # Errors
///
/// `storage_error` when the database row cannot be read at all (as opposed to
/// the value being absent or unusable).
pub fn load_settings(db: &Db) -> Result<ParsingSettings> {
    let stored = db.read(|connection| read_metadata(connection, PARSING_SETTINGS_KEY))?;
    Ok(stored
        .as_deref()
        .map_or_else(ParsingSettings::default, decode_stored))
}

/// Save settings with one `app_metadata` upsert inside a single write transaction.
///
/// The payload is deterministic compact JSON: sorted keys, no whitespace,
/// UTF-8 text as-is and `version` as the number `1`.
///
/// # Errors
///
/// `storage_error` when the upsert fails; the transaction rolls back.
pub fn save_settings(db: &Db, settings: &ParsingSettings) -> Result<()> {
    let encoded = settings.to_stored_json()?;
    db.write(|transaction| write_metadata(transaction, PARSING_SETTINGS_KEY, &encoded))
}

/// Decode one stored JSON payload, falling back to defaults on any defect.
fn decode_stored(raw: &str) -> ParsingSettings {
    let Ok(Value::Object(mut payload)) = serde_json::from_str::<Value>(raw) else {
        return ParsingSettings::default();
    };
    // Python treats a missing version as 1; a present version must be numeric 1.
    match payload.remove("version") {
        None => {}
        Some(Value::Number(number)) if number.as_u64() == Some(PARSING_SETTINGS_VERSION) => {}
        Some(_) => return ParsingSettings::default(),
    }
    ParsingSettings::from_map(&payload).unwrap_or_default()
}

fn field_value<'a>(fields: &'a BTreeMap<&str, String>, name: &str, default: &'a str) -> &'a str {
    fields.get(name).map_or(default, |value| value.as_str())
}

fn normalized_choice(value: &str, allowed: &[&str], field: &str) -> Result<String> {
    let cleaned = value.trim().to_ascii_lowercase();
    if !allowed.contains(&cleaned.as_str()) {
        // The rejected value itself is not echoed: it is unvalidated caller text
        // and the allowed list is the actionable part.
        return Err(invalid_choice(allowed, field));
    }
    Ok(cleaned)
}

fn normalized_choice_or_default(
    value: &str,
    allowed: &[&str],
    field: &str,
    default: &str,
) -> Result<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(default.to_owned());
    }
    normalized_choice(trimmed, allowed, field)
}

fn asr_engine_choice(value: &str) -> Result<String> {
    let cleaned = value.trim().to_ascii_lowercase();
    if RETIRED_ASR_ENGINE_MODES.contains(&cleaned.as_str()) {
        return Err(IwError::validation(
            "asr_engine",
            format!(
                "asr_engine '{cleaned}' is retired; Rust only supports whisper_cpp, auto or off"
            ),
        )
        .with_detail("allowed", allowed_values(&ASR_ENGINE_MODES)));
    }
    normalized_choice(&cleaned, &ASR_ENGINE_MODES, "asr_engine")
}

fn invalid_choice(allowed: &[&str], field: &str) -> IwError {
    IwError::validation(
        field,
        format!("{field} must be one of: {}", allowed.join(", ")),
    )
    .with_detail("allowed", allowed_values(allowed))
}

fn allowed_values(allowed: &[&str]) -> Value {
    Value::Array(
        allowed
            .iter()
            .map(|value| Value::String((*value).to_owned()))
            .collect(),
    )
}

fn text(value: &str, field: &str, maximum: usize) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.contains('\0') {
        return Err(IwError::validation(
            field,
            format!("{field} contains a NUL byte"),
        ));
    }
    if cleaned.chars().count() > maximum {
        return Err(IwError::validation(
            field,
            format!("{field} must be at most {maximum} characters"),
        ));
    }
    Ok(cleaned.to_owned())
}

fn text_with_default(value: &str, field: &str, maximum: usize, default: &str) -> Result<String> {
    let cleaned = text(value, field, maximum)?;
    Ok(if cleaned.is_empty() {
        default.to_owned()
    } else {
        cleaned
    })
}
