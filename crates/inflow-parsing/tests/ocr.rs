//! OCR engines, image parsing and the real Windows OCR regression.
//!
//! The deterministic tests inject a fake [`OcrEngine`] or a controlled external
//! command. The `windows_ocr_*` tests talk to the real WinRT stack (preferring
//! `zh-Hans-CN` when installed and adapting to installed packs such as `en-US`
//! on CI); they are not `#[ignore]`d and never pass with a stub.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_parsing::{
    available_language_tags, AppleVisionOcrEngine, ImageOcrParser, OcrEngine, ParseInput,
    ParsedDocument, ParserRegistry, TesseractOcrEngine, WindowsOcrEngine,
    DEFAULT_TESSERACT_LANGUAGES, DEFAULT_TESSERACT_TIMEOUT_SECONDS, IMAGE_OCR_PARSER_ID,
    IMAGE_OCR_PARSER_VERSION,
};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000001";
const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\nfake-image";

const ZH_TEXT: &[u8] = include_bytes!("fixtures/images/zh_text.png");
const ZH_MULTILINE: &[u8] = include_bytes!("fixtures/images/zh_multiline.png");
const EN_TEXT: &[u8] = include_bytes!("fixtures/images/en_text.png");
const BLANK: &[u8] = include_bytes!("fixtures/images/blank.png");
const CORRUPT: &[u8] = include_bytes!("fixtures/images/corrupt.png");

struct FakeOcrEngine {
    name: &'static str,
    available: bool,
    reply: Result<String>,
    seen: Mutex<Option<(usize, String)>>,
}

impl FakeOcrEngine {
    fn new(name: &'static str, available: bool, reply: Result<String>) -> Self {
        Self {
            name,
            available,
            reply,
            seen: Mutex::new(None),
        }
    }

    fn seen(&self) -> Option<(usize, String)> {
        self.seen.lock().ok().and_then(|guard| guard.clone())
    }
}

impl OcrEngine for FakeOcrEngine {
    fn name(&self) -> &str {
        self.name
    }

    fn available(&self) -> bool {
        self.available
    }

    fn recognize(&self, image_bytes: &[u8], mime_type: &str) -> Result<String> {
        if let Ok(mut guard) = self.seen.lock() {
            *guard = Some((image_bytes.len(), mime_type.to_owned()));
        }
        match &self.reply {
            Ok(text) => Ok(text.clone()),
            Err(error) => Err(error.clone()),
        }
    }
}

fn registry_with(engine: Arc<dyn OcrEngine>) -> ParserRegistry {
    let mut registry = ParserRegistry::new();
    registry
        .register(Arc::new(
            ImageOcrParser::try_new(engine).expect("image OCR parser"),
        ))
        .expect("register image parser");
    registry
}

fn input(data: &[u8], mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data.to_vec(), mime_type, name).expect("valid parse input")
}

fn parse_image(
    registry: &ParserRegistry,
    data: &[u8],
    mime_type: &str,
    name: &str,
) -> Result<ParsedDocument> {
    registry.parse(&input(data, mime_type, name))
}

fn parse_error(registry: &ParserRegistry, data: &[u8], mime_type: &str, name: &str) -> IwError {
    parse_image(registry, data, mime_type, name).expect_err("parse must fail")
}

fn warning_contains(document: &ParsedDocument, needle: &str) -> bool {
    document
        .warnings()
        .iter()
        .any(|warning| warning.contains(needle))
}

// ---------------------------------------------------------------------------
// ImageOcrParser with injected engines
// ---------------------------------------------------------------------------

#[test]
fn image_parser_uses_the_injected_engine_and_reports_metadata() {
    let concrete = Arc::new(FakeOcrEngine::new(
        "fake-ocr",
        true,
        Ok("图片中的文字".to_owned()),
    ));
    let engine: Arc<dyn OcrEngine> = concrete.clone();
    let registry = registry_with(engine);
    let document =
        parse_image(&registry, ZH_TEXT, "image/png", "zh_text.png").expect("image parse");

    assert_eq!(document.parser_id(), IMAGE_OCR_PARSER_ID);
    assert_eq!(document.parser_version(), IMAGE_OCR_PARSER_VERSION);
    assert_eq!(document.text(), "图片中的文字");
    assert_eq!(document.metadata()["ocr"], true);
    assert_eq!(document.metadata()["ocr_engine"], "fake-ocr");
    assert_eq!(document.metadata()["mime_type"], "image/png");
    assert_eq!(document.metadata()["size_bytes"], ZH_TEXT.len() as u64);
    assert!(warning_contains(
        &document,
        "text extracted by fake-ocr OCR"
    ));
    assert!(warning_contains(
        &document,
        "OCR may misrecognise characters"
    ));
    assert_eq!(
        concrete.seen(),
        Some((ZH_TEXT.len(), "image/png".to_owned()))
    );
}

#[test]
fn image_parser_reports_a_missing_engine_with_an_actionable_hint() {
    let engine: Arc<dyn OcrEngine> = Arc::new(FakeOcrEngine::new(
        "fake-ocr",
        false,
        Ok("unused".to_owned()),
    ));
    let registry = registry_with(engine);
    let error = parse_error(&registry, ZH_TEXT, "image/png", "zh_text.png");
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
    assert_eq!(error.details()["engine"], "fake-ocr");
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
}

#[test]
fn image_parser_maps_engine_unavailable_and_passes_other_codes_through() {
    let unavailable: Arc<dyn OcrEngine> = Arc::new(FakeOcrEngine::new(
        "fake-ocr",
        true,
        Err(IwError::new(ErrorCode::OcrUnavailable, "no engine").with_detail("hint", "install one")),
    ));
    let error = parse_error(
        &registry_with(unavailable),
        ZH_TEXT,
        "image/png",
        "zh_text.png",
    );
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
    assert_eq!(error.details()["hint"], "install one");

    for code in [ErrorCode::OcrFailed, ErrorCode::OcrNoText] {
        let engine: Arc<dyn OcrEngine> = Arc::new(FakeOcrEngine::new(
            "fake-ocr",
            true,
            Err(IwError::new(code, "engine reply")),
        ));
        let error = parse_error(&registry_with(engine), ZH_TEXT, "image/png", "zh_text.png");
        assert_eq!(error.code(), code);
    }
}

#[test]
fn image_parser_rejects_empty_engine_text() {
    let engine: Arc<dyn OcrEngine> =
        Arc::new(FakeOcrEngine::new("fake-ocr", true, Ok("   ".to_owned())));
    let error = parse_error(&registry_with(engine), ZH_TEXT, "image/png", "zh_text.png");
    assert_eq!(error.code(), ErrorCode::OcrNoText);
}

#[test]
fn image_parser_clamps_oversized_text_with_a_warning() {
    let oversized = "字".repeat(limits::MAX_TEXT_CHARS + 10);
    let engine: Arc<dyn OcrEngine> = Arc::new(FakeOcrEngine::new("fake-ocr", true, Ok(oversized)));
    let document = parse_image(&registry_with(engine), ZH_TEXT, "image/png", "zh_text.png")
        .expect("oversized text is clamped");
    assert_eq!(document.text_length(), limits::MAX_TEXT_CHARS);
    assert!(warning_contains(
        &document,
        "canonical text truncated to 1000000 characters"
    ));
}

#[test]
fn image_parser_is_selected_by_mime_or_extension_and_reads_each_disk_fixture() {
    let concrete = Arc::new(FakeOcrEngine::new(
        "fake-ocr",
        true,
        Ok("fixture text".to_owned()),
    ));
    let engine: Arc<dyn OcrEngine> = concrete.clone();
    let registry = registry_with(engine);

    let cases = [
        (ZH_TEXT, "zh_text.png"),
        (ZH_MULTILINE, "zh_multiline.png"),
        (EN_TEXT, "en_text.png"),
        (BLANK, "blank.png"),
        (CORRUPT, "corrupt.png"),
    ];
    for (data, name) in cases {
        let document = parse_image(&registry, data, "application/octet-stream", name)
            .expect("extension must select the image parser");
        assert_eq!(document.parser_id(), IMAGE_OCR_PARSER_ID);
        assert_eq!(
            concrete.seen(),
            Some((data.len(), "application/octet-stream".to_owned()))
        );
    }

    let document = parse_image(&registry, ZH_TEXT, "image/png", "blob.bin")
        .expect("MIME prefix must select the image parser");
    assert_eq!(document.parser_id(), IMAGE_OCR_PARSER_ID);
}

// ---------------------------------------------------------------------------
// Tesseract CLI adapter with a controlled external program
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn shell_command(script: &Path) -> Vec<String> {
    vec![
        "cmd".to_owned(),
        "/c".to_owned(),
        script.display().to_string(),
    ]
}

#[cfg(not(windows))]
fn shell_command(script: &Path) -> Vec<String> {
    vec!["sh".to_owned(), script.display().to_string()]
}

#[cfg(windows)]
fn success_script(args_file: &Path) -> String {
    format!(
        "@echo off\r\necho %* > \"{}\"\r\necho first line\r\necho second line\r\n",
        args_file.display()
    )
}

#[cfg(not(windows))]
fn success_script(args_file: &Path) -> String {
    format!(
        "printf '%s\\n' \"$@\" > '{}'\nprintf 'first line\\nsecond line\\n'\n",
        args_file.display()
    )
}

#[cfg(windows)]
fn nonzero_script() -> String {
    let long = "x".repeat(400);
    format!(
        "@echo off\r\necho C:\\secret\\customer\\scan.png >&2\r\necho {long} >&2\r\nexit /b 7\r\n"
    )
}

#[cfg(not(windows))]
fn nonzero_script() -> String {
    let long = "x".repeat(400);
    format!(
        "printf 'C:\\\\secret\\\\customer\\\\scan.png\\n' >&2\nprintf '{long}\\n' >&2\nexit 7\n"
    )
}

#[cfg(windows)]
fn empty_script() -> String {
    "@echo off\r\nexit /b 0\r\n".to_owned()
}

#[cfg(not(windows))]
fn empty_script() -> String {
    "exit 0\n".to_owned()
}

#[cfg(windows)]
fn timeout_script() -> String {
    "@echo off\r\n:loop\r\ngoto loop\r\n".to_owned()
}

#[cfg(not(windows))]
fn timeout_script() -> String {
    "while :; do :; done\n".to_owned()
}

#[cfg(windows)]
fn script_name(base: &str) -> String {
    format!("{base}.cmd")
}

#[cfg(not(windows))]
fn script_name(base: &str) -> String {
    format!("{base}.sh")
}

fn write_script(directory: &Path, name: &str, script: &str) -> PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, script).expect("write fake OCR script");
    path
}

fn workspace() -> (tempfile::TempDir, PathBuf, PathBuf) {
    // The repository ``target`` directory is writable in this environment; a
    // ``tempfile`` directory created directly in the system temp folder is
    // rejected here. This is still a disposable temporary directory.
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
    let root = tempfile::tempdir_in(&target).expect("temporary workspace");
    let scripts = root.path().join("scripts");
    let ocr = root.path().join("ocr");
    std::fs::create_dir_all(&scripts).expect("create script directory");
    std::fs::create_dir_all(&ocr).expect("create OCR temp directory");
    (root, scripts, ocr)
}

fn temp_dir_is_empty(directory: &Path) -> bool {
    std::fs::read_dir(directory)
        .expect("read OCR temp directory")
        .next()
        .is_none()
}

#[test]
fn tesseract_defaults_are_stable_and_environment_is_reported() {
    let engine = TesseractOcrEngine::try_new(None, "  ").expect("valid engine");
    assert_eq!(engine.languages(), DEFAULT_TESSERACT_LANGUAGES);
    assert_eq!(
        engine.timeout(),
        Duration::from_secs(DEFAULT_TESSERACT_TIMEOUT_SECONDS)
    );
    assert!(engine.command_prefix().is_none());
    assert!(engine.with_timeout(Duration::ZERO).is_err());
    assert!(
        TesseractOcrEngine::try_new(Some(vec!["  ".to_owned()]), "eng")
            .expect("blank command is ignored")
            .command_prefix()
            .is_none()
    );

    let environment = TesseractOcrEngine::from_environment().expect("valid environment");
    println!(
        "tesseract available={} languages={} timeout={:?}",
        environment.available(),
        environment.languages(),
        environment.timeout()
    );
    let expected_languages = std::env::var("INFOWORLD_OCR_LANGUAGES")
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| DEFAULT_TESSERACT_LANGUAGES.to_owned());
    assert_eq!(environment.languages(), expected_languages);
    assert_eq!(
        environment.timeout(),
        Duration::from_secs(DEFAULT_TESSERACT_TIMEOUT_SECONDS)
    );
}

#[test]
fn tesseract_fake_command_receives_the_expected_argv_and_cleans_up() {
    let (_root, scripts, ocr) = workspace();
    let args_file = scripts.join("args.txt");
    let script = write_script(
        &scripts,
        &script_name("success"),
        &success_script(&args_file),
    );
    let engine = TesseractOcrEngine::try_new(Some(shell_command(&script)), "eng")
        .expect("valid engine")
        .with_temp_dir(ocr.clone());
    assert!(engine.available());

    let text = engine
        .recognize(PNG_BYTES, "image/png")
        .expect("fake command succeeds");
    assert_eq!(text, "first line\nsecond line");

    let argv = std::fs::read_to_string(&args_file).expect("read argv capture");
    assert!(argv.contains("stdout"), "{argv:?}");
    assert!(argv.contains("-l"), "{argv:?}");
    assert!(argv.contains("eng"), "{argv:?}");
    assert!(argv.contains("--psm"), "{argv:?}");
    assert!(argv.contains('6'), "{argv:?}");
    assert!(argv.contains(".png"), "{argv:?}");
    assert!(temp_dir_is_empty(&ocr));
}

#[test]
fn tesseract_nonzero_exit_is_failed_with_bounded_redacted_stderr() {
    let (_root, scripts, ocr) = workspace();
    let script = write_script(&scripts, &script_name("nonzero"), &nonzero_script());
    let engine = TesseractOcrEngine::try_new(Some(shell_command(&script)), "eng")
        .expect("valid engine")
        .with_temp_dir(ocr.clone());

    let error = engine
        .recognize(PNG_BYTES, "image/png")
        .expect_err("non-zero exit must fail");
    assert_eq!(error.code(), ErrorCode::OcrFailed);
    assert_eq!(error.details()["returncode"], 7);
    let stderr = error.details()["stderr"].as_str().expect("stderr text");
    assert!(stderr.chars().count() <= 300, "{stderr:?}");
    assert!(!stderr.contains("secret"), "{stderr:?}");
    assert!(!stderr.contains("customer"), "{stderr:?}");
    assert!(!stderr.contains("scan.png"), "{stderr:?}");
    assert!(stderr.contains("<path>"), "{stderr:?}");
    assert!(temp_dir_is_empty(&ocr));
}

#[test]
fn tesseract_empty_output_is_no_text_and_cleans_up() {
    let (_root, scripts, ocr) = workspace();
    let script = write_script(&scripts, &script_name("empty"), &empty_script());
    let engine = TesseractOcrEngine::try_new(Some(shell_command(&script)), "eng")
        .expect("valid engine")
        .with_temp_dir(ocr.clone());

    let error = engine
        .recognize(PNG_BYTES, "image/png")
        .expect_err("empty output must fail");
    assert_eq!(error.code(), ErrorCode::OcrNoText);
    assert!(temp_dir_is_empty(&ocr));
}

#[test]
fn tesseract_timeout_kills_the_process_and_cleans_up() {
    let (_root, scripts, ocr) = workspace();
    let script = write_script(&scripts, &script_name("timeout"), &timeout_script());
    let engine = TesseractOcrEngine::try_new(Some(shell_command(&script)), "eng")
        .expect("valid engine")
        .with_timeout(Duration::from_millis(200))
        .expect("positive timeout")
        .with_temp_dir(ocr.clone());

    let started = Instant::now();
    let error = engine
        .recognize(PNG_BYTES, "image/png")
        .expect_err("timeout must fail");
    assert_eq!(error.code(), ErrorCode::OcrFailed);
    assert_eq!(error.details()["reason"], "timeout");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(temp_dir_is_empty(&ocr));
}

#[test]
fn tesseract_missing_command_is_unavailable() {
    let engine = TesseractOcrEngine::try_new(
        Some(vec!["definitely-not-a-real-tesseract-command".to_owned()]),
        "eng",
    )
    .expect("valid engine");
    assert!(!engine.available());
    let error = engine
        .recognize(PNG_BYTES, "image/png")
        .expect_err("missing command must fail");
    assert_eq!(error.code(), ErrorCode::OcrUnavailable);
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
}

#[test]
fn null_engine_maps_to_image_ocr_unavailable_through_the_registry() {
    let registry = registry_with(Arc::new(inflow_parsing::NullOcrEngine));
    let error = parse_error(&registry, ZH_TEXT, "image/png", "zh_text.png");
    assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
    assert_eq!(error.details()["engine"], "null");
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
}

// ---------------------------------------------------------------------------
// Real Windows OCR
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn select_windows_ocr_language() -> (String, bool) {
    let tags = available_language_tags().expect("AvailableRecognizerLanguages");
    assert!(
        !tags.is_empty(),
        "no Windows OCR recognizer language is installed"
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
    (lang, has_zh)
}

#[cfg(windows)]
fn assert_windows_english_text(text: &str) {
    assert!(
        text.to_ascii_lowercase().contains("infowor") && text.contains("2026"),
        "expected English OCR fixture content, got: {text:?}"
    );
}

#[cfg(windows)]
#[test]
fn windows_ocr_language_and_invalid_tag_fallback_are_real() {
    let tags = available_language_tags().expect("AvailableRecognizerLanguages");
    println!("Windows OCR recognizer languages: {tags:?}");
    let (lang, has_zh) = select_windows_ocr_language();

    let profile = WindowsOcrEngine::new(None);
    assert!(
        profile.available(),
        "user-profile Windows OCR engine unavailable; tags = {tags:?}"
    );
    println!(
        "profile Windows OCR language: {:?} ({:?})",
        profile.resolved_language_tag(),
        profile.resolved_language_name()
    );

    let explicit = WindowsOcrEngine::new(Some(&lang));
    assert!(
        explicit.available(),
        "explicit {lang} engine unavailable; tags = {tags:?}"
    );
    if has_zh {
        assert!(explicit
            .resolved_language_tag()
            .is_some_and(|tag| tag.to_ascii_lowercase().starts_with("zh")));
    } else {
        assert!(explicit.resolved_language_tag().is_some());
    }

    let invalid = WindowsOcrEngine::new(Some("definitely-not-a-bcp47-language-tag"));
    assert!(
        invalid.available(),
        "an invalid explicit tag must fall back to the user profile"
    );
    assert!(invalid.resolved_language_tag().is_some());
}

#[cfg(windows)]
#[test]
fn windows_ocr_creation_and_recognition_accept_an_existing_sta_apartment() {
    let (lang, has_zh) = select_windows_ocr_language();
    let worker_lang = lang.clone();
    // A fresh thread avoids inheriting the MTA from another test. RoInitialize
    // puts it in STA; WinRT work runs on the adapter's own process-wide MTA
    // thread, so creation *and* recognition must both work from this STA call
    // site even though `IAsyncOperation::join()` never pumps this thread.
    std::thread::spawn(move || {
        use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_SINGLETHREADED};

        let initialized = unsafe { RoInitialize(RO_INIT_SINGLETHREADED) };
        assert!(
            initialized.is_ok(),
            "RoInitialize(RO_INIT_SINGLETHREADED) failed: {initialized:?}"
        );
        let tags = available_language_tags().expect("language enumeration from an STA thread");
        println!("Windows OCR recognizer languages seen from STA: {tags:?}");

        let engine = WindowsOcrEngine::new(Some(&worker_lang));
        assert!(
            engine.available(),
            "Windows OCR engine creation must accept an existing STA apartment"
        );
        let bytes = if has_zh { ZH_TEXT } else { EN_TEXT };
        let text = engine
            .recognize(bytes, "image/png")
            .expect("real Windows OCR must read from an STA thread");
        if has_zh {
            assert!(
                text.contains("信息管家"),
                "STA OCR text lost Chinese content: {text:?}"
            );
            assert!(
                text.contains("本地优先"),
                "STA OCR text lost Chinese content: {text:?}"
            );
        } else {
            assert_windows_english_text(&text);
        }
    })
    .join()
    .expect("STA worker thread");

    // Regression for the native crash: the STA apartment is now gone. The
    // language enumeration/engine creation that follows used to abort the test
    // process with `0xc0000005 STATUS_ACCESS_VIOLATION`.
    let tags = available_language_tags().expect("language enumeration after the STA thread exited");
    assert!(
        !tags.is_empty(),
        "no Windows OCR recognizer pack after STA thread exit"
    );
    let engine = WindowsOcrEngine::new(Some(&lang));
    assert!(
        engine.available(),
        "engine creation after the STA thread exited"
    );
    let bytes = if has_zh { ZH_TEXT } else { EN_TEXT };
    let text = engine
        .recognize(bytes, "image/png")
        .expect("real Windows OCR must read after the STA thread exited");
    if has_zh {
        assert!(
            text.contains("信息管家"),
            "post-STA OCR text lost Chinese content: {text:?}"
        );
    } else {
        assert_windows_english_text(&text);
    }
}

#[cfg(windows)]
#[test]
fn windows_ocr_repeated_creation_recognition_and_cross_thread_use_are_stable() {
    let (lang, has_zh) = select_windows_ocr_language();
    // The adapter is `Send + Sync`; share one engine between two worker threads
    // and let a third thread own (and drop) a separate engine.
    let shared: Arc<dyn OcrEngine> = Arc::new(WindowsOcrEngine::new(Some(&lang)));
    assert!(
        shared.available(),
        "Windows OCR with {lang} is unavailable on this machine"
    );
    let mut workers = Vec::new();
    for worker in 0..2 {
        let engine = Arc::clone(&shared);
        workers.push(std::thread::spawn(move || {
            let bytes = if has_zh { ZH_TEXT } else { EN_TEXT };
            let text = engine
                .recognize(bytes, "image/png")
                .expect("cross-thread real Windows OCR");
            if has_zh {
                assert!(
                    text.contains("信息管家"),
                    "worker {worker} OCR text lost Chinese content: {text:?}"
                );
            } else {
                assert_windows_english_text(&text);
            }
        }));
    }
    let moved = WindowsOcrEngine::new(Some(&lang));
    workers.push(std::thread::spawn(move || {
        assert!(moved.available(), "engine created on the test thread");
        drop(moved);
    }));
    for worker in workers {
        worker.join().expect("OCR worker thread");
    }

    // Repeated create -> recognise -> drop cycles: the handle is released on
    // the runtime thread, so the drop happens after the caller's stack is gone.
    for round in 0..3 {
        let engine = WindowsOcrEngine::new(Some(&lang));
        assert!(engine.available(), "round {round}: engine unavailable");
        let bytes = if has_zh { ZH_TEXT } else { EN_TEXT };
        let text = engine
            .recognize(bytes, "image/png")
            .expect("repeated real Windows OCR");
        if has_zh {
            assert!(
                text.contains("本地优先"),
                "round {round} OCR text lost Chinese content: {text:?}"
            );
        } else {
            assert_windows_english_text(&text);
        }
        println!(
            "round {round} OCR lines: {:?}",
            text.lines().collect::<Vec<_>>()
        );
    }
    drop(shared);

    // Enumeration and user-profile creation still work after all the churn.
    let tags = available_language_tags().expect("language enumeration after repeated OCR");
    assert!(
        !tags.is_empty(),
        "no Windows OCR recognizer language is installed"
    );
    let profile = WindowsOcrEngine::new(None);
    assert!(
        profile.available(),
        "user-profile engine after repeated OCR; tags = {tags:?}"
    );
    assert!(profile.resolved_language_tag().is_some());
}

#[cfg(windows)]
#[test]
fn windows_ocr_reads_chinese_multiline_and_rejects_blank_or_corrupt_images() {
    let (lang, has_zh) = select_windows_ocr_language();
    let engine: Arc<dyn OcrEngine> = Arc::new(WindowsOcrEngine::new(Some(&lang)));
    assert!(
        engine.available(),
        "Windows OCR with {lang} is unavailable on this machine"
    );
    let registry = registry_with(engine);

    if has_zh {
        let chinese = parse_image(&registry, ZH_TEXT, "image/png", "zh_text.png")
            .expect("real Windows OCR must read zh_text.png");
        println!("zh_text OCR:\n{}", chinese.text());
        assert!(
            chinese.text().lines().count() >= 2,
            "expected at least two OCR lines, got {:?}",
            chinese.text()
        );
        for key in ["信息管家", "本地优先", "知识库", "2026"] {
            assert!(
                chinese.text().contains(key),
                "expected {key:?} in {:?}",
                chinese.text()
            );
        }
        assert!(
            !chinese.text().contains("信 息"),
            "inter-CJK spaces were not cleaned: {:?}",
            chinese.text()
        );

        let multiline = parse_image(&registry, ZH_MULTILINE, "image/png", "zh_multiline.png")
            .expect("real Windows OCR must read zh_multiline.png");
        println!("zh_multiline OCR:\n{}", multiline.text());
        assert!(
            multiline.text().lines().count() >= 3,
            "expected three OCR lines, got {:?}",
            multiline.text()
        );
        for key in ["本地知识库", "第二行中文内容", "2026"] {
            assert!(
                multiline.text().contains(key),
                "expected {key:?} in {:?}",
                multiline.text()
            );
        }
    }

    let english = parse_image(&registry, EN_TEXT, "image/png", "en_text.png")
        .expect("real Windows OCR must read en_text.png");
    assert_windows_english_text(english.text());
    assert!(english.text().lines().count() >= 2);

    let blank = parse_error(&registry, BLANK, "image/png", "blank.png");
    assert_eq!(blank.code(), ErrorCode::OcrNoText);
    let corrupt = parse_error(&registry, CORRUPT, "image/png", "corrupt.png");
    assert_eq!(corrupt.code(), ErrorCode::OcrFailed);
}

#[cfg(not(windows))]
#[test]
fn windows_ocr_is_unavailable_off_windows() {
    let engine = WindowsOcrEngine::new(Some("zh-Hans-CN"));
    assert!(!engine.available());
    let error = engine
        .recognize(b"image", "image/png")
        .expect_err("Windows OCR must be unavailable");
    assert_eq!(error.code(), ErrorCode::OcrUnavailable);
    let error = available_language_tags().expect_err("Windows OCR must be unavailable");
    assert_eq!(error.code(), ErrorCode::OcrUnavailable);
}

#[cfg(target_os = "macos")]
#[test]
fn apple_vision_ocr_reads_chinese_english_and_rejects_blank_or_corrupt_images() {
    let engine: Arc<dyn OcrEngine> = Arc::new(AppleVisionOcrEngine::new(None));
    assert!(
        engine.available(),
        "Apple Vision OCR must be available on macOS"
    );
    let registry = registry_with(engine);

    let chinese = parse_image(&registry, ZH_TEXT, "image/png", "zh_text.png")
        .expect("Apple Vision OCR must read zh_text.png");
    for key in ["信息管家", "本地优先", "知识库", "2026"] {
        assert!(
            chinese.text().contains(key),
            "expected {key:?} in {:?}",
            chinese.text()
        );
    }
    assert!(
        !chinese.text().contains("信 息"),
        "inter-CJK spaces were not cleaned: {:?}",
        chinese.text()
    );

    let multiline = parse_image(&registry, ZH_MULTILINE, "image/png", "zh_multiline.png")
        .expect("Apple Vision OCR must read zh_multiline.png");
    for key in ["本地知识库", "第二行中文内容", "2026"] {
        assert!(
            multiline.text().contains(key),
            "expected {key:?} in {:?}",
            multiline.text()
        );
    }

    let english = parse_image(&registry, EN_TEXT, "image/png", "en_text.png")
        .expect("Apple Vision OCR must read en_text.png");
    assert!(
        english.text().to_ascii_lowercase().contains("infowor"),
        "{:?}",
        english.text()
    );
    assert!(english.text().contains("2026"), "{:?}", english.text());

    let blank = parse_error(&registry, BLANK, "image/png", "blank.png");
    assert_eq!(blank.code(), ErrorCode::OcrNoText);
    let corrupt = parse_error(&registry, CORRUPT, "image/png", "corrupt.png");
    assert_eq!(corrupt.code(), ErrorCode::OcrFailed);
}

#[cfg(not(target_os = "macos"))]
#[test]
fn apple_vision_ocr_is_unavailable_off_macos() {
    let engine = AppleVisionOcrEngine::new(None);
    assert!(!engine.available());
    let error = engine
        .recognize(b"image", "image/png")
        .expect_err("Apple Vision OCR must be unavailable off macOS");
    assert_eq!(error.code(), ErrorCode::OcrUnavailable);
    assert_eq!(error.details()["engine"], "apple-vision");
}

// ---------------------------------------------------------------------------
// Windows OCR runtime lifecycle regression
//
// This used to reproduce a native teardown crash: after pdfium had been
// initialized on a worker thread that exited, a real WinRT OCR engine was used
// and dropped, and the test process intermittently terminated with 0xc0000005
// after every assertion passed. The cause was `Command::Release` being
// fire-and-forget: `Drop` returned while the runtime thread was still destroying
// the WinRT recognizer, so process teardown raced the native object release.
// `Drop` now waits for the acknowledgement, and this test still binds pdfium on
// a short-lived thread first so the historical ordering is exercised.
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn windows_ocr_release_completes_before_process_exit() {
    std::thread::spawn(|| {
        inflow_parsing::PdfiumLibrary::discover()
            .ensure_ready()
            .expect("real pdfium");
    })
    .join()
    .expect("pdfium binder thread");

    let (lang, has_zh) = select_windows_ocr_language();
    let engine = WindowsOcrEngine::new(Some(&lang));
    assert!(engine.available(), "Windows OCR with {lang} is unavailable");
    let bytes = if has_zh { ZH_TEXT } else { EN_TEXT };
    let text = engine
        .recognize(bytes, "image/png")
        .expect("real Windows OCR");
    if has_zh {
        assert!(text.contains("信息管家"), "unexpected OCR text: {text:?}");
    } else {
        assert_windows_english_text(&text);
    }
    drop(engine);
    // The process exits immediately after this test; a missing release
    // acknowledgement crashes that exit instead of failing an assertion.
}
