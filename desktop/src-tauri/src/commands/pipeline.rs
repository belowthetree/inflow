//! Pipeline commands: the persisted settings draft and the pipeline-only
//! model pin.

use std::sync::Arc;

use inflow_core::dto::{
    PipelineModelInput, PipelineModelSettings, PipelineSettings, PipelineSettingsView,
};
use inflow_core::{IwCore, IwError};
use tauri::State;

use crate::support::run_core_blocking;

/// Persisted pipeline settings plus the built-in stage definitions.
///
/// The definitions carry the control metadata (kind, default, bounds) so the
/// settings page renders exactly what the worker executes; the bridge adds no
/// stage list, default or clamp of its own.
#[tauri::command]
pub async fn get_pipeline_settings(
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineSettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_pipeline_settings()).await
}

/// Save the complete settings draft and return the canonical persisted view.
///
/// Unknown version/stage/option, a duplicate or missing stage and a value of the
/// wrong kind/range are core `validation_error`s; nothing is written and the
/// error is passed through unchanged.
#[tauri::command]
pub async fn update_pipeline_settings(
    settings: PipelineSettings,
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineSettingsView, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_pipeline_settings(&settings)).await
}

/// The models the pipeline stages can be pinned to plus the saved selection.
///
/// The options come from the saved provider list (`enabledModels`, falling back
/// to the provider's `model`); the bridge adds no option or default of its own.
#[tauri::command]
pub async fn get_pipeline_model(
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_pipeline_model()).await
}

/// Save or clear the pipeline-only model choice and return the re-read view.
///
/// A half-empty pair and an unknown provider/model are core `validation_error`s
/// (field `provider_id`/`model`/`pipeline_model`); nothing is written and the
/// error is passed through unchanged.
#[tauri::command]
pub async fn update_pipeline_model(
    input: PipelineModelInput,
    core: State<'_, Arc<IwCore>>,
) -> Result<PipelineModelSettings, IwError> {
    let core = Arc::clone(core.inner());
    run_core_blocking(move || core.desktop_update_pipeline_model(&input)).await
}

#[cfg(test)]
mod pipeline_tests {
    use std::sync::Arc;

    use inflow_core::dto::{PipelineOptionKind, PipelineSettingValue};
    use inflow_core::IwCore;
    use inflow_testkit::TempDataDir;

    use crate::support::run_core_blocking;

    fn open_core(dir: &TempDataDir) -> IwCore {
        IwCore::open(Some(dir.path())).expect("open the embedded core")
    }

    #[test]
    fn pipeline_settings_command_reads_validates_and_persists_the_core_view() {
        let dir = TempDataDir::new();
        let core = Arc::new(open_core(&dir));

        let read_settings = || {
            let core = Arc::clone(&core);
            tauri::async_runtime::block_on(run_core_blocking(move || {
                core.desktop_pipeline_settings()
            }))
        };

        let view = read_settings().expect("the settings view");
        let definition_ids: Vec<&str> = view
            .definitions
            .iter()
            .map(|definition| definition.id.as_str())
            .collect();
        assert_eq!(
            definition_ids,
            [
                "semantic_classification",
                "relation_build",
                "narrative_update",
                "semantic_index",
                "folder_synthesis"
            ],
            "the bridge returns the five built-in definitions in ordinal order"
        );
        assert_eq!(view.settings.version, 1);
        assert!(view.settings.enabled, "the default pipeline is enabled");
        assert_eq!(view.settings.stages.len(), 5);
        assert_eq!(view.settings.stages[0].id, "semantic_classification");

        // The control metadata is the core's, not a bridge default: kind,
        // default, bounds and ordinal travel over the wire unchanged.
        assert_eq!(
            view.definitions[0].options[0].kind,
            PipelineOptionKind::Integer
        );
        assert_eq!(
            view.definitions[0].options[0].default,
            PipelineSettingValue::Number(8.0)
        );
        assert_eq!(view.definitions[0].options[0].min, Some(0.0));
        assert_eq!(view.definitions[1].ordinal, 20);
        let wire = serde_json::to_value(&view).expect("serialize the settings view");
        assert_eq!(wire["definitions"][1]["options"][0]["key"], "min_score");
        assert_eq!(wire["definitions"][1]["options"][0]["min"], 0.0);
        assert_eq!(wire["settings"]["stages"][2]["id"], "narrative_update");
        assert_eq!(wire["settings"]["stages"][3]["id"], "semantic_index");
        assert_eq!(wire["settings"]["stages"][4]["id"], "folder_synthesis");

        // The complete draft is forwarded unchanged and the returned view is
        // the canonical form re-read after the save.
        let mut draft = view.settings.clone();
        draft.enabled = false;
        draft.stages[1].enabled = false;
        draft.stages[0]
            .options
            .insert("max_tags".to_owned(), PipelineSettingValue::Number(5.0));
        let saved = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_update_pipeline_settings(&draft)
        }))
        .expect("save the settings draft");
        assert!(!saved.settings.enabled, "the global switch is persisted");
        assert!(!saved.settings.stages[1].enabled);
        assert_eq!(saved.settings.stages[1].id, "relation_build");
        assert_eq!(
            saved.settings.stages[0].options["max_tags"],
            PipelineSettingValue::Number(5.0)
        );
        assert_eq!(
            read_settings().expect("re-read the settings").settings,
            saved.settings
        );

        // A structurally invalid draft keeps the core's stable validation code
        // and does not overwrite the persisted settings.
        let mut invalid = saved.settings.clone();
        invalid.version = 2;
        let error = tauri::async_runtime::block_on(run_core_blocking({
            let core = Arc::clone(&core);
            move || core.desktop_update_pipeline_settings(&invalid)
        }))
        .expect_err("version 2 is rejected");
        assert_eq!(error.code().as_str(), "validation_error");
        assert_eq!(error.details()["field"], "version");
        assert_eq!(
            read_settings().expect("unchanged settings").settings,
            saved.settings
        );
    }
}
