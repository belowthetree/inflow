//! Default parser assembly and OCR/ASR engine factories.
//!
//! This module is the single place that turns validated [`ParsingSettings`] into
//! real engines and the default ten-parser registry. Factories are data-only:
//! they read the settings, resolve paths and construct adapters, but no
//! configured program runs until an explicit `available`/`recognize`/
//! `transcribe` call (loading settings never executes anything either).
//!
//! Assembly rules frozen for M3:
//!
//! * the registration order is `text → markdown → json → html → pdf → docx →
//!   xlsx → pptx → image_ocr → media_asr` and each parser keeps its own
//!   priority (`text` 10, `media_asr` 15, `markdown`/`image_ocr` 20, `html` 25,
//!   `json`/`pdf`/office 30);
//! * one OCR engine instance is injected into both the PDF parser and the image
//!   parser, and one transcriber into the media parser, so a settings change is
//!   reflected consistently by the next assembly;
//! * one resolved [`PdfiumLibrary`] handle is passed to both the PDF renderer and
//!   [`PdfParser::with_library`], so the text layer and scanned-page rendering
//!   can never bind two different DLLs;
//! * ASR only ever constructs [`WhisperCliTranscriber`]; the retired Python
//!   faster-whisper/whisper paths are validation errors, not fallbacks.
//!
//! Status details are safe diagnostics: they may name a resolved recognizer
//! language or say that a configured/missing dependency was found, but never
//! echo a command, model path, absolute path or secret.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use inflow_domain::{IwError, Locale, Result};
use serde::{Serialize, Serializer};
use serde_json::Value;

use crate::asr::{
    NullTranscriber, WhisperCliTranscriber, ASR_LANGUAGE_ENV, WHISPER_CLI_ENV, WHISPER_MODEL_ENV,
};
use crate::docx::DocxParser;
use crate::engines::{ModelSnapshotRenderer, OcrEngine, PdfRenderer, TranscribeInput, Transcriber};
use crate::html::HtmlParser;
use crate::image::ImageOcrParser;
use crate::json::JsonParser;
use crate::macos_ocr::AppleVisionOcrEngine;
use crate::markdown::MarkdownParser;
use crate::media::MediaTranscriberParser;
use crate::model3d::software_renderer::{NullModelRenderer, SoftwareModelRenderer};
use crate::model3d::{render_options_for_settings, Model3dParser};
use crate::ocr::{NullOcrEngine, TesseractOcrEngine};
use crate::pdf::PdfParser;
use crate::pdf_render::{PdfiumLibrary, PdfiumRenderer};
use crate::pptx::PptxParser;
use crate::registry::ParserRegistry;
use crate::settings::ParsingSettings;
use crate::text::TextParser;
use crate::windows_ocr::WindowsOcrEngine;
use crate::xlsx::XlsxParser;

/// Build the OCR engine selected by `settings.ocr_engine()`.
///
/// `off` uses the honest null engine, `windows` and `tesseract` pin one adapter,
/// and `auto` prefers an available Windows engine, then an available Tesseract,
/// and otherwise keeps the Windows engine so its install hint stays actionable.
/// Only `auto` probes availability while assembling; explicit modes report their
/// state through `OcrEngine::available` later.
///
/// # Errors
///
/// Propagates engine-construction `validation_error`s (for example a NUL byte
/// that bypassed the settings type) and the internal error for an unknown mode.
pub fn build_ocr_engine(settings: &ParsingSettings) -> Result<Arc<dyn OcrEngine>> {
    Ok(build_ocr(settings)?.into_arc())
}

/// Build the transcriber selected by `settings.asr_engine()`.
///
/// `off` uses [`NullTranscriber`]; `auto` and `whisper_cpp` both construct
/// [`WhisperCliTranscriber`] without any Python fallback. Blank settings fields
/// follow the adapter's environment resolution (`INFOWORLD_WHISPER_CLI`,
/// `INFOWORLD_WHISPER_MODEL`, `INFOWORLD_ASR_LANGUAGE`); a configured
/// `asr_command` is always treated as one executable path, never a shell or an
/// argument prefix.
///
/// # Errors
///
/// Propagates `validation_error`s from [`WhisperCliTranscriber::try_new`].
pub fn build_transcriber(settings: &ParsingSettings) -> Result<Arc<dyn Transcriber>> {
    Ok(build_transcriber_kind(settings, None)?.into_arc())
}

/// Build the 3D model snapshot renderer selected by `settings.model_renderer()`.
pub fn build_model_renderer(settings: &ParsingSettings) -> Result<Arc<dyn ModelSnapshotRenderer>> {
    Ok(build_model_renderer_kind(settings)?.into_arc())
}

/// Safe availability summary of one parsing engine.
#[derive(Debug, Clone, Serialize)]
pub struct ParsingEngineStatusPayload {
    /// The configured engine mode (`auto`, `windows`, `tesseract`, `off`, ...).
    pub mode: String,
    /// The engine that was actually constructed (`windows-ocr`, `null`, ...).
    pub engine: String,
    /// Whether the engine is usable right now.
    pub available: bool,
    /// Safe diagnostic text (never a command, path or secret).
    pub detail: String,
}

/// The typed `{settings, ocr, asr, model3d}` parsing-status payload.
///
/// This is the single source of truth for the status wire shape. `settings`
/// serializes exactly like the persisted [`ParsingSettings::to_map`] object, so
/// the snake_case key set is frozen by the contract test.
#[derive(Debug, Clone, Serialize)]
pub struct ParsingStatusPayload {
    #[serde(serialize_with = "serialize_settings")]
    pub settings: ParsingSettings,
    pub ocr: ParsingEngineStatusPayload,
    pub asr: ParsingEngineStatusPayload,
    pub model3d: ParsingEngineStatusPayload,
}

impl ParsingStatusPayload {
    fn new(
        settings: &ParsingSettings,
        ocr: ParsingEngineStatusPayload,
        asr: ParsingEngineStatusPayload,
        model3d: ParsingEngineStatusPayload,
    ) -> Self {
        Self {
            settings: settings.clone(),
            ocr,
            asr,
            model3d,
        }
    }
}

/// Serialize the nine persisted settings fields through [`ParsingSettings::to_map`].
fn serialize_settings<S>(
    settings: &ParsingSettings,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error>
where
    S: Serializer,
{
    settings.to_map().serialize(serializer)
}

/// Build the typed `{settings, ocr:{mode,engine,available,detail}, asr:{...}}`
/// status. Use [`build_parsing_status_value`] when the public `Value` shape is
/// what the caller needs.
///
/// The shape matches the Python status payload. `detail` is safe diagnostic text
/// only: it can contain a resolved Windows recognizer language name or a
/// configured/missing statement, but never a command, model path, absolute path
/// or secret. Building the status may probe engine availability (`auto` must
/// choose between Windows and Tesseract) but does not run a transcription.
///
/// # Errors
///
/// Propagates the same construction errors as [`build_ocr_engine`] and
/// [`build_transcriber`].
pub fn build_parsing_status(settings: &ParsingSettings) -> Result<ParsingStatusPayload> {
    let ocr = build_ocr(settings)?;
    let transcriber = build_transcriber_kind(settings, None)?;
    let model3d = build_model_renderer_kind(settings)?;
    Ok(ParsingStatusPayload::new(
        settings,
        ParsingEngineStatusPayload {
            mode: settings.ocr_engine().to_owned(),
            engine: ocr.name().to_owned(),
            available: ocr.available(),
            detail: ocr.detail(),
        },
        ParsingEngineStatusPayload {
            mode: settings.asr_engine().to_owned(),
            engine: transcriber.name().to_owned(),
            available: transcriber.available(),
            detail: transcriber.detail(),
        },
        ParsingEngineStatusPayload {
            mode: settings.model_renderer().to_owned(),
            engine: model3d.name().to_owned(),
            available: model3d.available(),
            detail: model3d.detail(settings),
        },
    ))
}

/// Serialize [`build_parsing_status`] into its public `Value` shape.
///
/// # Errors
///
/// Propagates the engine-construction errors of [`build_parsing_status`], plus
/// an `internal_error` if the payload cannot be serialized (a programming bug).
pub fn build_parsing_status_value(settings: &ParsingSettings) -> Result<Value> {
    let payload = build_parsing_status(settings)?;
    serde_json::to_value(payload)
        .map_err(|_| IwError::internal("the parsing status payload cannot be serialized"))
}

/// Build the registry with all ten built-in parsers and the default pdfium
/// discovery.
///
/// # Errors
///
/// Propagates engine construction and parser registration errors.
pub fn build_default_registry(settings: &ParsingSettings) -> Result<ParserRegistry> {
    build_default_registry_with_library_and_scratch(settings, PdfiumLibrary::discover(), None)
}

/// Build the registry around an explicitly resolved pdfium library.
///
/// Production assembly passes the packaged resource path through
/// [`PdfiumLibrary::with_path`]. The very same handle is given to the renderer
/// and the PDF parser, which preserves the "bind pdfium once" contract.
///
/// # Errors
///
/// Propagates engine construction and parser registration errors.
pub fn build_default_registry_with_library(
    settings: &ParsingSettings,
    library: PdfiumLibrary,
) -> Result<ParserRegistry> {
    build_default_registry_with_library_and_scratch(settings, library, None)
}

/// Build the default registry with explicit Pdfium and optional ASR scratch.
///
/// A worker passes `Some(<data>/tmp)` so captured media never spools through the
/// OS temp directory; status and ordinary callers use `None`.
///
/// # Errors
///
/// Propagates engine construction and parser registration errors.
pub fn build_default_registry_with_library_and_scratch(
    settings: &ParsingSettings,
    library: PdfiumLibrary,
    scratch_root: Option<&Path>,
) -> Result<ParserRegistry> {
    build_default_registry_for_locale(settings, library, scratch_root, Locale::ZhCn)
}

/// Variant of [`build_default_registry_with_library_and_scratch`] selecting the locale
/// for generated canonical Markdown templates (such as 3D model overviews).
pub fn build_default_registry_for_locale(
    settings: &ParsingSettings,
    library: PdfiumLibrary,
    scratch_root: Option<&Path>,
    locale: Locale,
) -> Result<ParserRegistry> {
    let ocr = build_ocr_engine(settings)?;
    let transcriber = build_transcriber_kind(settings, scratch_root)?.into_arc();
    let model_renderer = build_model_renderer(settings)?;
    let model_options = render_options_for_settings(
        settings.model_snapshot_edge_px(),
        settings.model_snapshot_views() == "sheet",
    );

    let renderer: Arc<dyn PdfRenderer> = Arc::new(PdfiumRenderer::with_library(library.clone()));
    let pdf = PdfParser::with_library(Arc::clone(&ocr), renderer, library)?;

    // Registration order is the deterministic tie-breaker; priorities make each
    // format-specific parser win over the generic text parser.
    let mut registry = ParserRegistry::new();
    registry.register(Arc::new(TextParser::try_new()?))?;
    registry.register(Arc::new(MarkdownParser::try_new()?))?;
    registry.register(Arc::new(JsonParser::try_new()?))?;
    registry.register(Arc::new(HtmlParser::try_new()?))?;
    registry.register(Arc::new(pdf))?;
    registry.register(Arc::new(DocxParser::try_new()?))?;
    registry.register(Arc::new(XlsxParser::try_new()?))?;
    registry.register(Arc::new(PptxParser::try_new()?))?;
    registry.register(Arc::new(ImageOcrParser::try_new(Arc::clone(&ocr))?))?;
    registry.register(Arc::new(MediaTranscriberParser::try_new(Arc::clone(
        &transcriber,
    ))?))?;
    registry.register(Arc::new(
        Model3dParser::with_options(model_renderer, model_options)?.with_locale(locale),
    ))?;
    Ok(registry)
}

/// The concrete OCR adapter chosen from the settings.
///
/// Keeping the concrete type until status is built lets the detail report the
/// resolved Windows recognizer language without downcasting a trait object.
enum SettingsOcrEngine {
    Null(NullOcrEngine),
    Windows(WindowsOcrEngine),
    AppleVision(AppleVisionOcrEngine),
    Tesseract(TesseractOcrEngine),
}

impl SettingsOcrEngine {
    fn into_arc(self) -> Arc<dyn OcrEngine> {
        Arc::new(self)
    }

    fn detail(&self) -> String {
        match self {
            Self::Null(_) => "OCR is disabled".to_owned(),
            Self::Windows(engine) => engine.resolved_language_name().map_or_else(
                || engine.install_hint().to_owned(),
                |language| format!("Windows OCR recognizer language: {language}"),
            ),
            Self::AppleVision(engine) => {
                if engine.available() {
                    "Apple Vision OCR is available (built-in macOS Vision framework)".to_owned()
                } else {
                    engine.install_hint().to_owned()
                }
            }
            Self::Tesseract(engine) => {
                if engine.available() {
                    "tesseract executable is available".to_owned()
                } else {
                    "tesseract executable was not found; install it or configure tesseract_path"
                        .to_owned()
                }
            }
        }
    }
}

impl OcrEngine for SettingsOcrEngine {
    fn name(&self) -> &str {
        match self {
            Self::Null(engine) => engine.name(),
            Self::Windows(engine) => engine.name(),
            Self::AppleVision(engine) => engine.name(),
            Self::Tesseract(engine) => engine.name(),
        }
    }

    fn available(&self) -> bool {
        match self {
            Self::Null(engine) => engine.available(),
            Self::Windows(engine) => engine.available(),
            Self::AppleVision(engine) => engine.available(),
            Self::Tesseract(engine) => engine.available(),
        }
    }

    fn recognize(&self, image_bytes: &[u8], mime_type: &str) -> Result<String> {
        match self {
            Self::Null(engine) => engine.recognize(image_bytes, mime_type),
            Self::Windows(engine) => engine.recognize(image_bytes, mime_type),
            Self::AppleVision(engine) => engine.recognize(image_bytes, mime_type),
            Self::Tesseract(engine) => engine.recognize(image_bytes, mime_type),
        }
    }
}

/// The concrete transcriber chosen from the settings (never a Python engine).
enum SettingsTranscriber {
    Null(NullTranscriber),
    Whisper(WhisperCliTranscriber),
}

impl SettingsTranscriber {
    fn into_arc(self) -> Arc<dyn Transcriber> {
        Arc::new(self)
    }

    fn detail(&self) -> String {
        match self {
            Self::Null(_) => "speech transcription is disabled".to_owned(),
            Self::Whisper(engine) => whisper_detail(engine),
        }
    }
}

impl Transcriber for SettingsTranscriber {
    fn name(&self) -> &str {
        match self {
            Self::Null(engine) => engine.name(),
            Self::Whisper(engine) => engine.name(),
        }
    }

    fn available(&self) -> bool {
        match self {
            Self::Null(engine) => engine.available(),
            Self::Whisper(engine) => engine.available(),
        }
    }

    fn transcribe(&self, input: TranscribeInput<'_>) -> Result<String> {
        match self {
            Self::Null(engine) => engine.transcribe(input),
            Self::Whisper(engine) => engine.transcribe(input),
        }
    }
}

fn build_ocr(settings: &ParsingSettings) -> Result<SettingsOcrEngine> {
    match settings.ocr_engine() {
        "off" => Ok(SettingsOcrEngine::Null(NullOcrEngine)),
        "windows" => Ok(SettingsOcrEngine::Windows(windows_engine(settings))),
        "apple_vision" => Ok(SettingsOcrEngine::AppleVision(AppleVisionOcrEngine::new(
            None,
        ))),
        "tesseract" => Ok(SettingsOcrEngine::Tesseract(tesseract_engine(settings)?)),
        "auto" => auto_ocr_engine(settings),
        other => Err(IwError::internal(format!(
            "unsupported OCR engine mode: {other}"
        ))),
    }
}

fn auto_ocr_engine(settings: &ParsingSettings) -> Result<SettingsOcrEngine> {
    if cfg!(windows) {
        let windows = windows_engine(settings);
        if windows.available() {
            return Ok(SettingsOcrEngine::Windows(windows));
        }
        let tesseract = tesseract_engine(settings)?;
        if tesseract.available() {
            return Ok(SettingsOcrEngine::Tesseract(tesseract));
        }
        // Windows' install hint is more actionable on the primary platform.
        return Ok(SettingsOcrEngine::Windows(windows));
    }
    if cfg!(target_os = "macos") {
        let apple_vision = AppleVisionOcrEngine::new(None);
        if apple_vision.available() {
            return Ok(SettingsOcrEngine::AppleVision(apple_vision));
        }
        return Ok(SettingsOcrEngine::Tesseract(tesseract_engine(settings)?));
    }
    Ok(SettingsOcrEngine::Tesseract(tesseract_engine(settings)?))
}

fn windows_engine(settings: &ParsingSettings) -> WindowsOcrEngine {
    let language_tag = settings.windows_ocr_language().trim();
    let language_tag = (!language_tag.is_empty()).then_some(language_tag);
    WindowsOcrEngine::new(language_tag)
}

fn tesseract_engine(settings: &ParsingSettings) -> Result<TesseractOcrEngine> {
    let configured = settings.tesseract_path().trim();
    let command = (!configured.is_empty()).then(|| vec![configured.to_owned()]);
    TesseractOcrEngine::try_new(command, settings.ocr_languages())
}

fn build_transcriber_kind(
    settings: &ParsingSettings,
    scratch_root: Option<&Path>,
) -> Result<SettingsTranscriber> {
    match settings.asr_engine() {
        "off" => Ok(SettingsTranscriber::Null(NullTranscriber)),
        "auto" | "whisper_cpp" => Ok(SettingsTranscriber::Whisper(whisper_engine(
            settings,
            scratch_root,
        )?)),
        other => Err(IwError::internal(format!(
            "unsupported ASR engine mode: {other}"
        ))),
    }
}

fn whisper_engine(
    settings: &ParsingSettings,
    scratch_root: Option<&Path>,
) -> Result<WhisperCliTranscriber> {
    // A configured value always wins; an empty one keeps the adapter's documented
    // environment fallback for that single field.
    let binary = configured_path(settings.asr_command(), WHISPER_CLI_ENV);
    let model = configured_path(settings.asr_model(), WHISPER_MODEL_ENV);
    let language = if settings.asr_language().is_empty() {
        std::env::var(ASR_LANGUAGE_ENV).unwrap_or_default()
    } else {
        settings.asr_language().to_owned()
    };
    let engine = WhisperCliTranscriber::try_new(binary.as_deref(), model.as_deref(), &language)?;
    Ok(match scratch_root {
        Some(root) => engine.with_scratch_root(root),
        None => engine,
    })
}

fn configured_path(value: &str, environment_key: &str) -> Option<PathBuf> {
    let trimmed = value.trim();
    if !trimmed.is_empty() {
        return Some(PathBuf::from(trimmed));
    }
    std::env::var_os(environment_key)
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty())
}

fn whisper_detail(engine: &WhisperCliTranscriber) -> String {
    if engine.available() {
        return "whisper-cli and a ggml model are available".to_owned();
    }
    let binary_ready = matches!(engine.binary(), Some(path) if path.is_file());
    let model_ready = matches!(engine.model(), Some(path) if path.is_file());
    match (binary_ready, model_ready) {
        (false, false) => "whisper-cli executable and ggml model are missing",
        (false, true) => "whisper-cli executable is missing",
        (true, false) => "ggml model file is missing",
        (true, true) => "whisper-cli is not usable",
    }
    .to_owned()
}

enum SettingsModelRenderer {
    Null(NullModelRenderer),
    Software(SoftwareModelRenderer),
}

impl SettingsModelRenderer {
    fn into_arc(self) -> Arc<dyn ModelSnapshotRenderer> {
        match self {
            Self::Null(engine) => Arc::new(engine),
            Self::Software(engine) => Arc::new(engine),
        }
    }

    fn name(&self) -> &str {
        match self {
            Self::Null(engine) => engine.name(),
            Self::Software(engine) => engine.name(),
        }
    }

    fn available(&self) -> bool {
        match self {
            Self::Null(engine) => engine.available(),
            Self::Software(engine) => engine.available(),
        }
    }

    fn detail(&self, settings: &ParsingSettings) -> String {
        match self {
            Self::Null(_) => "3D model snapshot rendering is disabled (metadata only)".to_owned(),
            Self::Software(_) => format!(
                "built-in CPU snapshot renderer ready (FBX/glTF/GLB/OBJ/STL/3MF, {}px, {})",
                settings.model_snapshot_size(),
                settings.model_snapshot_views(),
            ),
        }
    }
}

fn build_model_renderer_kind(settings: &ParsingSettings) -> Result<SettingsModelRenderer> {
    match settings.model_renderer() {
        "off" => Ok(SettingsModelRenderer::Null(NullModelRenderer)),
        "auto" | "software" => Ok(SettingsModelRenderer::Software(SoftwareModelRenderer)),
        other => Err(IwError::internal(format!(
            "unsupported 3D model renderer mode: {other}"
        ))),
    }
}
