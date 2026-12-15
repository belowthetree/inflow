//! Default registry assembly, engine factories and safe parsing status.
//!
//! The Windows OCR tests are real: they hard-fail (never skip) when no
//! WinRT OCR recognizer is installed (preferring `zh-Hans-CN` when available
//! and adapting to the installed recognizer such as `en-US` on CI), and they
//! never pass with a stub engine.
//! The default-parser tests use the real built-in plugins, real fixtures and the
//! real pdfium library; the only fixtures are the ones already used by T3–T5.

use std::path::Path;

use inflow_domain::ErrorCode;
use inflow_parsing::{
    build_default_registry, build_default_registry_with_library, build_ocr_engine,
    build_parsing_status_value, build_transcriber, ParseInput, ParserRegistry, ParsingSettings,
    PdfiumLibrary,
};
#[cfg(windows)]
use inflow_parsing::{OcrEngine, WindowsOcrEngine};
use inflow_testkit::TempDataDir;
use serde_json::{json, Map, Value};

const ITEM_ID: &str = "00000000-0000-0000-0000-0000000000a6";

const ZH_TEXT_IMAGE: &[u8] = include_bytes!("fixtures/images/zh_text.png");
#[cfg(windows)]
const EN_TEXT_IMAGE: &[u8] = include_bytes!("fixtures/images/en_text.png");
const ZH_SCANNED_PDF: &[u8] = include_bytes!("fixtures/pdf/zh-scanned-1p.pdf");
const EN_PDF: &[u8] = include_bytes!("fixtures/pdf/en-hermes-kanban-spec.pdf");
const SPEECH_WAV: &[u8] = include_bytes!("fixtures/media/speech_zh.wav");

fn input(data: &[u8], mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data.to_vec(), mime_type, name).expect("valid parse input")
}

fn settings(pairs: &[(&str, Value)]) -> ParsingSettings {
    let mut patch = Map::new();
    for (key, value) in pairs {
        patch.insert((*key).to_owned(), value.clone());
    }
    ParsingSettings::default()
        .merge(&patch)
        .expect("valid parsing settings")
}

fn registry(settings: &ParsingSettings) -> ParserRegistry {
    build_default_registry(settings).expect("default registry")
}

/// The real Windows OCR regression must fail loudly, never skip.
///
/// Like the T3/T4 tests, the real-WinRT cases are Windows-only at compile time;
/// when `zh-Hans-CN` is present they run all Chinese assertions, and on
/// English-only hosts (such as GitHub `windows-latest`) they run real WinRT
/// OCR against the installed recognizer pack.
#[cfg(windows)]
fn require_windows_ocr() -> (String, bool) {
    let tags = inflow_parsing::available_language_tags().unwrap_or_default();
    assert!(
        !tags.is_empty(),
        "real Windows OCR has no installed recognizer language"
    );
    let has_zh = tags.iter().any(|tag| {
        let lower = tag.to_ascii_lowercase();
        lower.starts_with("zh-hans") || lower.starts_with("zh-cn")
    });
    let lang = if has_zh {
        "zh-Hans-CN".to_owned()
    } else {
        tags.iter()
            .find(|tag| tag.to_ascii_lowercase().starts_with("en-"))
            .cloned()
            .unwrap_or_else(|| tags[0].clone())
    };
    let engine = WindowsOcrEngine::new(Some(&lang));
    assert!(
        engine.available(),
        "real Windows OCR {lang} is unavailable; installed tags = {tags:?}"
    );
    (lang, has_zh)
}

#[cfg(windows)]
fn windows_ocr_image_fixture(has_zh: bool) -> (&'static [u8], &'static str) {
    if has_zh {
        (ZH_TEXT_IMAGE, "zh_text.png")
    } else {
        (EN_TEXT_IMAGE, "en_text.png")
    }
}

#[cfg(windows)]
fn assert_windows_ocr_image_text(text: &str, has_zh: bool) {
    if has_zh {
        for key in ["信息管家", "本地优先", "知识库", "2026"] {
            assert!(
                text.contains(key),
                "expected {key:?} in real Windows OCR text: {text:?}"
            );
        }
        assert!(
            !text.contains("信 息"),
            "inter-CJK spaces were not cleaned: {text:?}"
        );
    } else {
        assert!(
            text.to_ascii_lowercase().contains("infowor") && text.contains("2026"),
            "expected English fixture tokens in real Windows OCR text: {text:?}"
        );
    }
}

#[test]
fn default_registry_registers_the_eleven_parsers_in_frozen_order() {
    let registry = registry(&ParsingSettings::default());
    assert_eq!(
        registry.parser_ids(),
        [
            "builtin.text",
            "builtin.markdown",
            "builtin.json",
            "builtin.html",
            "builtin.pdf",
            "builtin.docx",
            "builtin.xlsx",
            "builtin.pptx",
            "builtin.image_ocr",
            "builtin.media_asr",
            "builtin.model_3d",
        ]
    );
    assert_eq!(registry.len(), 11);
    for (parser_id, priority) in [
        ("builtin.text", 10),
        ("builtin.markdown", 20),
        ("builtin.json", 30),
        ("builtin.html", 25),
        ("builtin.pdf", 30),
        ("builtin.docx", 30),
        ("builtin.xlsx", 30),
        ("builtin.pptx", 30),
        ("builtin.image_ocr", 20),
        ("builtin.media_asr", 15),
        ("builtin.model_3d", 30),
    ] {
        let parser = registry
            .get(parser_id)
            .unwrap_or_else(|| panic!("{parser_id} must be registered"));
        assert_eq!(parser.capabilities().priority(), priority, "{parser_id}");
    }

    let text = registry
        .parse(&input(b"hello world", "text/plain", "notes.txt"))
        .expect("text parse");
    assert_eq!(text.parser_id(), "builtin.text");
    let markdown = registry
        .parse(&input(b"# Title\n\nbody", "text/markdown", "notes.md"))
        .expect("markdown parse");
    assert_eq!(markdown.parser_id(), "builtin.markdown");
    assert_eq!(markdown.title(), Some("Title"));
}

#[test]
fn off_ocr_settings_make_image_and_scanned_pdf_parsing_fail_for_real() {
    let off = settings(&[("ocr_engine", json!("off"))]);
    let library = PdfiumLibrary::discover();
    assert!(library.available(), "real pdfium must be available");
    let registry =
        build_default_registry_with_library(&off, library).expect("registry with real pdfium");

    let image_error = registry
        .parse(&input(ZH_TEXT_IMAGE, "image/png", "zh_text.png"))
        .expect_err("an off OCR engine must not parse images");
    assert_eq!(image_error.code(), ErrorCode::ImageOcrUnavailable);
    assert_eq!(image_error.details()["engine"], "null");

    let pdf_error = registry
        .parse(&input(
            ZH_SCANNED_PDF,
            "application/pdf",
            "zh-scanned-1p.pdf",
        ))
        .expect_err("a scanned PDF needs an OCR engine");
    assert_eq!(pdf_error.code(), ErrorCode::PdfNoText);
    assert_eq!(pdf_error.details()["reason"], "no_ocr_engine");
    assert_eq!(pdf_error.details()["ocr_available"], json!(false));
}

#[cfg(windows)]
#[test]
fn switching_to_windows_takes_effect_in_the_next_registry_with_real_ocr() {
    let (lang, has_zh) = require_windows_ocr();
    let (image_bytes, image_name) = windows_ocr_image_fixture(has_zh);
    let off = settings(&[("ocr_engine", json!("off"))]);
    let off_registry = registry(&off);
    let error = off_registry
        .parse(&input(image_bytes, "image/png", image_name))
        .expect_err("the off OCR engine must fail");
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);

    let windows = settings(&[
        ("ocr_engine", json!("windows")),
        ("windows_ocr_language", json!(lang)),
    ]);
    let windows_registry = registry(&windows);
    let document = windows_registry
        .parse(&input(image_bytes, "image/png", image_name))
        .expect("real Windows OCR must read test fixture");
    assert_eq!(document.parser_id(), "builtin.image_ocr");
    assert_eq!(document.metadata()["ocr_engine"], "windows-ocr");
    assert_windows_ocr_image_text(document.text(), has_zh);
}

#[cfg(windows)]
#[test]
fn auto_settings_prefer_real_windows_ocr_and_report_the_resolved_language() {
    let (lang, has_zh) = require_windows_ocr();
    let (image_bytes, image_name) = windows_ocr_image_fixture(has_zh);
    let auto = settings(&[("windows_ocr_language", json!(lang))]);
    assert_eq!(auto.ocr_engine(), "auto");

    let status = build_parsing_status_value(&auto).expect("parsing status");
    assert_eq!(status["ocr"]["mode"], "auto");
    assert_eq!(status["ocr"]["engine"], "windows-ocr");
    assert_eq!(status["ocr"]["available"], json!(true));
    let probe = WindowsOcrEngine::new(Some(&lang));
    let resolved = probe
        .resolved_language_name()
        .expect("resolved recognizer language")
        .to_owned();
    let detail = status["ocr"]["detail"].as_str().expect("OCR detail text");
    assert_eq!(
        detail,
        format!("Windows OCR recognizer language: {resolved}")
    );

    // The auto assembly also parses a real image end to end.
    let registry = registry(&auto);
    let document = registry
        .parse(&input(image_bytes, "image/png", image_name))
        .expect("auto mode must use the real Windows OCR engine");
    assert_windows_ocr_image_text(document.text(), has_zh);
}

#[test]
fn status_shape_is_stable_and_details_never_echo_configured_paths() {
    let configured = settings(&[
        ("ocr_engine", json!("tesseract")),
        ("tesseract_path", json!(r"C:\Tools\secret-tesseract.exe")),
        ("ocr_languages", json!("eng")),
        ("asr_engine", json!("whisper_cpp")),
        ("asr_command", json!(r"C:\Tools\private\whisper-cli.exe")),
        ("asr_model", json!(r"C:\Models\secret-ggml.bin")),
        ("asr_language", json!("en")),
    ]);
    let status = build_parsing_status_value(&configured).expect("parsing status");
    let top = status.as_object().expect("status is an object");
    assert_eq!(top.len(), 4);
    assert_eq!(status["settings"], Value::Object(configured.to_map()));
    for section in ["ocr", "asr", "model3d"] {
        let engine_status = status[section]
            .as_object()
            .unwrap_or_else(|| panic!("{section} status must be an object"));
        assert_eq!(engine_status.len(), 4, "{section} status shape");
        for key in ["mode", "engine", "available", "detail"] {
            assert!(
                engine_status.contains_key(key),
                "{section}.{key} must be present"
            );
        }
        let detail = engine_status["detail"]
            .as_str()
            .expect("status detail is text");
        assert!(
            !detail.is_empty(),
            "{section} detail must explain the state"
        );
        for forbidden in [
            r"C:\",
            "C:/",
            "secret-tesseract",
            "whisper-cli.exe",
            "secret-ggml",
            "private",
        ] {
            assert!(
                !detail.contains(forbidden),
                "{section} detail leaked {forbidden:?}: {detail}"
            );
        }
    }

    assert_eq!(status["ocr"]["mode"], "tesseract");
    assert_eq!(status["ocr"]["engine"], "tesseract");
    assert_eq!(status["ocr"]["available"], json!(false));
    assert_eq!(
        status["ocr"]["detail"],
        "tesseract executable was not found; install it or configure tesseract_path"
    );
    assert_eq!(status["asr"]["mode"], "whisper_cpp");
    assert_eq!(status["asr"]["engine"], "whisper-cli");
    assert_eq!(status["asr"]["available"], json!(false));
    assert_eq!(
        status["asr"]["detail"],
        "whisper-cli executable and ggml model are missing"
    );
    assert_eq!(status["model3d"]["mode"], "auto");
    assert_eq!(status["model3d"]["engine"], "builtin-software");
    assert_eq!(status["model3d"]["available"], json!(true));

    // The factories themselves also refuse to fake availability.
    let ocr = build_ocr_engine(&configured).expect("tesseract engine");
    assert_eq!(ocr.name(), "tesseract");
    assert!(!ocr.available());
    let transcriber = build_transcriber(&configured).expect("whisper transcriber");
    assert_eq!(transcriber.name(), "whisper-cli");
    assert!(!transcriber.available());
}

#[test]
fn off_settings_report_honest_null_engines_in_status() {
    let off = settings(&[
        ("ocr_engine", json!("off")),
        ("asr_engine", json!("off")),
        ("model_renderer", json!("off")),
    ]);
    let status = build_parsing_status_value(&off).expect("parsing status");
    assert_eq!(status["ocr"]["engine"], "null");
    assert_eq!(status["ocr"]["available"], json!(false));
    assert_eq!(status["ocr"]["detail"], "OCR is disabled");
    assert_eq!(status["asr"]["engine"], "null");
    assert_eq!(status["asr"]["available"], json!(false));
    assert_eq!(status["asr"]["detail"], "speech transcription is disabled");
    assert_eq!(status["model3d"]["engine"], "null");
    assert_eq!(status["model3d"]["available"], json!(false));
    assert_eq!(
        status["model3d"]["detail"],
        "3D model snapshot rendering is disabled (metadata only)"
    );

    let ocr = build_ocr_engine(&off).expect("null OCR engine");
    assert_eq!(ocr.name(), "null");
    assert!(!ocr.available());
    let transcriber = build_transcriber(&off).expect("null transcriber");
    assert_eq!(transcriber.name(), "null");
    assert!(!transcriber.available());
}

#[test]
fn whisper_only_factory_never_falls_back_to_python_and_reports_missing_tools() {
    // `auto` constructs whisper-cli even on a machine without whisper installed;
    // it must never silently become the Python faster-whisper/whisper path.
    let auto = build_transcriber(&ParsingSettings::default()).expect("auto transcriber");
    assert_eq!(auto.name(), "whisper-cli");
    assert_ne!(auto.name(), "null");
    assert!(!auto.name().contains("faster"));

    let explicit = settings(&[
        ("asr_engine", json!("whisper_cpp")),
        (
            "asr_command",
            json!(r"C:\Tools\not-installed-whisper-cli.exe"),
        ),
        ("asr_model", json!(r"C:\Models\not-installed-ggml.bin")),
    ]);
    let transcriber = build_transcriber(&explicit).expect("whisper transcriber");
    assert_eq!(transcriber.name(), "whisper-cli");
    assert!(!transcriber.available());

    let registry = registry(&explicit);
    let error = registry
        .parse(&input(SPEECH_WAV, "audio/wav", "speech_zh.wav"))
        .expect_err("a missing whisper-cli must fail instead of faking a transcript");
    assert_eq!(error.code(), ErrorCode::TranscriptionUnavailable);
    assert_eq!(error.details()["engine"], "whisper-cli");
    assert_eq!(error.details()["reason"], "engine_unavailable");
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
}

#[cfg(windows)]
#[test]
fn real_scanned_pdf_shares_the_windows_ocr_engine_and_pdfium_library() {
    let (lang, has_zh) = require_windows_ocr();
    let (image_bytes, image_name) = windows_ocr_image_fixture(has_zh);
    let library = PdfiumLibrary::discover();
    assert!(library.available(), "real pdfium must be available");
    let windows = settings(&[
        ("ocr_engine", json!("windows")),
        ("windows_ocr_language", json!(lang)),
    ]);
    let registry =
        build_default_registry_with_library(&windows, library).expect("registry with real pdfium");

    let document = registry
        .parse(&input(
            ZH_SCANNED_PDF,
            "application/pdf",
            "zh-scanned-1p.pdf",
        ))
        .expect("real scanned PDF OCR end-to-end");
    assert_eq!(document.parser_id(), "builtin.pdf");
    assert_eq!(document.metadata()["ocr"], json!(true));
    assert_eq!(document.metadata()["ocr_engine"], "windows-ocr");
    if has_zh {
        for key in ["信息世界", "本文档用于验证", "PDF"] {
            assert!(
                document.text().contains(key),
                "expected {key:?} in real scanned PDF OCR text: {:?}",
                document.text()
            );
        }
    } else {
        assert!(
            document.text().contains("PDF"),
            "expected ASCII \"PDF\" in real scanned PDF OCR text: {:?}",
            document.text()
        );
        assert!(!document.text().contains('\u{FFFD}'));
    }

    // The same assembly's image parser uses the same real OCR configuration.
    let image = registry
        .parse(&input(image_bytes, "image/png", image_name))
        .expect("real Windows OCR image through the default registry");
    assert_windows_ocr_image_text(image.text(), has_zh);
}

#[cfg(windows)]
#[test]
fn windows_ocr_reads_english_fixtures_when_english_pack_is_installed() {
    let tags = inflow_parsing::available_language_tags().unwrap_or_default();
    let Some(en_tag) = tags
        .iter()
        .find(|tag| tag.to_ascii_lowercase().starts_with("en-"))
        .cloned()
    else {
        return;
    };
    let library = PdfiumLibrary::discover();
    assert!(library.available(), "real pdfium must be available");
    let windows = settings(&[
        ("ocr_engine", json!("windows")),
        ("windows_ocr_language", json!(en_tag)),
    ]);
    let registry =
        build_default_registry_with_library(&windows, library).expect("registry with real pdfium");

    let image = registry
        .parse(&input(EN_TEXT_IMAGE, "image/png", "en_text.png"))
        .expect("English Windows OCR image parse");
    assert_windows_ocr_image_text(image.text(), false);

    let scanned = registry
        .parse(&input(
            ZH_SCANNED_PDF,
            "application/pdf",
            "zh-scanned-1p.pdf",
        ))
        .expect("English Windows OCR scanned PDF parse");
    assert!(
        scanned.text().contains("PDF"),
        "expected ASCII \"PDF\" in English scanned PDF OCR output: {:?}",
        scanned.text()
    );
    assert!(!scanned.text().contains('\u{FFFD}'));
}

#[test]
fn an_explicit_pdfium_library_is_the_one_injected_into_the_pdf_parser() {
    // An explicitly missing library must be honoured by the parser instead of
    // being replaced by a second discovery.
    let unavailable = PdfiumLibrary::with_path("definitely-missing-pdfium.dll");
    assert!(!unavailable.available());
    let registry = build_default_registry_with_library(&ParsingSettings::default(), unavailable)
        .expect("registry with an unavailable pdfium");
    let error = registry
        .parse(&input(EN_PDF, "application/pdf", "hermes-kanban.pdf"))
        .expect_err("the injected missing pdfium must fail PDF parsing");
    assert_eq!(error.code(), ErrorCode::ParserDependencyMissing);
    assert_eq!(error.details()["dependency"], "pdfium");
    assert!(error.details()["reason"].is_string());

    // The real discovered library parses a text-layer PDF through the registry.
    let library = PdfiumLibrary::discover();
    assert!(library.available(), "real pdfium must be available");
    let registry = build_default_registry_with_library(&ParsingSettings::default(), library)
        .expect("registry");
    let document = registry
        .parse(&input(EN_PDF, "application/pdf", "hermes-kanban.pdf"))
        .expect("real text-layer PDF parse");
    assert_eq!(document.parser_id(), "builtin.pdf");
    assert!(document.text().contains("Hermes Kanban"));
}

#[cfg(not(windows))]
#[test]
fn windows_ocr_settings_are_honestly_unavailable_off_windows() {
    let windows = settings(&[
        ("ocr_engine", json!("windows")),
        ("windows_ocr_language", json!("zh-Hans-CN")),
    ]);
    let ocr = build_ocr_engine(&windows).expect("Windows OCR engine");
    assert_eq!(ocr.name(), "windows-ocr");
    assert!(!ocr.available());
    let status = build_parsing_status_value(&windows).expect("parsing status");
    assert_eq!(status["ocr"]["engine"], "windows-ocr");
    assert_eq!(status["ocr"]["available"], json!(false));
    assert!(status["ocr"]["detail"]
        .as_str()
        .is_some_and(|detail| !detail.is_empty()));

    let registry = registry(&windows);
    let error = registry
        .parse(&input(ZH_TEXT_IMAGE, "image/png", "zh_text.png"))
        .expect_err("Windows OCR is unavailable off Windows");
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
}

#[cfg(target_os = "macos")]
#[test]
fn auto_and_apple_vision_settings_parse_real_image_and_scanned_pdf() {
    let auto = ParsingSettings::default();
    assert_eq!(auto.ocr_engine(), "auto");
    let status = build_parsing_status_value(&auto).expect("parsing status");
    assert_eq!(status["ocr"]["mode"], "auto");
    assert_eq!(status["ocr"]["engine"], "apple-vision");
    assert_eq!(status["ocr"]["available"], json!(true));

    let apple = settings(&[("ocr_engine", json!("apple_vision"))]);
    let library = PdfiumLibrary::discover();
    assert!(library.available(), "real libpdfium must be available");
    let registry =
        build_default_registry_with_library(&apple, library).expect("registry with libpdfium");

    let image = registry
        .parse(&input(ZH_TEXT_IMAGE, "image/png", "zh_text.png"))
        .expect("Apple Vision OCR image parse");
    assert_eq!(image.parser_id(), "builtin.image_ocr");
    assert_eq!(image.metadata()["ocr_engine"], "apple-vision");
    assert!(image.text().contains("信息管家"));

    let scanned_pdf = registry
        .parse(&input(
            ZH_SCANNED_PDF,
            "application/pdf",
            "zh-scanned-1p.pdf",
        ))
        .expect("Apple Vision scanned PDF OCR end-to-end");
    assert_eq!(scanned_pdf.parser_id(), "builtin.pdf");
    assert_eq!(scanned_pdf.metadata()["ocr"], json!(true));
    assert_eq!(scanned_pdf.metadata()["ocr_engine"], "apple-vision");
    for key in ["信息世界", "本文档用于验证", "PDF"] {
        assert!(
            scanned_pdf.text().contains(key),
            "expected {key:?} in scanned PDF OCR text: {:?}",
            scanned_pdf.text()
        );
    }
}

#[cfg(not(target_os = "macos"))]
#[test]
fn apple_vision_settings_are_honestly_unavailable_off_macos() {
    let apple = settings(&[("ocr_engine", json!("apple_vision"))]);
    let ocr = build_ocr_engine(&apple).expect("Apple Vision OCR engine");
    assert_eq!(ocr.name(), "apple-vision");
    assert!(!ocr.available());
    let status = build_parsing_status_value(&apple).expect("parsing status");
    assert_eq!(status["ocr"]["engine"], "apple-vision");
    assert_eq!(status["ocr"]["available"], json!(false));

    let registry = registry(&apple);
    let error = registry
        .parse(&input(ZH_TEXT_IMAGE, "image/png", "zh_text.png"))
        .expect_err("Apple Vision OCR is unavailable off macOS");
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
}

#[cfg(windows)]
fn program_name(base: &str) -> String {
    format!("{base}.cmd")
}

#[cfg(not(windows))]
fn program_name(base: &str) -> String {
    format!("{base}.sh")
}

#[cfg(windows)]
fn marker_program(marker: &Path) -> String {
    format!("@echo off\r\necho executed > \"{}\"\r\n", marker.display())
}

#[cfg(not(windows))]
fn marker_program(marker: &Path) -> String {
    format!("#!/bin/sh\necho executed > '{}'\n", marker.display())
}

#[test]
fn building_engines_and_status_never_execute_the_configured_programs() {
    let directory = TempDataDir::new();
    let marker = directory.join("executed.txt");
    let program = directory.join(program_name("builtin-probe"));
    std::fs::write(&program, marker_program(&marker)).expect("write the probe program");
    let model = directory.join("ggml-model.bin");
    std::fs::write(&model, b"fake model").expect("write the fake model");
    let program_path = program.to_string_lossy().into_owned();
    let model_path = model.to_string_lossy().into_owned();
    let configured = settings(&[
        ("ocr_engine", json!("tesseract")),
        ("tesseract_path", Value::String(program_path.clone())),
        ("asr_engine", json!("whisper_cpp")),
        ("asr_command", Value::String(program_path)),
        ("asr_model", Value::String(model_path)),
    ]);

    // Constructing the engines, the status and the registry only resolves paths;
    // it must not spawn the configured programs.
    let transcriber = build_transcriber(&configured).expect("transcriber");
    let ocr = build_ocr_engine(&configured).expect("OCR engine");
    let status = build_parsing_status_value(&configured).expect("parsing status");
    let registry = registry(&configured);
    assert!(registry.get("builtin.image_ocr").is_some());
    assert!(ocr.available());
    assert!(transcriber.available());
    assert_eq!(status["asr"]["available"], json!(true));
    assert!(
        !marker.exists(),
        "building engines/status/registry must never execute the configured programs"
    );
}
