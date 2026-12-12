//! Pipeline-only model selection over the real core, RAG settings and SQLite.
//!
//! The selection lives in `app_metadata.pipeline_model` and is validated against
//! the saved provider list. Every test opens a real `IwCore` over a throw-away
//! data directory; no test starts the worker or reaches a model endpoint.

use inflow_core::dto::{PipelineModelInput, PipelineModelOption};
use inflow_core::{ErrorCode, IwCore};
use inflow_storage::db::{self as storage_db, Db};
use inflow_testkit::TempDataDir;
use serde_json::{json, Value};

const PIPELINE_MODEL_KEY: &str = "pipeline_model";

fn open_core(dir: &TempDataDir) -> IwCore {
    IwCore::open(Some(dir.path())).expect("open the core")
}

fn storage_handle(dir: &TempDataDir) -> Db {
    Db::open(dir.join("infoworld.db")).expect("open a second storage handle")
}

fn stored_metadata(dir: &TempDataDir) -> Option<String> {
    storage_handle(dir)
        .read(|connection| storage_db::read_metadata(connection, PIPELINE_MODEL_KEY))
        .expect("read the pipeline model metadata")
}

fn providers() -> Value {
    json!([
        {
            "id": "alpha",
            "label": "Alpha",
            "kind": "openai_compatible",
            "model": "a-model",
            "enabled_models": ["a-model", "a2-model"],
            "base_url": "http://127.0.0.1:9/v1",
            "api_key_env": ""
        },
        {
            "id": "beta",
            "label": "Beta",
            "kind": "ollama",
            "model": "b-model",
            "base_url": "http://127.0.0.1:9",
            "api_key_env": ""
        }
    ])
}

fn save_providers(core: &IwCore) {
    core.save_model_providers(&json!({
        "providers": providers(),
        "active_provider": "alpha",
    }))
    .expect("save the test providers");
}

fn input(provider_id: Option<&str>, model: Option<&str>) -> PipelineModelInput {
    PipelineModelInput {
        provider_id: provider_id.map(str::to_owned),
        model: model.map(str::to_owned),
    }
}

fn option(provider_id: &str, provider_label: &str, model: &str) -> PipelineModelOption {
    PipelineModelOption {
        provider_id: provider_id.to_owned(),
        provider_label: provider_label.to_owned(),
        model: model.to_owned(),
    }
}

#[test]
fn options_cover_every_provider_and_empty_pools_fall_back_to_the_model() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    save_providers(&core);

    let view = core
        .desktop_pipeline_model()
        .expect("the pipeline model view");
    assert_eq!(
        view.options,
        vec![
            option("alpha", "Alpha", "a-model"),
            option("alpha", "Alpha", "a2-model"),
            option("beta", "Beta", "b-model"),
        ],
        "provider order is kept; an empty enabled pool yields the provider model"
    );
    assert_eq!(view.selected, None, "nothing was selected yet");

    // The settings page receives the generated wire shape, not snake_case.
    let wire = serde_json::to_value(&view).expect("serialize the view");
    assert_eq!(wire["options"][0]["providerId"], "alpha");
    assert_eq!(wire["options"][0]["providerLabel"], "Alpha");
    assert_eq!(wire["options"][1]["model"], "a2-model");
    assert!(wire["selected"].is_null());

    // No provider means no option and no selection, never a fabricated model.
    let empty_dir = TempDataDir::new();
    let empty = open_core(&empty_dir);
    let view = empty.desktop_pipeline_model().expect("the empty view");
    assert!(view.options.is_empty());
    assert!(view.selected.is_none());
}

#[test]
fn selection_persists_across_a_reopen_and_clears_without_touching_providers() {
    let dir = TempDataDir::new();
    {
        let core = open_core(&dir);
        save_providers(&core);
        let saved = core
            .desktop_update_pipeline_model(&input(Some("beta"), Some("b-model")))
            .expect("save the selection");
        assert_eq!(saved.selected, Some(option("beta", "Beta", "b-model")));
        assert_eq!(saved.options.len(), 3);
    }

    // The persisted metadata is exactly the documented JSON shape.
    assert_eq!(
        stored_metadata(&dir).as_deref(),
        Some(r#"{"provider_id":"beta","model":"b-model"}"#)
    );

    // A fresh core reads the same choice back.
    let core = open_core(&dir);
    let view = core.desktop_pipeline_model().expect("re-read the view");
    assert_eq!(view.selected, Some(option("beta", "Beta", "b-model")));

    // Clearing deletes the key and leaves the provider list untouched.
    let cleared = core
        .desktop_update_pipeline_model(&PipelineModelInput::default())
        .expect("clear the selection");
    assert_eq!(cleared.selected, None);
    assert_eq!(cleared.options.len(), 3);
    assert_eq!(stored_metadata(&dir), None);
    let models = core.desktop_model_settings().expect("model settings");
    assert_eq!(models.active_provider, "alpha");
    assert_eq!(models.providers.len(), 2);

    // Clearing again is idempotent.
    assert_eq!(
        core.desktop_update_pipeline_model(&input(Some(""), Some("  ")))
            .expect("clear an already clear selection")
            .selected,
        None
    );
}

#[test]
fn invalid_selections_are_field_scoped_errors_and_write_nothing() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    save_providers(&core);
    core.desktop_update_pipeline_model(&input(Some("alpha"), Some("a2-model")))
        .expect("save a valid selection");
    let before = stored_metadata(&dir);

    let error = core
        .desktop_update_pipeline_model(&input(Some("missing"), Some("a-model")))
        .expect_err("an unknown provider is rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "provider_id");
    assert_eq!(error.details()["provider_id"], "missing");

    let error = core
        .desktop_update_pipeline_model(&input(Some("alpha"), Some("missing-model")))
        .expect_err("an unknown model is rejected");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "model");
    assert_eq!(error.details()["model"], "missing-model");
    let allowed: Vec<&str> = error.details()["allowed_models"]
        .as_array()
        .expect("the allowed model list")
        .iter()
        .map(|model| model.as_str().expect("a model name"))
        .collect();
    assert_eq!(allowed, ["a-model", "a2-model"]);

    // Exactly one provided field is rejected with the fixed field name.
    for half in [input(Some("alpha"), None), input(None, Some("a-model"))] {
        let error = core
            .desktop_update_pipeline_model(&half)
            .expect_err("a half-empty selection is rejected");
        assert_eq!(error.code(), ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "pipeline_model");
        assert_eq!(
            error.message(),
            "provider_id and model must be provided together"
        );
    }

    // Every rejected write left the previous row byte-for-byte unchanged.
    assert_eq!(stored_metadata(&dir), before);
    assert_eq!(
        core.desktop_pipeline_model()
            .expect("the unchanged view")
            .selected,
        Some(option("alpha", "Alpha", "a2-model"))
    );
}

#[test]
fn an_invalidated_selection_reads_as_unselected_and_falls_back() {
    let dir = TempDataDir::new();
    let core = open_core(&dir);
    save_providers(&core);
    core.desktop_update_pipeline_model(&input(Some("beta"), Some("b-model")))
        .expect("save the beta selection");

    // Remove the selected provider: the stored row stays, but the view and the
    // worker choice honestly report "no pipeline model" so the pipeline falls
    // back to the active Agent model instead of failing.
    core.save_model_providers(&json!({
        "providers": [{
            "id": "alpha",
            "label": "Alpha",
            "kind": "openai_compatible",
            "model": "a-model",
            "enabled_models": ["a-model"],
            "base_url": "http://127.0.0.1:9/v1",
            "api_key_env": ""
        }],
        "active_provider": "alpha",
    }))
    .expect("remove the selected provider");

    let view = core.desktop_pipeline_model().expect("the degraded view");
    assert_eq!(view.options, vec![option("alpha", "Alpha", "a-model")]);
    assert_eq!(view.selected, None);
    assert_eq!(
        stored_metadata(&dir).as_deref(),
        Some(r#"{"provider_id":"beta","model":"b-model"}"#),
        "the stale row is kept; validity is decided against the live options"
    );
}
