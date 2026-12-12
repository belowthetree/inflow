//! Registry ordering and definition validation.
//!
//! Every test is pure: no database and no temporary directory is touched.

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_pipeline::contracts::{
    PipelineOptionDefinition, PipelineOptionKind, PipelineSettingValue, PipelineStage,
    StageContext, StageDefinition, StageFailure, StageOutcome,
};
use inflow_pipeline::registry::PipelineRegistry;

/// A definition-only stage: registration is what these tests exercise.
struct DefinitionStage {
    definition: StageDefinition,
}

impl PipelineStage for DefinitionStage {
    fn definition(&self) -> &StageDefinition {
        &self.definition
    }

    fn execute(
        &self,
        _context: &mut StageContext<'_>,
    ) -> std::result::Result<StageOutcome, StageFailure> {
        Ok(StageOutcome::completed(JsonMap::new()))
    }
}

fn stage(id: &str, ordinal: u32) -> DefinitionStage {
    DefinitionStage {
        definition: StageDefinition {
            id: id.to_owned(),
            name: format!("Fake {id}"),
            description: "test stage".to_owned(),
            ordinal,
            options: Vec::new(),
        },
    }
}

fn option(
    key: &str,
    kind: PipelineOptionKind,
    default: PipelineSettingValue,
) -> PipelineOptionDefinition {
    PipelineOptionDefinition {
        key: key.to_owned(),
        label: key.to_owned(),
        description: String::new(),
        kind,
        default,
        min: None,
        max: None,
    }
}

fn stage_with_options(
    id: &str,
    ordinal: u32,
    options: Vec<PipelineOptionDefinition>,
) -> DefinitionStage {
    DefinitionStage {
        definition: StageDefinition {
            id: id.to_owned(),
            name: format!("Fake {id}"),
            description: "test stage".to_owned(),
            ordinal,
            options,
        },
    }
}

fn field(error: &IwError) -> Option<&str> {
    error
        .details()
        .get("field")
        .and_then(|value| value.as_str())
}

#[test]
fn registrations_are_sorted_by_ordinal() {
    let mut registry = PipelineRegistry::new();
    assert!(registry.is_empty());
    assert_eq!(registry.len(), 0);
    assert!(registry.definitions().is_empty());
    assert!(registry.stages().is_empty());

    registry
        .register(stage("gamma", 30))
        .expect("register gamma");
    registry
        .register(stage("alpha", 10))
        .expect("register alpha");
    registry.register(stage("beta", 20)).expect("register beta");

    assert_eq!(registry.len(), 3);
    assert!(!registry.is_empty());
    let definitions = registry.definitions();
    let ids: Vec<&str> = definitions
        .iter()
        .map(|definition| definition.id.as_str())
        .collect();
    assert_eq!(ids, ["alpha", "beta", "gamma"]);
    let ordinals: Vec<u32> = registry
        .stages()
        .iter()
        .map(|candidate| candidate.definition().ordinal)
        .collect();
    assert_eq!(ordinals, [10, 20, 30]);
    assert_eq!(
        registry
            .stage("beta")
            .expect("registered beta")
            .definition()
            .ordinal,
        20
    );
    assert!(registry.stage("missing").is_none());
}

#[test]
fn duplicate_stage_id_is_rejected_without_adding_it() {
    let mut registry = PipelineRegistry::new();
    registry.register(stage("alpha", 10)).expect("first alpha");
    let error = registry
        .register(stage("alpha", 20))
        .expect_err("duplicate id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(field(&error), Some("stage_id"));
    assert_eq!(registry.len(), 1);
    assert!(registry.stage("alpha").is_some());
}

#[test]
fn duplicate_ordinal_is_rejected_without_adding_it() {
    let mut registry = PipelineRegistry::new();
    registry.register(stage("alpha", 10)).expect("first alpha");
    let error = registry
        .register(stage("beta", 10))
        .expect_err("duplicate ordinal");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(field(&error), Some("ordinal"));
    assert_eq!(registry.len(), 1);
    assert!(registry.stage("beta").is_none());
}

#[test]
fn invalid_definitions_are_rejected() {
    let mut registry = PipelineRegistry::new();

    let mut empty_name = stage("alpha", 10);
    empty_name.definition.name = "   ".to_owned();
    let error = registry.register(empty_name).expect_err("empty name");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(field(&error), Some("stage_name"));

    let error = registry
        .register(stage("alpha", 0))
        .expect_err("zero ordinal");
    assert_eq!(field(&error), Some("ordinal"));

    let duplicate_keys = stage_with_options(
        "alpha",
        10,
        vec![
            option(
                "max",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(1.0),
            ),
            option(
                "max",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(2.0),
            ),
        ],
    );
    let error = registry
        .register(duplicate_keys)
        .expect_err("duplicate option");
    assert_eq!(field(&error), Some("stage_options"));

    let wrong_default = stage_with_options(
        "alpha",
        10,
        vec![option(
            "flag",
            PipelineOptionKind::Boolean,
            PipelineSettingValue::Number(1.0),
        )],
    );
    let error = registry
        .register(wrong_default)
        .expect_err("wrong default kind");
    assert_eq!(field(&error), Some("stage_options"));

    let mut bounded = option(
        "count",
        PipelineOptionKind::Integer,
        PipelineSettingValue::Number(9.0),
    );
    bounded.min = Some(0.0);
    bounded.max = Some(5.0);
    let error = registry
        .register(stage_with_options("alpha", 10, vec![bounded]))
        .expect_err("default outside bounds");
    assert_eq!(field(&error), Some("stage_options"));

    let mut inverted = option(
        "ratio",
        PipelineOptionKind::Number,
        PipelineSettingValue::Number(0.5),
    );
    inverted.min = Some(1.0);
    inverted.max = Some(0.0);
    let error = registry
        .register(stage_with_options("alpha", 10, vec![inverted]))
        .expect_err("min above max");
    assert_eq!(field(&error), Some("stage_options"));

    assert!(registry.is_empty(), "no invalid stage may be retained");
}

#[test]
fn a_valid_definition_with_options_is_accepted() {
    let mut log = option(
        "level",
        PipelineOptionKind::Text,
        PipelineSettingValue::Text("info".to_owned()),
    );
    log.min = None;
    log.max = None;
    let mut registry = PipelineRegistry::new();
    registry
        .register(stage_with_options("alpha", 10, vec![log]))
        .expect("valid definition");
    let definitions = registry.definitions();
    assert_eq!(definitions.len(), 1);
    assert_eq!(
        definitions[0].options[0].default,
        PipelineSettingValue::Text("info".to_owned())
    );
}

#[test]
fn register_shared_accepts_an_already_shared_stage() {
    use std::sync::Arc;
    let mut registry = PipelineRegistry::new();
    let shared: Arc<dyn PipelineStage> = Arc::new(stage("alpha", 10));
    registry.register_shared(shared).expect("register shared");
    assert_eq!(registry.len(), 1);
    let error = registry
        .register_shared(Arc::new(stage("alpha", 20)))
        .expect_err("duplicate shared id");
    assert_eq!(error.code(), ErrorCode::ValidationError);
}

#[test]
fn registry_is_result_typed_for_callers() {
    // A compile-time guard that registration returns `inflow_domain::Result<()>`.
    let result: Result<()> = PipelineRegistry::new().register(stage("alpha", 10));
    result.expect("registration remains Result-typed");
}

#[test]
fn builtin_cloud_gates_default_to_allowed() {
    let definitions = inflow_pipeline::registry::builtin_definitions();
    let mut cloud_gated = Vec::new();
    for definition in &definitions {
        for option in &definition.options {
            if option.key != "allow_cloud" {
                continue;
            }
            cloud_gated.push(definition.id.as_str());
            assert_eq!(
                option.kind,
                PipelineOptionKind::Boolean,
                "{} allow_cloud must stay boolean",
                definition.id
            );
            assert_eq!(
                option.default,
                PipelineSettingValue::Bool(true),
                "{} must default to allowing cloud models",
                definition.id
            );
            assert!(
                option.description.contains("默认允许云端模型"),
                "{} allow_cloud must explain its default: {}",
                definition.id,
                option.description
            );
        }
    }
    assert_eq!(
        cloud_gated,
        [
            "semantic_classification",
            "narrative_update",
            "semantic_index",
            "folder_synthesis"
        ],
        "the model-backed stages and the remote-embedding stage own a cloud gate"
    );
}
