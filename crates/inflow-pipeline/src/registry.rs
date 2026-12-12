//! Ordered stage registry and built-in definitions (T1/T2).
//!
//! A [`PipelineRegistry`] owns at most one stage per `stage_id` and one stage
//! per `ordinal`; registration inserts into ordinal order so execution, settings
//! rendering and the job-details view all see the same stable sequence. Every
//! definition is validated on registration: a stage cannot enter the registry
//! with an empty id/name, a zero ordinal, duplicate option keys or an option
//! whose default contradicts its declared kind and bounds.
//!
//! The three built-in definitions below are the frozen T0 contract. T2 supplies
//! their `PipelineStage` implementations and [`PipelineRegistry::builtin`]
//! wires exactly those three in ordinal order; [`PipelineRegistry::new`] stays
//! empty so tests and callers can compose their own subset.

use std::collections::BTreeSet;
use std::sync::Arc;

use inflow_domain::{IwError, Result};

use crate::classification::SemanticClassificationStage;
use crate::contracts::{
    PipelineOptionDefinition, PipelineOptionKind, PipelineSettingValue, PipelineStage,
    StageDefinition,
};
use crate::folder_synthesis::{folder_synthesis_definition, FolderSynthesisStage};
use crate::narrative::NarrativeUpdateStage;
use crate::relation::RelationBuildStage;
use crate::semantic_index::SemanticIndexStage;

/// Largest accepted `stage_id` length (also enforced by the schema).
pub const MAX_STAGE_ID_CHARS: usize = 100;
/// Largest accepted human-readable stage name.
pub const MAX_STAGE_NAME_CHARS: usize = 200;
/// Largest accepted option key length.
pub const MAX_OPTION_KEY_CHARS: usize = 100;
/// Largest accepted default/declared text option length.
const MAX_OPTION_TEXT_CHARS: usize = 500;

pub(crate) fn option(
    key: &str,
    label: &str,
    description: &str,
    kind: PipelineOptionKind,
    default: PipelineSettingValue,
    min: Option<f64>,
    max: Option<f64>,
) -> PipelineOptionDefinition {
    PipelineOptionDefinition {
        key: key.to_owned(),
        label: label.to_owned(),
        description: description.to_owned(),
        kind,
        default,
        min,
        max,
    }
}

#[must_use]
pub fn semantic_classification_definition() -> StageDefinition {
    StageDefinition {
        id: "semantic_classification".to_owned(),
        name: "Agent 语义分类".to_owned(),
        description: "阅读当前信息，产出一个分类和一组关键词标签。".to_owned(),
        ordinal: 10,
        options: vec![
            option(
                "max_tags",
                "标签数量上限",
                "单次 Agent 分类最多保留的标签数。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(8.0),
                Some(0.0),
                Some(12.0),
            ),
            option(
                "allow_cloud",
                "允许云端模型",
                "默认允许云端模型，但条目本身仍须允许云端处理；secret 内容永不发送。",
                PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
        ],
    }
}

#[must_use]
pub fn relation_build_definition() -> StageDefinition {
    StageDefinition {
        id: "relation_build".to_owned(),
        name: "动态关联".to_owned(),
        description: "按共享分类与关键词标签重建当前信息的关联和证据。".to_owned(),
        ordinal: 20,
        options: vec![
            option(
                "min_score",
                "最低关联分数",
                "相同分类计 0.4，每个共享标签增加 0.3。",
                PipelineOptionKind::Number,
                PipelineSettingValue::Number(0.4),
                Some(0.0),
                Some(1.0),
            ),
            option(
                "max_candidates",
                "候选数量上限",
                "每次重建最多保留的高分关联数量。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(50.0),
                Some(1.0),
                Some(200.0),
            ),
            option(
                "semantic_candidates",
                "语义候选数量上限",
                "每次重建最多并入多少个已存向量下的语义近邻；0 表示不查语义近邻。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(20.0),
                Some(0.0),
                Some(100.0),
            ),
            option(
                "semantic_min_similarity",
                "语义最低相似度",
                "语义近邻的最低余弦相似度；低于它的近邻不会并入候选。",
                PipelineOptionKind::Number,
                PipelineSettingValue::Number(0.7),
                Some(0.0),
                Some(1.0),
            ),
            option(
                "semantic_weight",
                "语义权重",
                "0 表示关闭语义通道；开启后语义相似度只加分不减分，标签已有的分数不会被压低。",
                PipelineOptionKind::Number,
                PipelineSettingValue::Number(0.0),
                Some(0.0),
                Some(1.0),
            ),
        ],
    }
}

#[must_use]
pub fn narrative_update_definition() -> StageDefinition {
    StageDefinition {
        id: "narrative_update".to_owned(),
        name: "叙事更新".to_owned(),
        description: "列举关联信息的多个可能用途，并更新多对多叙事索引。".to_owned(),
        ordinal: 30,
        options: vec![
            option(
                "max_narratives",
                "叙事数量上限",
                "一个关联组件单次最多更新的叙事数量。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(4.0),
                Some(1.0),
                Some(8.0),
            ),
            option(
                "max_items",
                "叙事信息上限",
                "发送给模型和单个叙事允许引用的最大信息数。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(12.0),
                Some(2.0),
                Some(50.0),
            ),
            option(
                "max_purpose_chars",
                "叙事用途字数上限",
                "单条叙事用途（purpose）允许的最大字符数，同时用于提示词、工具约束和结果校验。",
                PipelineOptionKind::Integer,
                PipelineSettingValue::Number(crate::narrative::DEFAULT_MAX_PURPOSE_CHARS as f64),
                Some(crate::narrative::MIN_PURPOSE_CHARS_OPTION),
                Some(crate::narrative::MAX_PURPOSE_CHARS_OPTION),
            ),
            option(
                "allow_cloud",
                "允许云端模型",
                "默认允许云端模型；目标与每条参考信息仍须独立允许云端处理，secret 内容永不发送。",
                PipelineOptionKind::Boolean,
                PipelineSettingValue::Bool(true),
                None,
                None,
            ),
        ],
    }
}

#[must_use]
pub fn builtin_definitions() -> Vec<StageDefinition> {
    vec![
        semantic_classification_definition(),
        relation_build_definition(),
        narrative_update_definition(),
        crate::semantic_index::semantic_index_definition(),
        folder_synthesis_definition(),
    ]
}

/// An ordered set of implemented stages.
///
/// Cloning is cheap enough for one handler per job: the stages themselves are
/// shared through `Arc`, only the (tiny) ordered vector is copied. Registries
/// are normally built once and only read afterwards.
#[derive(Clone, Default)]
pub struct PipelineRegistry {
    stages: Vec<Arc<dyn PipelineStage>>,
}

impl PipelineRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The four built-in stages in their frozen execution order:
    /// `semantic_classification` (10), `relation_build` (20),
    /// `narrative_update` (30) and `semantic_index` (40).
    ///
    /// Registration is fallible because [`PipelineRegistry::register`] validates
    /// every definition; the built-in definitions are frozen constants, so a
    /// returned error means the registry contract itself was broken and the
    /// caller must fail closed instead of running a partial pipeline.
    ///
    /// # Errors
    ///
    /// `validation_error` from [`PipelineRegistry::register`] if a built-in
    /// definition were invalid, duplicated or shared another ordinal.
    pub fn builtin() -> Result<Self> {
        let mut registry = Self::new();
        registry.register(SemanticClassificationStage::new())?;
        registry.register(RelationBuildStage::new())?;
        registry.register(NarrativeUpdateStage::new())?;
        registry.register(SemanticIndexStage::new())?;
        registry.register(FolderSynthesisStage::new())?;
        Ok(registry)
    }

    /// Register a concrete stage.
    ///
    /// # Errors
    ///
    /// `validation_error` for an invalid definition, a duplicate `stage_id` or a
    /// duplicate ordinal. A rejected stage is not added.
    pub fn register<S>(&mut self, stage: S) -> Result<()>
    where
        S: PipelineStage + 'static,
    {
        self.register_shared(Arc::new(stage))
    }

    /// Register an already shared stage (used by T2 and tests that keep a typed
    /// handle for assertions).
    ///
    /// # Errors
    ///
    /// Same as [`PipelineRegistry::register`].
    pub fn register_shared(&mut self, stage: Arc<dyn PipelineStage>) -> Result<()> {
        let definition = stage.definition();
        validate_definition(definition)?;
        if let Some(existing) = self
            .stages
            .iter()
            .find(|candidate| candidate.definition().id == definition.id)
        {
            return Err(IwError::validation(
                "stage_id",
                format!("pipeline stage '{}' is already registered", definition.id),
            )
            .with_detail("stage_id", definition.id.clone())
            .with_detail("ordinal", existing.definition().ordinal));
        }
        if let Some(existing) = self
            .stages
            .iter()
            .find(|candidate| candidate.definition().ordinal == definition.ordinal)
        {
            return Err(IwError::validation(
                "ordinal",
                format!(
                    "pipeline stage ordinal {} is already used by '{}'",
                    definition.ordinal,
                    existing.definition().id
                ),
            )
            .with_detail("ordinal", definition.ordinal)
            .with_detail("existing_stage_id", existing.definition().id.clone()));
        }

        let position = self
            .stages
            .iter()
            .position(|candidate| candidate.definition().ordinal > definition.ordinal)
            .unwrap_or(self.stages.len());
        self.stages.insert(position, stage);
        Ok(())
    }

    /// The registered stages, ordered by ordinal.
    #[must_use]
    pub fn stages(&self) -> &[Arc<dyn PipelineStage>] {
        &self.stages
    }

    /// The registered definitions, ordered by ordinal.
    #[must_use]
    pub fn definitions(&self) -> Vec<StageDefinition> {
        self.stages
            .iter()
            .map(|stage| stage.definition().clone())
            .collect()
    }

    /// The stage registered under `stage_id`, if any.
    #[must_use]
    pub fn stage(&self, stage_id: &str) -> Option<Arc<dyn PipelineStage>> {
        self.stages
            .iter()
            .find(|stage| stage.definition().id == stage_id)
            .cloned()
    }

    /// Number of registered stages.
    #[must_use]
    pub fn len(&self) -> usize {
        self.stages.len()
    }

    /// Whether no stage is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.stages.is_empty()
    }
}

/// Validate one stage definition before it enters a registry.
fn validate_definition(definition: &StageDefinition) -> Result<()> {
    let id = definition.id.trim();
    if id.is_empty() || id.chars().count() > MAX_STAGE_ID_CHARS || id.contains('\0') {
        return Err(IwError::validation(
            "stage_id",
            "stage_id must be non-empty, at most 100 characters and NUL-free",
        )
        .with_detail("stage_id", definition.id.clone()));
    }
    if definition.ordinal == 0 {
        return Err(
            IwError::validation("ordinal", "stage ordinal must be positive")
                .with_detail("stage_id", definition.id.clone()),
        );
    }
    if definition.name.trim().is_empty() || definition.name.chars().count() > MAX_STAGE_NAME_CHARS {
        return Err(IwError::validation(
            "stage_name",
            "stage name must be non-empty and at most 200 characters",
        )
        .with_detail("stage_id", definition.id.clone()));
    }

    let mut keys = BTreeSet::new();
    for option in &definition.options {
        validate_option(definition, option)?;
        if !keys.insert(option.key.as_str()) {
            return Err(IwError::validation(
                "stage_options",
                format!(
                    "stage '{}' declares option '{}' more than once",
                    definition.id, option.key
                ),
            )
            .with_detail("stage_id", definition.id.clone())
            .with_detail("option", option.key.clone()));
        }
    }
    Ok(())
}

fn validate_option(definition: &StageDefinition, option: &PipelineOptionDefinition) -> Result<()> {
    let key = option.key.trim();
    if key.is_empty() || key.chars().count() > MAX_OPTION_KEY_CHARS || key.contains('\0') {
        return Err(IwError::validation(
            "stage_options",
            "option key must be non-empty, at most 100 characters and NUL-free",
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone()));
    }
    if option.label.trim().is_empty() {
        return Err(IwError::validation(
            "stage_options",
            format!("option '{}' must have a label", option.key),
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone()));
    }
    for bound in [option.min, option.max].into_iter().flatten() {
        if !bound.is_finite() {
            return Err(IwError::validation(
                "stage_options",
                format!("option '{}' has a non-finite bound", option.key),
            )
            .with_detail("stage_id", definition.id.clone())
            .with_detail("option", option.key.clone()));
        }
    }
    if let (Some(min), Some(max)) = (option.min, option.max) {
        if min > max {
            return Err(IwError::validation(
                "stage_options",
                format!("option '{}' has min greater than max", option.key),
            )
            .with_detail("stage_id", definition.id.clone())
            .with_detail("option", option.key.clone()));
        }
    }
    match (&option.kind, &option.default) {
        (PipelineOptionKind::Boolean, PipelineSettingValue::Bool(_)) => {
            reject_bounds(definition, option)?;
        }
        (PipelineOptionKind::Integer, PipelineSettingValue::Number(value)) => {
            if !value.is_finite() || value.fract() != 0.0 {
                return default_type_error(definition, option, "an integer");
            }
            check_bounds(definition, option, *value)?;
        }
        (PipelineOptionKind::Number, PipelineSettingValue::Number(value)) => {
            if !value.is_finite() {
                return default_type_error(definition, option, "a finite number");
            }
            check_bounds(definition, option, *value)?;
        }
        (PipelineOptionKind::Text, PipelineSettingValue::Text(value)) => {
            reject_bounds(definition, option)?;
            if value.contains('\0') || value.chars().count() > MAX_OPTION_TEXT_CHARS {
                return Err(IwError::validation(
                    "stage_options",
                    format!(
                        "option '{}' default text must be NUL-free and at most 500 characters",
                        option.key
                    ),
                )
                .with_detail("stage_id", definition.id.clone())
                .with_detail("option", option.key.clone()));
            }
        }
        (kind, _) => {
            let expected = match kind {
                PipelineOptionKind::Boolean => "a boolean",
                PipelineOptionKind::Integer => "an integer",
                PipelineOptionKind::Number => "a finite number",
                PipelineOptionKind::Text => "text",
            };
            return default_type_error(definition, option, expected);
        }
    }
    Ok(())
}

fn default_type_error(
    definition: &StageDefinition,
    option: &PipelineOptionDefinition,
    expected: &str,
) -> Result<()> {
    Err(IwError::validation(
        "stage_options",
        format!("option '{}' default must be {expected}", option.key),
    )
    .with_detail("stage_id", definition.id.clone())
    .with_detail("option", option.key.clone())
    .with_detail("expected", expected))
}

fn reject_bounds(definition: &StageDefinition, option: &PipelineOptionDefinition) -> Result<()> {
    if option.min.is_some() || option.max.is_some() {
        return Err(IwError::validation(
            "stage_options",
            format!(
                "option '{}' declares bounds but its kind is not numeric",
                option.key
            ),
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone()));
    }
    Ok(())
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
                "option '{}' default is outside its declared bounds",
                option.key
            ),
        )
        .with_detail("stage_id", definition.id.clone())
        .with_detail("option", option.key.clone())
        .with_detail("min", option.min)
        .with_detail("max", option.max));
    }
    Ok(())
}
