//! Extensible semantic item pipelines, dynamic relations and agent narratives.
//!
//! Public contracts and DDL are fixed by `docs/pipeline-narrative-design.md`.
//! The crate owns pipeline orchestration and its domain tables; `inflow-core` owns
//! provider construction and every external facade.

pub mod classification;
pub mod contracts;
pub mod folder_synthesis;
pub mod handler;
pub mod narrative;
pub mod registry;
pub mod relation;
pub mod runner;
pub mod semantic_index;
pub mod settings;
pub mod store;

mod model_json;

pub(crate) use inflow_domain::Result;

pub use contracts::*;
pub use folder_synthesis::{folder_synthesis_definition, FolderSynthesisStage};
pub use handler::PipelineHandler;
pub use registry::PipelineRegistry;
pub use semantic_index::{semantic_index_definition, SemanticIndexStage};
