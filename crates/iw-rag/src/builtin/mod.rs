//! Built-in (in-process) embedding models.
//!
//! These models run inside the application through ONNX Runtime; no model
//! server is required. The catalog is compiled in: users may only name one of
//! these ids, never a URL or a filesystem path. Every file is pinned by size
//! and SHA-256, and [`BuiltinModelSpec::source_urls`] derives the only three
//! mirrors the downloader may use.

pub mod catalog;
pub mod provider;

pub use catalog::{
    default_model, model, models, BuiltinFileRole, BuiltinModelFile, BuiltinModelSpec,
    BuiltinPooling, DEFAULT_MODEL_ID, MODEL_COUNT,
};
pub use provider::{clear_model_cache, BuiltinOnnxEmbedding, BUILTIN_ONNX_PROVIDER_ID};
