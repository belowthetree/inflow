//! The frozen catalog of built-in ONNX embedding models.
//!
//! Only int8 ONNX builds are shipped. Each entry pins the exact bytes of the
//! five files the provider needs (weights plus the tokenizer/config quartet),
//! so the downloader can verify a transfer before it is committed and the
//! provider can refuse a partial directory.
//!
//! Sources are deliberately fixed here: ModelScope first (fast in mainland
//! China), then the Hugging Face mirror, then Hugging Face itself. The files
//! are byte-identical across all three (verified against ModelScope SHA-256
//! metadata and Hugging Face LFS oids when the catalog was written).

/// Pooling strategy the ONNX graph needs for sentence embeddings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinPooling {
    /// First token (`[CLS]`); BGE models.
    Cls,
    /// Masked mean over tokens; MiniLM and E5.
    Mean,
}

/// What a catalog file is used for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinFileRole {
    /// The ONNX weights.
    Weights,
    /// `tokenizer.json`.
    Tokenizer,
    /// `tokenizer_config.json`.
    TokenizerConfig,
    /// `config.json` (model config consumed by the tokenizer loader).
    Config,
    /// `special_tokens_map.json`.
    SpecialTokensMap,
}

/// One pinned model file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinModelFile {
    /// Path relative to the model directory (for example `onnx/model_int8.onnx`).
    pub path: &'static str,
    /// What the provider uses the file for.
    pub role: BuiltinFileRole,
    /// Exact byte length.
    pub size_bytes: u64,
    /// Lower-case SHA-256 of the file.
    pub sha256: &'static str,
}

/// One downloadable, in-process embedding model.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltinModelSpec {
    /// Stable id stored in `rag_settings.embedding.model`.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// One-line description for the settings page.
    pub description: &'static str,
    /// Hugging Face/ModelScope repository (`Xenova/...`).
    pub repo: &'static str,
    /// Output width.
    pub dimensions: u32,
    /// Tokenizer truncation length.
    pub max_tokens: usize,
    /// Pooling strategy.
    pub pooling: BuiltinPooling,
    /// Prefix added to search queries (empty when the model needs none).
    pub query_prefix: &'static str,
    /// Prefix added to indexed document text (empty when none).
    pub document_prefix: &'static str,
    /// Human-readable language coverage.
    pub languages: &'static str,
    /// SPDX license identifier.
    pub license: &'static str,
    /// Model card URL that carries the license and usage terms.
    pub license_url: &'static str,
    /// Pinned files, weights first.
    pub files: &'static [BuiltinModelFile],
}

impl BuiltinModelSpec {
    /// Total download size of all files.
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|file| file.size_bytes).sum()
    }

    /// Find a pinned file by its relative path.
    #[must_use]
    pub fn file(&self, path: &str) -> Option<&'static BuiltinModelFile> {
        self.files.iter().find(|file| file.path == path)
    }

    /// The two tokenizer-related files plus the model config.
    #[must_use]
    pub fn config_file(&self) -> Option<&'static BuiltinModelFile> {
        self.files
            .iter()
            .find(|file| file.role == BuiltinFileRole::Config)
    }

    /// The weights file.
    #[must_use]
    pub fn weights(&self) -> Option<&'static BuiltinModelFile> {
        self.files
            .iter()
            .find(|file| file.role == BuiltinFileRole::Weights)
    }

    /// The three fixed mirror URLs for one pinned file.
    ///
    /// `repo` and `path` come from this frozen catalog, never from the caller.
    #[must_use]
    pub fn source_urls(&self, file: &BuiltinModelFile) -> [String; 3] {
        [
            format!(
                "https://modelscope.cn/models/{}/resolve/master/{}",
                self.repo, file.path
            ),
            format!(
                "https://hf-mirror.com/{}/resolve/main/{}",
                self.repo, file.path
            ),
            format!(
                "https://huggingface.co/{}/resolve/main/{}",
                self.repo, file.path
            ),
        ]
    }
}

/// Default model for a fresh built-in selection.
pub const DEFAULT_MODEL_ID: &str = "bge-small-zh-v1.5";

/// Number of catalog entries.
pub const MODEL_COUNT: usize = 3;

const FILES_BGE_SMALL: [BuiltinModelFile; 5] = [
    BuiltinModelFile {
        path: "onnx/model_int8.onnx",
        role: BuiltinFileRole::Weights,
        size_bytes: 23_903_394,
        sha256: "b9837c19ce154ff0726d398ee77abbc03a7faf0476c6f93016c84e531be7ebb5",
    },
    BuiltinModelFile {
        path: "config.json",
        role: BuiltinFileRole::Config,
        size_bytes: 716,
        sha256: "d4193ead3a810fd694fa8a31d7fc72fbaebc0668b603e398734bf2f6538ff42f",
    },
    BuiltinModelFile {
        path: "tokenizer.json",
        role: BuiltinFileRole::Tokenizer,
        size_bytes: 439_125,
        sha256: "48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26",
    },
    BuiltinModelFile {
        path: "tokenizer_config.json",
        role: BuiltinFileRole::TokenizerConfig,
        size_bytes: 367,
        sha256: "e6f3b96db926a37d4039995fbf5ad17de158dfb8f6343d607e4dbaad18d75f5a",
    },
    BuiltinModelFile {
        path: "special_tokens_map.json",
        role: BuiltinFileRole::SpecialTokensMap,
        size_bytes: 125,
        sha256: "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3",
    },
];

const FILES_BGE_M3: [BuiltinModelFile; 5] = [
    BuiltinModelFile {
        path: "onnx/model_int8.onnx",
        role: BuiltinFileRole::Weights,
        size_bytes: 568_456_694,
        sha256: "a206e10e995aa2a833924bcd725ba5dd6c3425cd34bac3cf2b5677cd2a1c51d6",
    },
    BuiltinModelFile {
        path: "config.json",
        role: BuiltinFileRole::Config,
        size_bytes: 770,
        sha256: "734a79bf12d388c1467a4e3ab625f45de7f6906cffcfb93a1eca1787504bed95",
    },
    BuiltinModelFile {
        path: "tokenizer.json",
        role: BuiltinFileRole::Tokenizer,
        size_bytes: 17_082_821,
        sha256: "6710678b12670bc442b99edc952c4d996ae309a7020c1fa0096dd245c2faf790",
    },
    BuiltinModelFile {
        path: "tokenizer_config.json",
        role: BuiltinFileRole::TokenizerConfig,
        size_bytes: 1_173,
        sha256: "7e4c1cc848840aeccdd763458c18dd525eb0f795c992e00ebe9c28554e7db2d4",
    },
    BuiltinModelFile {
        path: "special_tokens_map.json",
        role: BuiltinFileRole::SpecialTokensMap,
        size_bytes: 964,
        sha256: "8c785abebea9ae3257b61681b4e6fd8365ceafde980c21970d001e834cf10835",
    },
];

const FILES_MINILM: [BuiltinModelFile; 5] = [
    BuiltinModelFile {
        path: "onnx/model_int8.onnx",
        role: BuiltinFileRole::Weights,
        size_bytes: 22_972_370,
        sha256: "afdb6f1a0e45b715d0bb9b11772f032c399babd23bfc31fed1c170afc848bdb1",
    },
    BuiltinModelFile {
        path: "config.json",
        role: BuiltinFileRole::Config,
        size_bytes: 650,
        sha256: "7135149f7cffa1a573466c6e4d8423ed73b62fd2332c575bf738a0d033f70df7",
    },
    BuiltinModelFile {
        path: "tokenizer.json",
        role: BuiltinFileRole::Tokenizer,
        size_bytes: 711_661,
        sha256: "da0e79933b9ed51798a3ae27893d3c5fa4a201126cef75586296df9b4d2c62a0",
    },
    BuiltinModelFile {
        path: "tokenizer_config.json",
        role: BuiltinFileRole::TokenizerConfig,
        size_bytes: 366,
        sha256: "9261e7d79b44c8195c1cada2b453e55b00aeb81e907a6664974b4d7776172ab3",
    },
    BuiltinModelFile {
        path: "special_tokens_map.json",
        role: BuiltinFileRole::SpecialTokensMap,
        size_bytes: 125,
        sha256: "b6d346be366a7d1d48332dbc9fdf3bf8960b5d879522b7799ddba59e76237ee3",
    },
];

/// The frozen catalog, default model first.
pub const MODELS: [BuiltinModelSpec; MODEL_COUNT] = [
    BuiltinModelSpec {
        id: "bge-small-zh-v1.5",
        name: "BGE Small 中文",
        description: "体积最小、速度最快的中文模型，适合作为默认选择。",
        repo: "Xenova/bge-small-zh-v1.5",
        dimensions: 512,
        max_tokens: 512,
        pooling: BuiltinPooling::Cls,
        query_prefix: "为这个句子生成表示以用于检索相关文章：",
        document_prefix: "",
        languages: "中文",
        license: "MIT",
        license_url: "https://huggingface.co/BAAI/bge-small-zh-v1.5",
        files: &FILES_BGE_SMALL,
    },
    BuiltinModelSpec {
        id: "bge-m3",
        name: "BGE-M3 多语",
        description: "质量最好、支持 8192 上下文的多语模型；下载与内存占用较大。",
        repo: "Xenova/bge-m3",
        dimensions: 1024,
        max_tokens: 8192,
        pooling: BuiltinPooling::Cls,
        query_prefix: "",
        document_prefix: "",
        languages: "中文 / 英文 / 多语",
        license: "MIT",
        license_url: "https://huggingface.co/BAAI/bge-m3",
        files: &FILES_BGE_M3,
    },
    BuiltinModelSpec {
        id: "all-MiniLM-L6-v2",
        name: "MiniLM 英文",
        description: "最小的英文模型，速度快；中文内容不建议使用。",
        repo: "Xenova/all-MiniLM-L6-v2",
        dimensions: 384,
        max_tokens: 256,
        pooling: BuiltinPooling::Mean,
        query_prefix: "",
        document_prefix: "",
        languages: "英文",
        license: "Apache-2.0",
        license_url: "https://huggingface.co/sentence-transformers/all-MiniLM-L6-v2",
        files: &FILES_MINILM,
    },
];

/// Every catalog entry, default first.
#[must_use]
pub fn models() -> &'static [BuiltinModelSpec] {
    &MODELS
}

/// Look up one catalog entry by id.
#[must_use]
pub fn model(id: &str) -> Option<&'static BuiltinModelSpec> {
    MODELS.iter().find(|spec| spec.id == id)
}

/// The default catalog entry.
///
/// The catalog is compiled in, so this lookup cannot fail in a correct build.
#[must_use]
pub fn default_model() -> &'static BuiltinModelSpec {
    &MODELS[0]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn catalog_ids_are_unique_and_default_is_present() {
        let ids: BTreeSet<_> = models().iter().map(|spec| spec.id).collect();
        assert_eq!(ids.len(), MODEL_COUNT);
        assert!(model(DEFAULT_MODEL_ID).is_some());
        assert_eq!(default_model().id, DEFAULT_MODEL_ID);
    }

    #[test]
    fn every_model_pins_the_five_required_files() {
        for spec in models() {
            assert_eq!(spec.files.len(), 5, "{}", spec.id);
            for role in [
                BuiltinFileRole::Weights,
                BuiltinFileRole::Tokenizer,
                BuiltinFileRole::TokenizerConfig,
                BuiltinFileRole::Config,
                BuiltinFileRole::SpecialTokensMap,
            ] {
                assert!(
                    spec.files.iter().any(|file| file.role == role),
                    "{} misses {role:?}",
                    spec.id
                );
            }
            assert_eq!(spec.weights().unwrap().sha256.len(), 64);
            assert!(spec.total_bytes() > 0);
        }
    }

    #[test]
    fn source_urls_are_the_three_frozen_mirrors() {
        let spec = default_model();
        let file = spec.weights().unwrap();
        let urls = spec.source_urls(file);
        assert!(urls[0].starts_with("https://modelscope.cn/models/Xenova/"));
        assert!(urls[1].starts_with("https://hf-mirror.com/Xenova/"));
        assert!(urls[2].starts_with("https://huggingface.co/Xenova/"));
        for url in urls {
            assert!(url.ends_with("/onnx/model_int8.onnx"));
        }
    }

    #[test]
    fn dimensions_and_limits_match_the_published_model_cards() {
        let expected = [
            ("bge-small-zh-v1.5", 512u32, 512usize),
            ("bge-m3", 1024, 8192),
            ("all-MiniLM-L6-v2", 384, 256),
        ];
        for (id, dimensions, max_tokens) in expected {
            let spec = model(id).unwrap();
            assert_eq!(spec.dimensions, dimensions, "{id}");
            assert_eq!(spec.max_tokens, max_tokens, "{id}");
        }
    }
}
