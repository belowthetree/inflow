//! Parsing of untrusted local bytes into canonical text and diagnostics.
//!
//! The crate deliberately separates pure parser plugins from persistence. The
//! only database-aware component is the M3 parse-job handler, which composes
//! `inflow-jobs` and `inflow-storage`; UI callers still go through `inflow-core`.
//!
//! ## Layers
//!
//! * [`contracts`] — the frozen `ParseInput`/`ParsedDocument`/`Parser`
//!   contract shared by every plugin and by the registry;
//! * [`registry`] — ordered plugin selection, input/output limits, provenance
//!   validation and the panic boundary around plugin code;
//! * [`text`], [`markdown`], [`json`], [`html`] — the built-in text-format
//!   plugins, their capabilities and their shared strict UTF-8 decoder;
//! * [`docx`], [`xlsx`], [`pptx`] — the Office parsers and their shared
//!   [`archive`] ZIP expansion budget;
//! * [`ocr`], [`windows_ocr`], [`image`] — OCR engines and the image parser;
//! * [`pdf`], [`pdf_render`] — the pdfium text-layer parser, its scanned-page OCR
//!   fallback and the process-wide pdfium dynamic-library backend;
//! * [`asr`], [`media`] — the whisper.cpp adapter, its explicit ffmpeg
//!   pre-transcode step and the audio/video transcription parser;
//! * [`chunking`] — the versioned structure-aware chunker used by the indexed
//!   generation;
//! * [`classification`] — deterministic local category, format and keyword tags;
//! * [`settings`] — the persisted, validated OCR/ASR settings and their
//!   `app_metadata` storage;
//! * [`builtin`] — the OCR/ASR engine factories, the safe parsing status and the
//!   default ten-parser registry assembly;
//! * [`handler`] — the real `parse_document` [`JobHandler`](inflow_jobs::JobHandler)
//!   (persisted item/asset/source only, one-transaction derived write) and the
//!   core worker-pass registry assembly with a pinned ASR scratch root;
//! * [`engines`] — injectable OCR, PDF rendering and transcription boundaries.
//!
//! Parsers never execute input, never touch the network and never write to the
//! database; a failed parse produces a stable error instead of empty text.

pub mod archive;
pub mod asr;
pub mod builtin;
pub mod chunking;
pub mod classification;
pub mod contracts;
pub mod docx;
pub mod engines;
pub mod folder;
pub mod handler;
pub mod html;
pub mod image;
pub mod json;
pub mod macos_ocr;
pub mod markdown;
pub mod media;
pub mod model3d;
pub mod ocr;
pub mod pdf;
pub mod pdf_render;
pub mod pptx;
pub mod registry;
pub mod settings;
pub mod text;
pub mod webpage;
pub mod windows_ocr;
pub mod xlsx;

pub use archive::ensure_zip_budget;
pub use asr::{
    transcriber_hint, NullTranscriber, WhisperCliTranscriber, ASR_DIAGNOSTIC_MAX_CHARS,
    ASR_INSTALL_HINT, ASR_LANGUAGE_ENV, DEFAULT_ASR_LANGUAGE, DEFAULT_ASR_TIMEOUT_SECONDS,
    DEFAULT_FFMPEG_TIMEOUT_SECONDS, FFMPEG_ENV, FFMPEG_HINT, NULL_ASR_NAME, WHISPER_CLI_ENV,
    WHISPER_CLI_HINT, WHISPER_CLI_NAME, WHISPER_MODEL_ENV,
};
pub use builtin::{
    build_default_registry, build_default_registry_with_library,
    build_default_registry_with_library_and_scratch, build_model_renderer, build_ocr_engine,
    build_parsing_status, build_parsing_status_value, build_transcriber,
    ParsingEngineStatusPayload, ParsingStatusPayload,
};
pub use chunking::{chunk_text, TextChunker, CHUNKER_VERSION};
pub use classification::{
    classify_item, classify_text, Classification, CATEGORIES, CATEGORY_DOCUMENT, CATEGORY_EMAIL,
    CATEGORY_FILE, CATEGORY_FOLDER, CATEGORY_IMAGE, CATEGORY_MEDIA, CATEGORY_MODEL_3D,
    CATEGORY_NOTE, CATEGORY_OTHER, CATEGORY_WEBPAGE,
};
pub use contracts::{ParseInput, ParsedDocument, ParsedSnapshot, Parser, ParserCapabilities};
pub use docx::{DocxParser, DOCX_PARSER_ID, DOCX_PARSER_VERSION};
pub use engines::{
    ModelSnapshotRenderer, OcrEngine, PdfRenderer, RenderedPage, RenderedSnapshot,
    SnapshotRenderOptions, TranscribeInput, Transcriber,
};
pub use folder::{
    build_folder_sample_registry, format_family_for_extension, is_ignored_dir_name,
    is_opaque_package_bundle_dir_name, is_secret_file_name, scan_folder, scan_folder_for_locale,
    scan_folder_incremental, scan_folder_incremental_for_locale, AnalyzeFolderHandler,
    FolderDiffSummary, FolderExtensionBucket, FolderFormatBucket, FolderLargestFileStat,
    FolderScanBudgets, FolderScanOutcome, FolderStatsPayload, FolderSubdirStat,
    IncrementalFolderScan, FOLDER_PARSER_ID, FOLDER_PARSER_VERSION, REANALYZE_FOLDER_KEY_PREFIX,
};
pub use handler::{
    build_worker_registry, build_worker_registry_for_locale, ParseHandler,
    REANALYZE_PARSE_KEY_PREFIX,
};
pub use html::{HtmlParser, HTML_PARSER_ID, HTML_PARSER_VERSION};
pub use image::{ImageOcrParser, IMAGE_OCR_PARSER_ID, IMAGE_OCR_PARSER_VERSION};
pub use json::{JsonParser, JSON_PARSER_ID, JSON_PARSER_VERSION};
pub use macos_ocr::{AppleVisionOcrEngine, APPLE_VISION_OCR_HINT, APPLE_VISION_OCR_NAME};
pub use markdown::{Heading, MarkdownParser, MARKDOWN_PARSER_ID, MARKDOWN_PARSER_VERSION};
pub use media::{MediaTranscriberParser, MEDIA_ASR_PARSER_ID, MEDIA_ASR_PARSER_VERSION};
pub use model3d::scene::{ModelScene, ModelSceneSummary};
pub use model3d::software_renderer::{
    NullModelRenderer, SoftwareModelRenderer, NULL_RENDERER_NAME, SOFTWARE_RENDERER_NAME,
};
pub use model3d::{
    render_options_for_settings, Model3dParser, MODEL_3D_PARSER_ID, MODEL_3D_PARSER_VERSION,
};
pub use ocr::{
    engine_hint, NullOcrEngine, TesseractOcrEngine, DEFAULT_TESSERACT_LANGUAGES,
    DEFAULT_TESSERACT_TIMEOUT_SECONDS, NULL_OCR_NAME, TESSERACT_OCR_HINT, TESSERACT_OCR_NAME,
    WINDOWS_OCR_HINT,
};
pub use pdf::{PdfParser, PDF_PARSER_ID, PDF_PARSER_VERSION};
pub use pdf_render::{
    PdfiumLibrary, PdfiumLibrarySource, PdfiumRenderer, DEFAULT_RENDER_DPI, PDFIUM_DLL_ENV,
    PDFIUM_HINT, PDFIUM_RENDERER_NAME,
};
pub use pptx::{PptxParser, PPTX_PARSER_ID, PPTX_PARSER_VERSION};
pub use registry::ParserRegistry;
pub use settings::{
    load_settings, merge_settings, save_settings, ParsingSettings, PARSING_SETTINGS_KEY,
    PARSING_SETTINGS_VERSION,
};
pub use text::{
    clamp_text, decode_utf8_text, TextParser, TEXT_PARSER_ID, TEXT_PARSER_VERSION, UTF8_BOM,
};
pub use windows_ocr::{
    available_language_tags, clean_ocr_text, WindowsOcrEngine, WINDOWS_OCR_NAME,
};
pub use xlsx::{XlsxParser, XLSX_PARSER_ID, XLSX_PARSER_VERSION};

use std::path::{Path, PathBuf};

/// Find `name` across an ordered list of candidate binary directories.
pub(crate) fn find_executable_in_dirs(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for directory in dirs {
        let candidate = directory.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let executable = directory.join(format!("{name}.exe"));
            if executable.is_file() {
                return Some(executable);
            }
        }
    }
    None
}

/// Resolve an external tool binary by explicit path, `PATH`, and caller-supplied
/// fallback directories.
pub(crate) fn resolve_executable_with_fallbacks(
    name: &str,
    fallback_dirs: &[PathBuf],
) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.is_absolute() || name.contains('/') || name.contains('\\') {
        return path.is_file().then(|| path.to_path_buf());
    }

    let env_dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|paths| std::env::split_paths(&paths).collect())
        .unwrap_or_default();
    if let Some(found) = find_executable_in_dirs(name, &env_dirs) {
        return Some(found);
    }

    find_executable_in_dirs(name, fallback_dirs)
}

/// Resolve an external tool binary by explicit path, `PATH`, and (on macOS)
/// standard app-bundle / Homebrew fallback locations.
pub(crate) fn resolve_executable(name: &str) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut fallback_dirs = Vec::with_capacity(3);
        if let Some(exe_dir) = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
        {
            fallback_dirs.push(exe_dir);
        }
        fallback_dirs.push(PathBuf::from("/opt/homebrew/bin"));
        fallback_dirs.push(PathBuf::from("/usr/local/bin"));
        resolve_executable_with_fallbacks(name, &fallback_dirs)
    }

    #[cfg(not(target_os = "macos"))]
    {
        resolve_executable_with_fallbacks(name, &[])
    }
}

#[cfg(test)]
mod tests {
    use super::find_executable_in_dirs;
    use inflow_testkit::TempDataDir;

    #[test]
    fn find_executable_in_dirs_respects_order_and_returns_none_when_missing() {
        let root = TempDataDir::new();
        let first = root.join("first");
        let second = root.join("second");
        std::fs::create_dir_all(&first).expect("create first dir");
        std::fs::create_dir_all(&second).expect("create second dir");

        let bin_second = second.join("sample-tool");
        std::fs::write(&bin_second, b"second").expect("write second tool");
        let dirs = vec![first.clone(), second];
        assert_eq!(
            find_executable_in_dirs("sample-tool", &dirs),
            Some(bin_second)
        );

        let bin_first = first.join("sample-tool");
        std::fs::write(&bin_first, b"first").expect("write first tool");
        assert_eq!(
            find_executable_in_dirs("sample-tool", &dirs),
            Some(bin_first)
        );

        assert_eq!(find_executable_in_dirs("missing-tool", &dirs), None);
    }
}
