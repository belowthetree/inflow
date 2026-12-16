//! Library-scoped AI/LLM language settings persisted in `app_metadata`.
//!
//! Stored under [`LANGUAGE_SETTINGS_KEY`] (`version = 1`) so no SQLite schema
//! migration is required (see `docs/i18n-design.md` §2.4). The per-machine UI
//! locale preference lives separately in `<app_config_dir>/locale.json`.

use inflow_domain::{AiOutputLanguage, IwError, Result};
use inflow_storage::db::{delete_metadata, read_metadata, write_metadata, Db};
use serde::{Deserialize, Serialize};

/// `app_metadata` key holding library-scoped language settings.
pub const LANGUAGE_SETTINGS_KEY: &str = "language_settings";
/// Persisted JSON schema version for [`LANGUAGE_SETTINGS_KEY`].
pub const LANGUAGE_SETTINGS_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedLanguageSettings {
    version: u32,
    ai_output_language: AiOutputLanguage,
}

fn parse_persisted(raw: Option<&str>) -> AiOutputLanguage {
    let Some(raw) = raw else {
        return AiOutputLanguage::default();
    };
    match serde_json::from_str::<PersistedLanguageSettings>(raw) {
        Ok(parsed) if parsed.version == LANGUAGE_SETTINGS_VERSION => parsed.ai_output_language,
        _ => AiOutputLanguage::default(),
    }
}

/// Read the persisted library-scoped [`AiOutputLanguage`].
///
/// Missing, corrupt, or version-mismatched payloads fall back to
/// [`AiOutputLanguage::FollowContent`] without writing to SQLite; genuine
/// database errors are propagated.
pub(crate) fn load_ai_output_language(db: &Db) -> Result<AiOutputLanguage> {
    let raw = db.read(|conn| read_metadata(conn, LANGUAGE_SETTINGS_KEY))?;
    Ok(parse_persisted(raw.as_deref()))
}

/// Persist `ai_output_language` in `app_metadata`, returning the previous raw value
/// so a multi-store coordinator can roll back if a subsequent shell write fails.
pub(crate) fn save_ai_output_language(
    db: &Db,
    ai_output_language: AiOutputLanguage,
) -> Result<Option<String>> {
    let payload = serde_json::to_string(&PersistedLanguageSettings {
        version: LANGUAGE_SETTINGS_VERSION,
        ai_output_language,
    })
    .map_err(|error| {
        IwError::internal(format!("failed to serialize language settings: {error}"))
    })?;
    db.write(|tx| {
        let previous = read_metadata(tx, LANGUAGE_SETTINGS_KEY)?;
        write_metadata(tx, LANGUAGE_SETTINGS_KEY, &payload)?;
        Ok(previous)
    })
}

/// Restore the previous raw `app_metadata` entry (or delete it if absent).
pub(crate) fn restore_raw_language_settings(db: &Db, previous: Option<&str>) -> Result<()> {
    db.write(|tx| match previous {
        Some(raw) => write_metadata(tx, LANGUAGE_SETTINGS_KEY, raw),
        None => delete_metadata(tx, LANGUAGE_SETTINGS_KEY),
    })
}

/// Apply an optional `ai_output_language` write followed by a caller-supplied
/// shell persistence callback, restoring the previous `app_metadata` entry if
/// the shell callback returns an error. The SQLite write lock is never held
/// while `persist_shell` performs filesystem I/O.
pub(crate) fn apply_language_settings<F>(
    db: &Db,
    ai_output_language: Option<AiOutputLanguage>,
    persist_shell: F,
) -> Result<AiOutputLanguage>
where
    F: FnOnce() -> Result<()>,
{
    if let Some(next) = ai_output_language {
        let previous = save_ai_output_language(db, next)?;
        if let Err(error) = persist_shell() {
            let _ = restore_raw_language_settings(db, previous.as_deref());
            return Err(error);
        }
        Ok(next)
    } else {
        persist_shell()?;
        load_ai_output_language(db)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_when_missing_or_corrupt_and_persists_round_trip() {
        inflow_testkit::with_temp_dir(|dir| {
            let db = Db::open(dir.join("test.db")).expect("open db");
            assert_eq!(
                load_ai_output_language(&db).unwrap(),
                AiOutputLanguage::FollowContent
            );

            save_ai_output_language(&db, AiOutputLanguage::FollowUi).unwrap();
            assert_eq!(
                load_ai_output_language(&db).unwrap(),
                AiOutputLanguage::FollowUi
            );

            // Corrupt payload falls back cleanly without overwriting.
            db.write(|tx| write_metadata(tx, LANGUAGE_SETTINGS_KEY, "{bad json"))
                .unwrap();
            assert_eq!(
                load_ai_output_language(&db).unwrap(),
                AiOutputLanguage::FollowContent
            );

            // Wrong version falls back cleanly.
            db.write(|tx| {
                write_metadata(
                    tx,
                    LANGUAGE_SETTINGS_KEY,
                    r#"{"version":99,"aiOutputLanguage":"en"}"#,
                )
            })
            .unwrap();
            assert_eq!(
                load_ai_output_language(&db).unwrap(),
                AiOutputLanguage::FollowContent
            );
        });
    }

    #[test]
    fn apply_language_settings_rolls_back_db_when_shell_write_fails() {
        inflow_testkit::with_temp_dir(|dir| {
            let db = Db::open(dir.join("rollback.db")).expect("open db");
            // When initially absent, rollback deletes the key.
            let err = apply_language_settings(&db, Some(AiOutputLanguage::En), || {
                Err(IwError::internal("disk full"))
            })
            .unwrap_err();
            assert_eq!(err.code().as_str(), "internal_error");
            assert_eq!(
                db.read(|c| read_metadata(c, LANGUAGE_SETTINGS_KEY))
                    .unwrap(),
                None
            );

            // When previously set, rollback restores the exact previous value.
            save_ai_output_language(&db, AiOutputLanguage::ZhCn).unwrap();
            let _ = apply_language_settings(&db, Some(AiOutputLanguage::En), || {
                Err(IwError::internal("permission denied"))
            })
            .unwrap_err();
            assert_eq!(
                load_ai_output_language(&db).unwrap(),
                AiOutputLanguage::ZhCn
            );
        });
    }
}
