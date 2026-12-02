//! In-process ONNX embedding provider.
//!
//! The provider is cheap to construct: it only records the model directory and
//! spec. Loading the ONNX session (hundreds of megabytes for `bge-m3`) happens
//! lazily on the first `embed` call and is cached inside the provider instance,
//! so retrieval, status reads and the worker do not pay for it unless text is
//! actually embedded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use fastembed::{
    InitOptionsUserDefined, Pooling as FastPooling, TextEmbedding, TokenizerFiles,
    UserDefinedEmbeddingModel,
};
use iw_domain::{redact_sensitive, ErrorCode, IwError, Result};
use iw_storage::vectors::Embedder;

use crate::builtin::catalog::{BuiltinModelSpec, BuiltinPooling};
use crate::contracts::EmbeddingProvider;

/// Stable provider id written into embedding generations.
pub const BUILTIN_ONNX_PROVIDER_ID: &str = "builtin_onnx";

/// Batch size handed to ONNX Runtime.
const EMBED_BATCH: usize = 32;

/// Threads used by one ONNX session; keeps laptops responsive.
const MAX_INTRA_THREADS: usize = 4;

/// Diagnostic budget for a failed model load.
const MAX_ERROR_CHARS: usize = 200;

/// An in-process ONNX text embedder backed by a downloaded model directory.
pub struct BuiltinOnnxEmbedding {
    spec: &'static BuiltinModelSpec,
    directory: PathBuf,
    session: Mutex<Option<TextEmbedding>>,
}

/// Process-wide cache of loaded providers.
///
/// Retrieval, the worker and status reads all build a provider from settings;
/// without this cache every call would reload a 20–570 MB ONNX session. The key
/// includes the directory, catalog id and width, so replacing a model or the
/// data directory cannot silently reuse the wrong session.
static PROVIDERS: OnceLock<Mutex<HashMap<String, Arc<dyn EmbeddingProvider>>>> = OnceLock::new();

fn providers() -> &'static Mutex<HashMap<String, Arc<dyn EmbeddingProvider>>> {
    PROVIDERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reuse one provider per model directory.
pub(crate) fn shared_provider(
    spec: &'static BuiltinModelSpec,
    directory: PathBuf,
) -> Arc<dyn EmbeddingProvider> {
    let key = format!(
        "{}|{}|{}",
        directory.to_string_lossy(),
        spec.id,
        spec.dimensions
    );
    let mut cache = providers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(provider) = cache.get(&key) {
        return Arc::clone(provider);
    }
    let provider: Arc<dyn EmbeddingProvider> = Arc::new(BuiltinOnnxEmbedding::new(spec, directory));
    cache.insert(key, Arc::clone(&provider));
    provider
}

/// Drop every cached ONNX session.
///
/// Called after a model is installed, deleted or reselected. Running callers
/// keep their `Arc`; the next build starts from the new files.
pub fn clear_model_cache() {
    providers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

impl BuiltinOnnxEmbedding {
    /// Build a provider over `directory`; no file is read yet.
    #[must_use]
    pub fn new(spec: &'static BuiltinModelSpec, directory: impl Into<PathBuf>) -> Self {
        Self {
            spec,
            directory: directory.into(),
            session: Mutex::new(None),
        }
    }

    /// The catalog entry backing this provider.
    #[must_use]
    pub fn spec(&self) -> &'static BuiltinModelSpec {
        self.spec
    }

    /// The model directory, for diagnostics that never leave the core.
    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Whether every pinned file exists with its exact expected length.
    ///
    /// This is a configuration check, not a load test: it performs no ONNX or
    /// network work, so it is safe to call from status/retrieval paths.
    #[must_use]
    pub fn files_present(&self) -> bool {
        self.spec.files.iter().all(|file| {
            std::fs::metadata(self.directory.join(file.path))
                .map(|metadata| metadata.is_file() && metadata.len() == file.size_bytes)
                .unwrap_or(false)
        })
    }

    /// Load the session once, reusing it for every later call.
    fn session(&self) -> Result<MutexGuard<'_, Option<TextEmbedding>>> {
        let mut guard = self.session.lock().unwrap_or_else(|poisoned| {
            // A panic while embedding must not take the whole core down; the
            // model is rebuilt on the next call.
            poisoned.into_inner()
        });
        if guard.is_none() {
            *guard = Some(self.load_session()?);
        }
        Ok(guard)
    }

    fn load_session(&self) -> Result<TextEmbedding> {
        let weights = self.read_file("onnx/model_int8.onnx")?;
        let config = self.read_file("config.json")?;
        let tokenizer = self.read_file("tokenizer.json")?;
        let tokenizer_config = self.read_file("tokenizer_config.json")?;
        let special_tokens = self.read_file("special_tokens_map.json")?;

        let files = TokenizerFiles {
            tokenizer_file: tokenizer,
            config_file: config,
            special_tokens_map_file: special_tokens,
            tokenizer_config_file: tokenizer_config,
        };
        let pooling = match self.spec.pooling {
            BuiltinPooling::Cls => FastPooling::Cls,
            BuiltinPooling::Mean => FastPooling::Mean,
        };
        let model = UserDefinedEmbeddingModel::new(weights, files).with_pooling(pooling);
        let threads = std::thread::available_parallelism()
            .map(|count| count.get().clamp(1, MAX_INTRA_THREADS))
            .unwrap_or(1);
        let options = InitOptionsUserDefined::new()
            .with_max_length(self.spec.max_tokens)
            .with_intra_threads(threads);

        TextEmbedding::try_new_from_user_defined(model, options).map_err(|error| {
            let reason = redact_sensitive(&error.to_string(), MAX_ERROR_CHARS);
            IwError::new(
                ErrorCode::EmbeddingProviderError,
                "the built-in embedding model could not be loaded",
            )
            .with_detail("model", self.spec.id)
            .with_detail("reason", reason)
        })
    }

    fn read_file(&self, path: &str) -> Result<Vec<u8>> {
        let expected = self.spec.file(path).ok_or_else(|| {
            IwError::internal("built-in embedding catalog is missing a required file")
                .with_detail("model", self.spec.id)
                .with_detail("file", path)
        })?;
        let full = self.directory.join(path);
        let metadata = std::fs::metadata(&full).map_err(|_| {
            IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "a built-in embedding model file is missing",
            )
            .with_detail("model", self.spec.id)
        })?;
        if !metadata.is_file() || metadata.len() != expected.size_bytes {
            return Err(IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "a built-in embedding model file has the wrong size",
            )
            .with_detail("model", self.spec.id));
        }
        std::fs::read(&full).map_err(|_| {
            IwError::new(
                ErrorCode::EmbeddingUnavailable,
                "a built-in embedding model file cannot be read",
            )
            .with_detail("model", self.spec.id)
        })
    }

    fn embed_prefixed(&self, texts: &[String], prefix: &str) -> Result<Vec<Vec<f32>>> {
        crate::embeddings::validate_texts(texts)?;
        let prepared: Vec<String> = if prefix.is_empty() {
            texts.to_vec()
        } else {
            texts.iter().map(|text| format!("{prefix}{text}")).collect()
        };
        let mut session = self.session()?;
        let session = session
            .as_mut()
            .ok_or_else(|| IwError::internal("the built-in embedding session disappeared"))?;
        let vectors = session
            .embed(prepared, Some(EMBED_BATCH))
            .map_err(|error| {
                let reason = redact_sensitive(&error.to_string(), MAX_ERROR_CHARS);
                IwError::new(
                    ErrorCode::EmbeddingProviderError,
                    "the built-in embedding model failed",
                )
                .with_detail("model", self.spec.id)
                .with_detail("reason", reason)
            })?;
        if vectors.len() != texts.len() {
            return Err(IwError::new(
                ErrorCode::EmbeddingProviderError,
                "the built-in embedding model returned a wrong number of vectors",
            )
            .with_detail("model", self.spec.id));
        }
        let expected = self.spec.dimensions as usize;
        for vector in &vectors {
            if vector.len() != expected || vector.iter().any(|value| !value.is_finite()) {
                return Err(IwError::new(
                    ErrorCode::EmbeddingDimensionMismatch,
                    "the built-in embedding model returned an unexpected vector",
                )
                .with_detail("model", self.spec.id)
                .with_detail("expected_dimensions", self.spec.dimensions));
            }
        }
        Ok(vectors)
    }
}

impl Embedder for BuiltinOnnxEmbedding {
    fn provider_id(&self) -> &str {
        BUILTIN_ONNX_PROVIDER_ID
    }

    fn model(&self) -> &str {
        self.spec.id
    }

    fn dimensions(&self) -> u32 {
        self.spec.dimensions
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.embed_prefixed(texts, self.spec.document_prefix)
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>> {
        crate::embeddings::validate_text(query, "query")?;
        let vectors = self.embed_prefixed(&[query.to_owned()], self.spec.query_prefix)?;
        vectors.into_iter().next().ok_or_else(|| {
            IwError::internal("the built-in embedding model returned no query vector")
        })
    }
}

impl EmbeddingProvider for BuiltinOnnxEmbedding {
    fn available(&self) -> bool {
        self.files_present()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::catalog::default_model;

    #[test]
    fn missing_files_mean_unavailable_not_a_load() {
        let spec = default_model();
        let provider = BuiltinOnnxEmbedding::new(spec, "__iw_missing_embedding_model__");
        assert!(!provider.available());
        assert_eq!(provider.dimensions(), spec.dimensions);
        assert_eq!(provider.provider_id(), BUILTIN_ONNX_PROVIDER_ID);
        let error = provider.embed(&["text".to_owned()]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::EmbeddingUnavailable);
    }

    #[test]
    fn provider_identity_is_stable() {
        let spec = default_model();
        let provider = BuiltinOnnxEmbedding::new(spec, "unused");
        assert_eq!(provider.model(), spec.id);
        assert_eq!(provider.dimensions(), spec.dimensions);
        assert_eq!(provider.provider_id(), BUILTIN_ONNX_PROVIDER_ID);
    }
}
