//! In-process ONNX embedding provider.
//!
//! The provider is cheap to construct: it only records the model directory,
//! spec and device preference. Loading the ONNX session (hundreds of megabytes
//! for `bge-m3`) happens lazily on the first `embed` call and is cached inside
//! the provider instance, so retrieval, status reads and the worker do not pay
//! for it unless text is actually embedded.
//!
//! On Windows the session is created with ONNX Runtime's DirectML execution
//! provider when the configured device is `auto`. A GPU that is unusable (no
//! DirectX 12 device, an outdated `DirectML.dll`, an operator the driver
//! rejects, or an out-of-memory batch) falls back to a CPU session and the
//! fallback is reported through [`EmbeddingProvider::device_report`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use fastembed::{
    ExecutionProviderDispatch, InitOptionsUserDefined, Pooling as FastPooling, TextEmbedding,
    TokenizerFiles, UserDefinedEmbeddingModel,
};
use inflow_domain::{redact_sensitive, ErrorCode, IwError, Result};
use inflow_storage::vectors::Embedder;

use crate::builtin::catalog::{BuiltinModelSpec, BuiltinPooling};
use crate::contracts::{DeviceReport, EmbeddingProvider};
use crate::settings::EmbeddingDevice;

/// Stable provider id written into embedding generations.
pub const BUILTIN_ONNX_PROVIDER_ID: &str = "builtin_onnx";

/// Batch size handed to ONNX Runtime.
const EMBED_BATCH: usize = 32;

/// Threads used by one ONNX session; keeps laptops responsive.
const MAX_INTRA_THREADS: usize = 4;

/// Diagnostic budget for a failed model load or embed.
const MAX_ERROR_CHARS: usize = 200;

/// The device a loaded session actually runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveDevice {
    Gpu,
    Cpu,
}

impl ActiveDevice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

/// One loaded ONNX session plus the device it was created for.
struct LoadedSession {
    model: TextEmbedding,
    active: ActiveDevice,
}

/// Device state shared with status reads without waiting on the session lock.
#[derive(Debug, Default)]
struct SessionState {
    active: Option<ActiveDevice>,
    detail: Option<String>,
}

/// An in-process ONNX text embedder backed by a downloaded model directory.
pub struct BuiltinOnnxEmbedding {
    spec: &'static BuiltinModelSpec,
    directory: PathBuf,
    device: EmbeddingDevice,
    session: Mutex<Option<LoadedSession>>,
    state: Mutex<SessionState>,
}

/// Process-wide cache of loaded providers.
///
/// Retrieval, the worker and status reads all build a provider from settings;
/// without this cache every call would reload a 20–570 MB ONNX session. The key
/// includes the directory, catalog id, width and device, so replacing a model,
/// changing the accelerator or the data directory cannot silently reuse the
/// wrong session.
static PROVIDERS: OnceLock<Mutex<HashMap<String, Arc<dyn EmbeddingProvider>>>> = OnceLock::new();

fn providers() -> &'static Mutex<HashMap<String, Arc<dyn EmbeddingProvider>>> {
    PROVIDERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reuse one provider per model directory and device.
pub(crate) fn shared_provider(
    spec: &'static BuiltinModelSpec,
    directory: PathBuf,
    device: EmbeddingDevice,
) -> Arc<dyn EmbeddingProvider> {
    let key = format!(
        "{}|{}|{}|{}",
        directory.to_string_lossy(),
        spec.id,
        spec.dimensions,
        device.as_str()
    );
    let mut cache = providers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(provider) = cache.get(&key) {
        return Arc::clone(provider);
    }
    let provider: Arc<dyn EmbeddingProvider> =
        Arc::new(BuiltinOnnxEmbedding::new(spec, directory, device));
    cache.insert(key, Arc::clone(&provider));
    provider
}

/// Drop every cached ONNX session.
///
/// Called after a model is installed, deleted, reselected or the device
/// changes. Running callers keep their `Arc`; the next build starts from the
/// new files.
pub fn clear_model_cache() {
    providers()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clear();
}

impl BuiltinOnnxEmbedding {
    /// Build a provider over `directory`; no file is read yet.
    #[must_use]
    pub fn new(
        spec: &'static BuiltinModelSpec,
        directory: impl Into<PathBuf>,
        device: EmbeddingDevice,
    ) -> Self {
        Self {
            spec,
            directory: directory.into(),
            device,
            session: Mutex::new(None),
            state: Mutex::new(SessionState::default()),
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

    /// The configured accelerator preference.
    #[must_use]
    pub fn device(&self) -> EmbeddingDevice {
        self.device
    }

    /// Load the session once, reusing it for every later call.
    fn session(&self) -> Result<MutexGuard<'_, Option<LoadedSession>>> {
        let mut guard = self.session.lock().unwrap_or_else(|poisoned| {
            // A panic while embedding must not take the whole core down; the
            // model is rebuilt on the next call.
            poisoned.into_inner()
        });
        if guard.is_none() {
            let (loaded, detail) = self.load_requested_device()?;
            self.set_state(Some(loaded.active), detail);
            *guard = Some(loaded);
        }
        Ok(guard)
    }

    fn set_state(&self, active: Option<ActiveDevice>, detail: Option<String>) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.active = active;
        state.detail = detail;
    }

    /// Load the session for the configured device, falling back to CPU.
    ///
    /// A GPU attempt that fails at session creation is reported in the returned
    /// detail instead of failing the provider; inference-time GPU failures are
    /// handled by [`BuiltinOnnxEmbedding::embed_prefixed`].
    fn load_requested_device(&self) -> Result<(LoadedSession, Option<String>)> {
        let cpu_fallback = |model: TextEmbedding, detail: Option<String>| {
            (
                LoadedSession {
                    model,
                    active: ActiveDevice::Cpu,
                },
                detail,
            )
        };
        match self.device {
            EmbeddingDevice::Cpu => Ok(cpu_fallback(self.load_session(false)?, None)),
            // DirectML only exists on Windows; elsewhere `auto` is simply CPU
            // with no fallback notice.
            EmbeddingDevice::Auto if !cfg!(windows) => {
                Ok(cpu_fallback(self.load_session(false)?, None))
            }
            EmbeddingDevice::Auto => match self.load_session(true) {
                Ok(model) => Ok((
                    LoadedSession {
                        model,
                        active: ActiveDevice::Gpu,
                    },
                    None,
                )),
                Err(error) => {
                    let detail = format!(
                        "GPU unavailable, using CPU: {}",
                        redact_sensitive(&error.to_string(), MAX_ERROR_CHARS)
                    );
                    Ok(cpu_fallback(self.load_session(false)?, Some(detail)))
                }
            },
        }
    }

    fn load_session(&self, use_gpu: bool) -> Result<TextEmbedding> {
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
        let mut options = InitOptionsUserDefined::new()
            .with_max_length(self.spec.max_tokens)
            .with_intra_threads(threads);
        if use_gpu {
            let providers = directml_execution_providers().ok_or_else(|| {
                IwError::new(
                    ErrorCode::EmbeddingUnavailable,
                    "the DirectML execution provider is not available",
                )
                .with_detail("model", self.spec.id)
            })?;
            options = options.with_execution_providers(providers);
        }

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
        let mut guard = self.session()?;
        let attempt = {
            let loaded = guard
                .as_mut()
                .ok_or_else(|| IwError::internal("the built-in embedding session disappeared"))?;
            loaded.model.embed(prepared.clone(), Some(EMBED_BATCH))
        };
        match attempt {
            Ok(vectors) => self.validate_vectors(texts.len(), vectors),
            Err(error) if self.active_device(&guard) == Some(ActiveDevice::Gpu) => {
                // A DirectML graph may be rejected by the driver, the loaded
                // DirectML runtime or available GPU memory. Rebuild one CPU
                // session and retry the same batch once instead of failing the
                // whole indexing run.
                let detail = format!(
                    "GPU inference failed, using CPU: {}",
                    redact_sensitive(&error.to_string(), MAX_ERROR_CHARS)
                );
                let cpu = self.load_session(false)?;
                *guard = Some(LoadedSession {
                    model: cpu,
                    active: ActiveDevice::Cpu,
                });
                self.set_state(Some(ActiveDevice::Cpu), Some(detail));
                let loaded = guard.as_mut().ok_or_else(|| {
                    IwError::internal("the built-in embedding session disappeared")
                })?;
                let vectors = loaded
                    .model
                    .embed(prepared, Some(EMBED_BATCH))
                    .map_err(|error| self.embed_error(&error))?;
                self.validate_vectors(texts.len(), vectors)
            }
            Err(error) => Err(self.embed_error(&error)),
        }
    }

    fn active_device(&self, guard: &MutexGuard<'_, Option<LoadedSession>>) -> Option<ActiveDevice> {
        guard.as_ref().map(|loaded| loaded.active)
    }

    fn validate_vectors(
        &self,
        expected_len: usize,
        vectors: Vec<Vec<f32>>,
    ) -> Result<Vec<Vec<f32>>> {
        if vectors.len() != expected_len {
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

    fn embed_error(&self, error: &fastembed::Error) -> IwError {
        let reason = redact_sensitive(&error.to_string(), MAX_ERROR_CHARS);
        IwError::new(
            ErrorCode::EmbeddingProviderError,
            "the built-in embedding model failed",
        )
        .with_detail("model", self.spec.id)
        .with_detail("reason", reason)
    }
}

/// DirectML is only compiled in on Windows; other targets always stay on CPU.
#[cfg(windows)]
fn directml_execution_providers() -> Option<Vec<ExecutionProviderDispatch>> {
    use ort::ep::ExecutionProvider;

    match ort::ep::DirectML::is_available() {
        // Surface registration failures instead of silently accepting an
        // unusable session: the caller then rebuilds a CPU session and reports
        // the reason in the device status.
        Ok(true) => Some(vec![ort::ep::DirectML::default()
            .build()
            .error_on_failure()]),
        _ => None,
    }
}

#[cfg(not(windows))]
fn directml_execution_providers() -> Option<Vec<ExecutionProviderDispatch>> {
    None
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

    fn device_report(&self) -> Option<DeviceReport> {
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Some(DeviceReport {
            requested: self.device.as_str(),
            active: state.active.map(ActiveDevice::as_str),
            detail: state.detail.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::builtin::catalog::default_model;

    #[test]
    fn missing_files_mean_unavailable_not_a_load() {
        let spec = default_model();
        let provider = BuiltinOnnxEmbedding::new(
            spec,
            "__iw_missing_embedding_model__",
            EmbeddingDevice::Auto,
        );
        assert!(!provider.available());
        assert_eq!(provider.dimensions(), spec.dimensions);
        assert_eq!(provider.provider_id(), BUILTIN_ONNX_PROVIDER_ID);
        let error = provider.embed(&["text".to_owned()]).unwrap_err();
        assert_eq!(error.code(), ErrorCode::EmbeddingUnavailable);
    }

    #[test]
    fn provider_identity_is_stable() {
        let spec = default_model();
        let provider = BuiltinOnnxEmbedding::new(spec, "unused", EmbeddingDevice::Cpu);
        assert_eq!(provider.model(), spec.id);
        assert_eq!(provider.dimensions(), spec.dimensions);
        assert_eq!(provider.provider_id(), BUILTIN_ONNX_PROVIDER_ID);
        let report = provider
            .device_report()
            .expect("the built-in provider reports a device");
        assert_eq!(report.requested, "cpu");
        assert_eq!(report.active, None);
    }

    #[test]
    fn shared_provider_separates_devices() {
        let spec = default_model();
        let directory =
            std::env::temp_dir().join(format!("inflow-rag-provider-cache-{}", std::process::id()));
        let auto = shared_provider(spec, directory.clone(), EmbeddingDevice::Auto);
        let auto_again = shared_provider(spec, directory.clone(), EmbeddingDevice::Auto);
        let cpu = shared_provider(spec, directory, EmbeddingDevice::Cpu);
        assert!(Arc::ptr_eq(&auto, &auto_again));
        assert!(!Arc::ptr_eq(&auto, &cpu));
        assert_eq!(auto.device_report().unwrap().requested, "auto");
        assert_eq!(cpu.device_report().unwrap().requested, "cpu");
        clear_model_cache();
    }
}
