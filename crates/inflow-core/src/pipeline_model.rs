//! The pipeline-only chat model selection.
//!
//! The pipeline stages may run a different model from the Agent/answer surface.
//! The choice is stored under the `pipeline_model` metadata key as
//! `{"provider_id":"...","model":"..."}` and is validated against the saved
//! provider list on every read: a removed provider or model silently degrades to
//! "no pipeline-specific model", in which case the worker falls back to the
//! active Agent model. A stale selection therefore never blocks a pipeline run.
//!
//! Only non-secret configuration lives here. The provider list comes from
//! `inflow_rag` settings, and the credential is read by the worker through
//! `SecretFile` exactly like the Agent path; no key enters this module, a DTO or
//! an error.

use inflow_domain::{IwError, Result};
use inflow_rag::settings::RagSettings;
use inflow_storage::db::{self, Db};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::IwCore;
use crate::dto::{PipelineModelInput, PipelineModelOption, PipelineModelSettings};

/// `app_metadata` key holding the pipeline-only model choice.
const PIPELINE_MODEL_KEY: &str = "pipeline_model";

/// Stored JSON shape of one pipeline model choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredPipelineModel {
    provider_id: String,
    model: String,
}

impl IwCore {
    /// The configured pipeline model options plus the persisted selection.
    ///
    /// Every saved provider contributes its de-duplicated `enabled_models`; a
    /// provider without an enabled pool contributes its own `model`, so the
    /// active model of a legacy provider is always selectable. The saved choice
    /// is reported as `selected` only when it still matches an option exactly.
    ///
    /// # Errors
    ///
    /// `storage_error` when the RAG settings or the metadata row cannot be read.
    pub fn desktop_pipeline_model(&self) -> Result<PipelineModelSettings> {
        let settings = crate::rag::load_rag_state(self.db())?;
        let options = pipeline_model_options(&settings);
        let selected = self
            .pipeline_model_choice()?
            .and_then(|(provider_id, model)| {
                options
                    .iter()
                    .find(|option| option.provider_id == provider_id && option.model == model)
                    .cloned()
            });
        Ok(PipelineModelSettings { options, selected })
    }

    /// Persist or clear the pipeline-only model choice and return the new view.
    ///
    /// Both fields absent (or empty) clears the choice; exactly one field is a
    /// field-scoped `validation_error`; a complete pair that is not one of the
    /// current options is rejected with `details["field"] = "provider_id"` (the
    /// provider is unknown) or `"model"` (the provider exists, the model is not
    /// one of its models) and nothing is written. The returned view is re-read
    /// after the write, so the caller sees exactly the persisted form.
    ///
    /// # Errors
    ///
    /// `validation_error` for a half-empty or unknown selection, plus storage
    /// failures.
    pub fn desktop_update_pipeline_model(
        &self,
        input: &PipelineModelInput,
    ) -> Result<PipelineModelSettings> {
        let provider_id = non_empty(input.provider_id.as_deref());
        let model = non_empty(input.model.as_deref());
        let settings = crate::rag::load_rag_state(self.db())?;
        let options = pipeline_model_options(&settings);
        match (provider_id, model) {
            (None, None) => {
                self.db()
                    .write(|transaction| db::delete_metadata(transaction, PIPELINE_MODEL_KEY))?;
            }
            (Some(provider_id), Some(model)) => {
                let selection = StoredPipelineModel {
                    provider_id: provider_id.to_owned(),
                    model: model.to_owned(),
                };
                validate_selection(&options, &selection)?;
                let encoded = serde_json::to_string(&selection).map_err(|error| {
                    IwError::internal(format!("failed to encode the pipeline model: {error}"))
                })?;
                self.db().write(|transaction| {
                    db::write_metadata(transaction, PIPELINE_MODEL_KEY, &encoded)
                })?;
            }
            _ => {
                return Err(IwError::validation(
                    "pipeline_model",
                    "provider_id and model must be provided together",
                ))
            }
        }
        self.desktop_pipeline_model()
    }

    /// The validated pipeline-only `(provider_id, model)` choice for the worker.
    ///
    /// A choice that no longer matches a saved provider/model is `Ok(None)` so
    /// a stale selection never blocks the pipeline; the caller then falls back
    /// to the active Agent model.
    ///
    /// # Errors
    ///
    /// `storage_error` when the RAG settings or the metadata row cannot be read.
    pub(crate) fn pipeline_model_choice(&self) -> Result<Option<(String, String)>> {
        load_pipeline_model_choice(self.db())
    }
}

/// Read, parse and validate the persisted pipeline model choice.
///
/// A corrupt, unknown or no-longer-configured selection is `Ok(None)`; a real
/// storage failure is propagated instead of being hidden. This is the form the
/// worker uses, because it only owns the database handle (not an `IwCore`).
///
/// # Errors
///
/// `storage_error` when the RAG settings or the metadata row cannot be read.
pub(crate) fn load_pipeline_model_choice(db: &Db) -> Result<Option<(String, String)>> {
    let Some(stored) = read_stored_pipeline_model(db)? else {
        return Ok(None);
    };
    let settings = crate::rag::load_rag_state(db)?;
    let options = pipeline_model_options(&settings);
    Ok(options
        .iter()
        .find(|option| option.provider_id == stored.provider_id && option.model == stored.model)
        .map(|option| (option.provider_id.clone(), option.model.clone())))
}

/// The selectable models of every saved provider, in provider order.
///
/// `enabled_models` is de-duplicated while keeping order; a provider without an
/// enabled pool yields its own `model`. A blank provider label falls back to the
/// provider id so the settings page never renders an empty row.
fn pipeline_model_options(settings: &RagSettings) -> Vec<PipelineModelOption> {
    let mut options = Vec::new();
    for provider in &settings.providers {
        let label = if provider.label.trim().is_empty() {
            provider.id.clone()
        } else {
            provider.label.clone()
        };
        let mut models: Vec<&str> = Vec::new();
        for model in &provider.enabled_models {
            if !model.is_empty() && !models.contains(&model.as_str()) {
                models.push(model.as_str());
            }
        }
        if models.is_empty() && !provider.model.is_empty() {
            models.push(provider.model.as_str());
        }
        options.extend(models.into_iter().map(|model| PipelineModelOption {
            provider_id: provider.id.clone(),
            provider_label: label.clone(),
            model: model.to_owned(),
        }));
    }
    options
}

/// Reject a complete selection that is not exactly one of the current options.
fn validate_selection(
    options: &[PipelineModelOption],
    selection: &StoredPipelineModel,
) -> Result<()> {
    if !options
        .iter()
        .any(|option| option.provider_id == selection.provider_id)
    {
        return Err(
            IwError::validation("provider_id", "pipeline model provider is not available")
                .with_detail("provider_id", selection.provider_id.clone()),
        );
    }
    if !options.iter().any(|option| {
        option.provider_id == selection.provider_id && option.model == selection.model
    }) {
        let allowed: Vec<Value> = options
            .iter()
            .filter(|option| option.provider_id == selection.provider_id)
            .map(|option| Value::String(option.model.clone()))
            .collect();
        return Err(IwError::validation(
            "model",
            "pipeline model is not one of the provider's models",
        )
        .with_detail("model", selection.model.clone())
        .with_detail("allowed_models", Value::Array(allowed)));
    }
    Ok(())
}

/// Read and parse the stored choice; a missing or corrupt row is `None`.
fn read_stored_pipeline_model(db: &Db) -> Result<Option<StoredPipelineModel>> {
    let Some(raw) = db.read(|connection| db::read_metadata(connection, PIPELINE_MODEL_KEY))? else {
        return Ok(None);
    };
    Ok(serde_json::from_str(&raw).ok())
}

/// Trim a request field; an empty string means "not provided".
fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|text| !text.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use inflow_rag::settings::{LlmProvider, ProviderKind};

    fn provider(
        id: &str,
        label: &str,
        kind: ProviderKind,
        model: &str,
        enabled_models: &[&str],
    ) -> LlmProvider {
        LlmProvider {
            id: id.to_owned(),
            label: label.to_owned(),
            kind,
            model: model.to_owned(),
            enabled_models: enabled_models
                .iter()
                .map(|model| (*model).to_owned())
                .collect(),
            base_url: "http://127.0.0.1:9/v1".to_owned(),
            api_key_env: String::new(),
            temperature: 0.0,
            max_tokens: 1024,
            timeout_seconds: 60.0,
            reasoning_effort: inflow_rag::settings::ReasoningEffort::Auto,
            vision_enabled: true,
        }
    }

    fn settings(providers: Vec<LlmProvider>) -> RagSettings {
        let active_provider = providers
            .first()
            .map_or_else(String::new, |provider| provider.id.clone());
        RagSettings {
            providers,
            active_provider,
            ..RagSettings::default()
        }
    }

    #[test]
    fn options_follow_provider_order_and_fall_back_to_the_provider_model() {
        let settings = settings(vec![
            provider(
                "alpha",
                "Alpha",
                ProviderKind::OpenAiCompatible,
                "a-model",
                &["a-model", "a2-model", "a-model"],
            ),
            provider("beta", "", ProviderKind::Ollama, "b-model", &[]),
        ]);

        assert_eq!(
            pipeline_model_options(&settings),
            vec![
                PipelineModelOption {
                    provider_id: "alpha".to_owned(),
                    provider_label: "Alpha".to_owned(),
                    model: "a-model".to_owned(),
                },
                PipelineModelOption {
                    provider_id: "alpha".to_owned(),
                    provider_label: "Alpha".to_owned(),
                    model: "a2-model".to_owned(),
                },
                PipelineModelOption {
                    provider_id: "beta".to_owned(),
                    provider_label: "beta".to_owned(),
                    model: "b-model".to_owned(),
                },
            ],
            "enabled models keep order and are de-duplicated; a blank label falls back to the id"
        );

        assert!(pipeline_model_options(&RagSettings::default()).is_empty());
    }

    #[test]
    fn only_an_exact_stored_pair_matches_an_option() {
        let options = pipeline_model_options(&settings(vec![provider(
            "alpha",
            "Alpha",
            ProviderKind::OpenAiCompatible,
            "a-model",
            &["a-model", "a2-model"],
        )]));

        let exact = StoredPipelineModel {
            provider_id: "alpha".to_owned(),
            model: "a2-model".to_owned(),
        };
        assert!(options.iter().any(|option| {
            option.provider_id == exact.provider_id && option.model == exact.model
        }));
        assert!(validate_selection(&options, &exact).is_ok());

        let unknown_provider = StoredPipelineModel {
            provider_id: "missing".to_owned(),
            model: "a-model".to_owned(),
        };
        let error = validate_selection(&options, &unknown_provider)
            .expect_err("an unknown provider is rejected");
        assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "provider_id");

        let unknown_model = StoredPipelineModel {
            provider_id: "alpha".to_owned(),
            model: "missing-model".to_owned(),
        };
        let error =
            validate_selection(&options, &unknown_model).expect_err("an unknown model is rejected");
        assert_eq!(error.code(), inflow_domain::ErrorCode::ValidationError);
        assert_eq!(error.details()["field"], "model");
        assert_eq!(error.details()["allowed_models"][1], "a2-model");
    }

    #[test]
    fn stored_pipeline_model_decoding_is_strict() {
        assert_eq!(
            serde_json::from_str::<StoredPipelineModel>(
                r#"{"provider_id":"alpha","model":"a-model"}"#
            )
            .expect("the canonical shape decodes"),
            StoredPipelineModel {
                provider_id: "alpha".to_owned(),
                model: "a-model".to_owned(),
            }
        );
        assert!(serde_json::from_str::<StoredPipelineModel>("not-json").is_err());
        assert!(serde_json::from_str::<StoredPipelineModel>(
            r#"{"provider_id":"alpha","model":"a-model","extra":1}"#
        )
        .is_err());
    }

    #[test]
    fn non_empty_trims_and_treats_a_blank_field_as_absent() {
        assert_eq!(non_empty(Some("  ")), None);
        assert_eq!(non_empty(None), None);
        assert_eq!(non_empty(Some(" alpha ")), Some("alpha"));
    }
}
