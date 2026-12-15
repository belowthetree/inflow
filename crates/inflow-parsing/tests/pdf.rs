//! PDF text-layer extraction, page caps, scanned-page OCR fallback and the real
//! pdfium rendering regressions.
//!
//! Every disk fixture under `tests/fixtures/pdf/` is embedded with
//! `include_bytes!` and parsed here. The `pdfium_*` tests use the real dynamic
//! library discovered by `inflow-parsing` (environment, packaged location, or the
//! development spike/virtualenv fallback); they fail with the actual reason when
//! no real `pdfium.dll` is available instead of silently passing on a mock.
//! `windows_ocr_*` additionally uses the real WinRT OCR stack (preferring
//! `zh-Hans-CN` when installed and adapting to the host's installed recognizer
//! such as `en-US` on CI).

use std::sync::{Arc, Mutex};

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_parsing::{
    OcrEngine, ParseInput, ParsedDocument, Parser, ParserRegistry, PdfParser, PdfRenderer,
    PdfiumLibrary, PdfiumLibrarySource, PdfiumRenderer, RenderedPage, PDFIUM_RENDERER_NAME,
    PDF_PARSER_ID, PDF_PARSER_VERSION,
};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000004";

const ZH_TEXT: &[u8] = include_bytes!("fixtures/pdf/zh-text-25p.pdf");
const EN_MULTI: &[u8] = include_bytes!("fixtures/pdf/en-hermes-kanban-spec.pdf");
const ZH_SCANNED: &[u8] = include_bytes!("fixtures/pdf/zh-scanned-1p.pdf");
const SCANNED_21P: &[u8] = include_bytes!("fixtures/pdf/scanned-21p.pdf");
const TEXT_500: &[u8] = include_bytes!("fixtures/pdf/text-500p.pdf");
const TEXT_501: &[u8] = include_bytes!("fixtures/pdf/text-501p.pdf");
const MIXED_EMPTY: &[u8] = include_bytes!("fixtures/pdf/mixed-empty-pages.pdf");
const ENCRYPTED: &[u8] = include_bytes!("fixtures/pdf/encrypted.pdf");
const OWNER_ONLY: &[u8] = include_bytes!("fixtures/pdf/encrypted-owner-only.pdf");
const TITLE_LONG: &[u8] = include_bytes!("fixtures/pdf/title-long.pdf");
const MALFORMED: &[u8] = include_bytes!("fixtures/pdf/malformed.pdf");

// ---------------------------------------------------------------------------
// Fakes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct OcrCall {
    image_len: usize,
    mime_type: String,
}

struct FakeOcrEngine {
    name: &'static str,
    available: bool,
    replies: Mutex<Vec<Result<String>>>,
    fallback: Result<String>,
    calls: Mutex<Vec<OcrCall>>,
}

impl FakeOcrEngine {
    fn constant(name: &'static str, available: bool, reply: Result<String>) -> Self {
        Self {
            name,
            available,
            replies: Mutex::new(Vec::new()),
            fallback: reply,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn scripted(name: &'static str, replies: Vec<Result<String>>) -> Self {
        Self {
            name,
            available: true,
            replies: Mutex::new(replies),
            fallback: Err(IwError::new(ErrorCode::OcrNoText, "script exhausted")),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<OcrCall> {
        self.calls.lock().expect("OCR call log").clone()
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
        self.calls.lock().expect("OCR call log").push(OcrCall {
            image_len: image_bytes.len(),
            mime_type: mime_type.to_owned(),
        });
        let mut replies = self.replies.lock().expect("OCR replies");
        if replies.is_empty() {
            self.fallback.clone()
        } else {
            replies.remove(0)
        }
    }
}

enum RenderMode {
    Echo,
    Reversed,
    Empty,
    Failing(IwError),
}

struct FakeRenderer {
    name: &'static str,
    available: bool,
    mode: RenderMode,
    requests: Mutex<Vec<Vec<u32>>>,
}

impl FakeRenderer {
    fn new(available: bool, mode: RenderMode) -> Self {
        Self {
            name: "fake-pdfium",
            available,
            mode,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<Vec<u32>> {
        self.requests.lock().expect("renderer requests").clone()
    }

    fn fake_page(page_number: u32) -> Result<RenderedPage> {
        RenderedPage::new(
            page_number,
            format!("fake-image-for-page-{page_number}").into_bytes(),
            "image/png",
        )
    }
}

impl PdfRenderer for FakeRenderer {
    fn name(&self) -> &str {
        self.name
    }

    fn available(&self) -> bool {
        self.available
    }

    fn render(&self, _pdf_bytes: &[u8], pages: &[u32]) -> Result<Vec<RenderedPage>> {
        self.requests
            .lock()
            .expect("renderer requests")
            .push(pages.to_vec());
        match &self.mode {
            RenderMode::Echo => pages.iter().copied().map(Self::fake_page).collect(),
            RenderMode::Reversed => pages.iter().rev().copied().map(Self::fake_page).collect(),
            RenderMode::Empty => Ok(Vec::new()),
            RenderMode::Failing(error) => Err(error.clone()),
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn input(data: &[u8], mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data.to_vec(), mime_type, name).expect("valid parse input")
}

fn pdf_input(data: &[u8]) -> ParseInput {
    input(data, "application/pdf", "sample.pdf")
}

fn parse(parser: &PdfParser, data: &[u8]) -> Result<ParsedDocument> {
    parser.parse(&pdf_input(data))
}

fn build(ocr: Arc<dyn OcrEngine>, renderer: Arc<dyn PdfRenderer>) -> PdfParser {
    PdfParser::try_new(ocr, renderer).expect("valid PDF parser")
}

fn fake_ocr(available: bool, reply: Result<String>) -> Arc<FakeOcrEngine> {
    Arc::new(FakeOcrEngine::constant("fake-ocr", available, reply))
}

fn scripted_ocr(replies: Vec<Result<String>>) -> Arc<FakeOcrEngine> {
    Arc::new(FakeOcrEngine::scripted("fake-ocr", replies))
}

fn fake_renderer(mode: RenderMode) -> Arc<FakeRenderer> {
    Arc::new(FakeRenderer::new(true, mode))
}

fn unavailable_renderer() -> Arc<FakeRenderer> {
    Arc::new(FakeRenderer::new(false, RenderMode::Empty))
}

fn warning_contains(document: &ParsedDocument, needle: &str) -> bool {
    document
        .warnings()
        .iter()
        .any(|warning| warning.contains(needle))
}

fn metadata_u64(document: &ParsedDocument, key: &str) -> Option<u64> {
    document
        .metadata()
        .get(key)
        .and_then(|value| value.as_u64())
}

fn expect_error(parser: &PdfParser, data: &[u8]) -> IwError {
    parse(parser, data).expect_err("parse must fail")
}

// ---------------------------------------------------------------------------
// Identity, capabilities and dependency handling
// ---------------------------------------------------------------------------

#[test]
fn pdf_parser_has_the_frozen_identity_and_capabilities() {
    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    assert_eq!(parser.id(), PDF_PARSER_ID);
    assert_eq!(parser.version(), PDF_PARSER_VERSION);
    assert_eq!(parser.capabilities().priority(), 30);
    assert!(parser
        .capabilities()
        .matches(&input(b"", "application/pdf", "blob.bin")));
    assert!(parser
        .capabilities()
        .matches(&input(b"", "application/octet-stream", "REPORT.PDF")));
    assert!(!parser
        .capabilities()
        .matches(&input(b"", "text/plain", "notes.txt")));

    let blank_engine: Arc<dyn OcrEngine> =
        Arc::new(FakeOcrEngine::constant("   ", true, Ok(String::new())));
    let error = PdfParser::try_new(blank_engine, fake_renderer(RenderMode::Echo))
        .expect_err("blank OCR engine name");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "ocr_engine");

    let blank_renderer = Arc::new(FakeRenderer {
        name: " ",
        available: true,
        mode: RenderMode::Echo,
        requests: Mutex::new(Vec::new()),
    });
    let error = PdfParser::try_new(fake_ocr(true, Ok(String::new())), blank_renderer)
        .expect_err("blank renderer name");
    assert_eq!(error.code(), ErrorCode::ValidationError);
    assert_eq!(error.details()["field"], "pdf_renderer");
}

#[test]
fn real_pdfium_library_is_discovered_and_shared() {
    let library = PdfiumLibrary::discover();
    let source = library
        .source()
        .expect("a real pdfium.dll must be discoverable for the PDF tests");
    println!("real pdfium library source category: {source}");
    assert!(matches!(
        source,
        PdfiumLibrarySource::Environment
            | PdfiumLibrarySource::ApplicationDirectory
            | PdfiumLibrarySource::Spike
            | PdfiumLibrarySource::PythonVenv
    ));
    library
        .ensure_ready()
        .expect("the real pdfium library must load");

    // A second handle for the same process/category must reuse the one bind.
    let second = PdfiumLibrary::discover();
    assert_eq!(second.source(), Some(source));
    second
        .ensure_ready()
        .expect("repeated init must reuse the bound library");
}

#[test]
fn missing_pdfium_library_is_a_path_free_dependency_error() {
    let library = PdfiumLibrary::with_path("target/pdfium-missing-for-test.dll");
    assert!(!library.available());
    assert_eq!(library.source(), Some(PdfiumLibrarySource::Explicit));
    let parser = PdfParser::with_library(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
        library,
    )
    .expect("valid parser");
    let error = expect_error(&parser, ZH_TEXT);
    assert_eq!(error.code(), ErrorCode::ParserDependencyMissing);
    assert_eq!(error.details()["dependency"], PDFIUM_RENDERER_NAME);
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
    let rendered = format!("{error} {error:?}");
    assert!(!rendered.contains("pdfium-missing-for-test"));
    assert!(!rendered.contains("target/") && !rendered.contains("target\\"));
}

// ---------------------------------------------------------------------------
// Real text layer extraction
// ---------------------------------------------------------------------------

#[test]
fn chinese_text_layer_extracts_every_page_in_document_order() {
    let ocr = fake_ocr(true, Ok("OCR must not run for a text PDF".to_owned()));
    let renderer = fake_renderer(RenderMode::Echo);
    let parser = build(ocr.clone(), renderer.clone());

    let document = parse(&parser, ZH_TEXT).expect("Chinese text layer parse");

    assert_eq!(document.parser_id(), PDF_PARSER_ID);
    assert_eq!(document.parser_version(), PDF_PARSER_VERSION);
    assert_eq!(metadata_u64(&document, "page_count"), Some(25));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(25));
    assert_eq!(
        metadata_u64(&document, "size_bytes"),
        Some(ZH_TEXT.len() as u64)
    );
    assert!(document.metadata().get("ocr").is_none());
    // 夹具 zh-text-25p.pdf 是签入的二进制资产（无生成器），其 /Title 仍为旧名，故此处按夹具实际内容断言。
    assert_eq!(document.title(), Some("InfoWorld S1 中文 PDF 样张"));
    assert_eq!(document.source_locator(), None);
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());

    for keyword in ["信息世界", "技术验证", "本文档用于验证", "页面渲染"] {
        assert!(
            document.text().contains(keyword),
            "missing Chinese keyword {keyword:?}"
        );
    }
    let mut position = 0usize;
    for page in 1..=25 {
        let marker = format!("IW-PAGE-{page:02}");
        let found = document.text()[position..]
            .find(&marker)
            .unwrap_or_else(|| panic!("page {page} marker {marker} is missing or out of order"))
            + position;
        position = found + marker.len();
    }
    assert!(!document.text().contains('\r'), "CRLF must be normalised");
    assert!(
        !document.text().contains('\u{FFFD}'),
        "no replacement chars"
    );
    assert_eq!(ocr.calls().len(), 0, "pointer text must not run OCR");
    assert!(
        renderer.requests().is_empty(),
        "text PDFs are never rendered"
    );
}

#[test]
fn english_multi_page_pdf_reads_all_pages() {
    let ocr = fake_ocr(true, Ok("unused".to_owned()));
    let renderer = fake_renderer(RenderMode::Echo);
    let parser = build(ocr.clone(), renderer.clone());

    let document = parse(&parser, EN_MULTI).expect("English PDF parse");

    assert_eq!(metadata_u64(&document, "page_count"), Some(33));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(33));
    assert!(document.text().contains("Hermes Kanban"));
    assert!(document.text().contains("Abstract"));
    assert!(document.title().is_none(), "{:?}", document.title());
    assert!(document.warnings().is_empty(), "{:?}", document.warnings());
    assert_eq!(ocr.calls().len(), 0);
    assert!(renderer.requests().is_empty());
}

#[test]
fn text_layer_takes_priority_over_ocr_and_renderer() {
    // Both fallbacks are available, but a text layer must mean neither runs.
    let ocr = fake_ocr(
        true,
        Err(IwError::new(ErrorCode::OcrFailed, "must not run")),
    );
    let renderer = fake_renderer(RenderMode::Failing(IwError::new(
        ErrorCode::PdfRenderFailed,
        "must not run",
    )));
    let parser = build(ocr.clone(), renderer.clone());

    let document = parse(&parser, ZH_TEXT).expect("text layer must win");
    assert!(document.text().contains("信息世界"));
    assert!(ocr.calls().is_empty());
    assert!(renderer.requests().is_empty());
}

#[test]
fn five_hundred_page_pdf_is_not_truncated() {
    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    let document = parse(&parser, TEXT_500).expect("500-page parse");

    assert_eq!(metadata_u64(&document, "page_count"), Some(500));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(500));
    assert!(document.text().contains("Page 500"));
    assert!(!warning_contains(&document, "only the first"));
    assert!(!warning_contains(&document, "no extractable text"));
}

#[test]
fn five_hundred_and_one_page_pdf_is_truncated_to_the_page_cap() {
    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    let document = parse(&parser, TEXT_501).expect("501-page parse");

    assert_eq!(metadata_u64(&document, "page_count"), Some(501));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(500));
    assert!(document.text().contains("Page 500"));
    assert!(!document.text().contains("Page 501"));
    assert!(document.warnings().iter().any(|warning| warning
        == &format!(
            "only the first {} of 501 pages were extracted",
            limits::MAX_PDF_PAGES
        )));
}

#[test]
fn mixed_empty_pages_warn_and_keep_the_other_pages() {
    let ocr = fake_ocr(true, Ok("OCR must not run".to_owned()));
    let parser = build(ocr.clone(), fake_renderer(RenderMode::Echo));
    let document = parse(&parser, MIXED_EMPTY).expect("mixed page parse");

    assert_eq!(metadata_u64(&document, "page_count"), Some(3));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(2));
    let first = document.text().find("First page text").expect("first page");
    let third = document.text().find("Third page text").expect("third page");
    assert!(first < third, "document order must be preserved");
    assert!(document
        .warnings()
        .iter()
        .any(|warning| warning == "1 page(s) contained no extractable text"));
    assert_eq!(ocr.calls().len(), 0);
}

#[test]
fn metadata_title_is_collapsed_and_truncated() {
    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    let document = parse(&parser, TITLE_LONG).expect("title fixture parse");

    let title = document.title().expect("metadata title");
    assert_eq!(title.chars().count(), limits::MAX_TITLE_LENGTH);
    assert!(title.starts_with("信息世界 PDF 标题 "));
    assert!(title.ends_with('x'));
    assert!(!title.contains('\n'));
    assert!(!title.contains("  "), "whitespace must be collapsed");
    assert!(document.text().contains("Titled page"));
    assert_eq!(metadata_u64(&document, "page_count"), Some(1));
}

#[test]
fn encrypted_pdf_reports_pdf_encrypted_and_never_runs_ocr() {
    let ocr = fake_ocr(true, Ok("must not run".to_owned()));
    let parser = build(ocr.clone(), fake_renderer(RenderMode::Echo));

    let error = expect_error(&parser, ENCRYPTED);
    assert_eq!(error.code(), ErrorCode::PdfEncrypted);
    assert_eq!(ocr.calls().len(), 0);
}

#[test]
fn owner_only_encrypted_pdf_remains_readable() {
    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    let document = parse(&parser, OWNER_ONLY).expect("owner-only encryption parses");
    assert!(document.text().contains("Hello PDF extraction"));
    assert_eq!(metadata_u64(&document, "page_count"), Some(1));
}

#[test]
fn malformed_pdf_reports_invalid_pdf() {
    let ocr = fake_ocr(true, Ok("must not run".to_owned()));
    let parser = build(ocr.clone(), fake_renderer(RenderMode::Echo));

    let error = expect_error(&parser, MALFORMED);
    assert_eq!(error.code(), ErrorCode::InvalidPdf);
    assert!(error.details()["reason"].is_string());
    assert_eq!(ocr.calls().len(), 0);
    assert!(!format!("{error} {error:?}").contains("malformed"));
}

#[test]
fn concurrent_encrypted_and_malformed_pdfs_preserve_distinct_errors() {
    use std::sync::Barrier;

    const THREADS: usize = 8;
    const ITERS: usize = 10;

    let parser = Arc::new(build(
        fake_ocr(true, Ok("must not run".to_owned())),
        fake_renderer(RenderMode::Echo),
    ));
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::with_capacity(THREADS);

    for idx in 0..THREADS {
        let parser = Arc::clone(&parser);
        let barrier = Arc::clone(&barrier);
        let expect_encrypted = idx % 2 == 0;
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for _ in 0..ITERS {
                let fixture = if expect_encrypted {
                    ENCRYPTED
                } else {
                    MALFORMED
                };
                let expected = if expect_encrypted {
                    ErrorCode::PdfEncrypted
                } else {
                    ErrorCode::InvalidPdf
                };
                let error = expect_error(&parser, fixture);
                assert_eq!(error.code(), expected);
            }
        }));
    }

    for handle in handles {
        handle.join().expect("concurrent PDF worker thread");
    }
}

// ---------------------------------------------------------------------------
// Scanned PDF OCR fallback
// ---------------------------------------------------------------------------

#[test]
fn scanned_pdf_falls_back_to_real_rendering_and_ocr() {
    let ocr = fake_ocr(true, Ok("扫描版 PDF 的正文".to_owned()));
    let renderer = Arc::new(PdfiumRenderer::new());
    assert!(
        renderer.available(),
        "the real pdfium renderer must be available"
    );
    let parser = build(ocr.clone(), renderer.clone());

    let document = parse(&parser, ZH_SCANNED).expect("scanned PDF OCR fallback");

    assert_eq!(document.text(), "扫描版 PDF 的正文");
    assert_eq!(document.title(), Some("zh-scanned-1p"));
    assert_eq!(metadata_u64(&document, "page_count"), Some(1));
    assert_eq!(metadata_u64(&document, "pages_extracted"), Some(1));
    assert_eq!(metadata_u64(&document, "pages_ocr"), Some(1));
    assert_eq!(document.metadata()["ocr"], serde_json::json!(true));
    assert_eq!(document.metadata()["ocr_engine"], "fake-ocr");
    assert!(warning_contains(&document, "1 scanned page(s)"));
    assert!(warning_contains(&document, "verify important details"));

    let calls = ocr.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].mime_type, "image/png");
    assert!(
        calls[0].image_len > 20_000,
        "the real renderer must hand a full A4 PNG to OCR, got {} bytes",
        calls[0].image_len
    );
}

#[test]
fn scanned_pdf_without_ocr_engine_is_pdf_no_text() {
    let renderer = fake_renderer(RenderMode::Echo);
    let parser = build(Arc::new(inflow_parsing::NullOcrEngine), renderer.clone());
    let error = expect_error(&parser, ZH_SCANNED);

    assert_eq!(error.code(), ErrorCode::PdfNoText);
    assert_eq!(error.details()["reason"], "no_ocr_engine");
    assert_eq!(error.details()["ocr_available"], serde_json::json!(false));
    assert!(error.details()["hint"]
        .as_str()
        .is_some_and(|hint| !hint.is_empty()));
    assert!(renderer.requests().is_empty());
}

#[test]
fn scanned_pdf_without_renderer_is_pdf_no_text() {
    let ocr = fake_ocr(true, Ok("must not run".to_owned()));
    let parser = build(ocr.clone(), unavailable_renderer());
    let error = expect_error(&parser, ZH_SCANNED);

    assert_eq!(error.code(), ErrorCode::PdfNoText);
    assert_eq!(error.details()["reason"], "no_pdf_renderer");
    assert_eq!(error.details()["ocr_available"], serde_json::json!(true));
    assert_eq!(ocr.calls().len(), 0);
}

#[test]
fn scanned_pdf_without_rendered_pages_is_pdf_no_text() {
    let ocr = fake_ocr(true, Ok("must not run".to_owned()));
    let parser = build(ocr.clone(), fake_renderer(RenderMode::Empty));
    let error = expect_error(&parser, ZH_SCANNED);

    assert_eq!(error.code(), ErrorCode::PdfNoText);
    assert_eq!(error.details()["reason"], "no_rendered_pages");
    assert_eq!(error.details()["ocr_available"], serde_json::json!(true));
    assert_eq!(ocr.calls().len(), 0);
}

#[test]
fn scanned_pdf_with_only_whitespace_ocr_results_is_pdf_no_text() {
    let parser = build(
        fake_ocr(true, Ok("  \r\n\t ".to_owned())),
        fake_renderer(RenderMode::Echo),
    );
    let error = expect_error(&parser, ZH_SCANNED);

    assert_eq!(error.code(), ErrorCode::PdfNoText);
    assert_eq!(error.details()["reason"], "ocr_no_text");
    assert_eq!(error.details()["pages_ocr"], serde_json::json!(1));
}

#[test]
fn scanned_multi_page_ocr_caps_at_twenty_pages_and_keeps_order() {
    let mut replies = Vec::new();
    for page in 1..=limits::MAX_OCR_PAGES {
        if page == 2 {
            replies.push(Err(IwError::new(ErrorCode::OcrNoText, "blank page")));
        } else {
            replies.push(Ok(format!("扫描页 {page}")));
        }
    }
    let ocr = scripted_ocr(replies);
    let renderer = fake_renderer(RenderMode::Reversed);
    let parser = build(ocr.clone(), renderer.clone());

    let document = parse(&parser, SCANNED_21P).expect("21-page scan OCR");

    assert_eq!(metadata_u64(&document, "page_count"), Some(21));
    assert_eq!(
        metadata_u64(&document, "pages_ocr"),
        Some(limits::MAX_OCR_PAGES as u64)
    );
    assert_eq!(
        metadata_u64(&document, "pages_extracted"),
        Some(limits::MAX_OCR_PAGES as u64)
    );
    assert!(warning_contains(
        &document,
        &format!("{} scanned page(s)", limits::MAX_OCR_PAGES)
    ));

    assert_eq!(
        renderer.requests(),
        vec![(1..=limits::MAX_OCR_PAGES as u32).collect::<Vec<_>>()],
        "only the first 20 pages may be rendered"
    );
    assert_eq!(ocr.calls().len(), limits::MAX_OCR_PAGES);
    assert_eq!(
        document.text().matches("扫描页").count(),
        limits::MAX_OCR_PAGES - 1
    );
    assert!(!document.text().contains("扫描页 2\n"));
    assert!(!document.text().contains("扫描页 21"));
    let mut position = 0usize;
    for page in [1usize, 3, 4, 20] {
        let marker = format!("扫描页 {page}");
        let found = document.text()[position..]
            .find(&marker)
            .unwrap_or_else(|| panic!("{marker:?} missing or out of order"))
            + position;
        position = found + marker.len();
    }
}

#[test]
fn ocr_engine_failures_other_than_no_text_propagate() {
    let parser = build(
        fake_ocr(
            true,
            Err(IwError::new(ErrorCode::OcrFailed, "engine broke")),
        ),
        fake_renderer(RenderMode::Echo),
    );
    let error = expect_error(&parser, ZH_SCANNED);
    assert_eq!(error.code(), ErrorCode::OcrFailed);

    let parser = build(
        fake_ocr(true, Ok("unused".to_owned())),
        fake_renderer(RenderMode::Failing(IwError::new(
            ErrorCode::PdfRenderFailed,
            "render broke",
        ))),
    );
    let error = expect_error(&parser, ZH_SCANNED);
    assert_eq!(error.code(), ErrorCode::PdfRenderFailed);
}

#[test]
fn oversized_ocr_text_is_clamped_with_a_warning() {
    let oversized = "字".repeat(limits::MAX_TEXT_CHARS + 50);
    let parser = build(
        fake_ocr(true, Ok(oversized)),
        fake_renderer(RenderMode::Echo),
    );
    let document = parse(&parser, ZH_SCANNED).expect("oversized OCR text is clamped");

    assert_eq!(document.text_length(), limits::MAX_TEXT_CHARS);
    assert!(warning_contains(
        &document,
        &format!(
            "canonical text truncated to {} characters",
            limits::MAX_TEXT_CHARS
        )
    ));
}

// ---------------------------------------------------------------------------
// Registry integration
// ---------------------------------------------------------------------------

#[test]
fn registry_selects_the_pdf_parser_by_mime_and_extension() {
    let mut registry = ParserRegistry::new();
    registry
        .register(Arc::new(
            PdfParser::try_new(
                fake_ocr(true, Ok("unused".to_owned())),
                fake_renderer(RenderMode::Echo),
            )
            .expect("valid PDF parser"),
        ))
        .expect("register PDF parser");

    let document = registry
        .parse(&pdf_input(ZH_TEXT))
        .expect("registry PDF parse by MIME");
    assert_eq!(document.parser_id(), PDF_PARSER_ID);
    assert_eq!(document.parser_version(), PDF_PARSER_VERSION);
    assert!(document.text().contains("信息世界"));

    // An unknown MIME still selects the parser through the `.pdf` extension.
    let document = registry
        .parse(&input(EN_MULTI, "application/octet-stream", "notes.PDF"))
        .expect("registry PDF parse by extension");
    assert_eq!(document.parser_id(), PDF_PARSER_ID);
    assert!(document.text().contains("Hermes Kanban"));
}

// ---------------------------------------------------------------------------
// Real Windows OCR over the real renderer (end-to-end)
// ---------------------------------------------------------------------------

#[cfg(windows)]
#[test]
fn windows_ocr_reads_the_rendered_scanned_pdf() {
    let tags = inflow_parsing::available_language_tags().unwrap_or_default();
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
    let engine: Arc<dyn OcrEngine> = Arc::new(inflow_parsing::WindowsOcrEngine::new(Some(&lang)));
    assert!(
        engine.available(),
        "Windows OCR with {lang} is unavailable on this machine; installed tags = {tags:?}"
    );
    let renderer = Arc::new(PdfiumRenderer::new());
    assert!(renderer.available(), "real pdfium renderer unavailable");
    let parser = PdfParser::try_new(engine, renderer).expect("valid PDF parser");

    let document = parse(&parser, ZH_SCANNED).expect("real scanned PDF OCR end-to-end");
    println!("scanned PDF OCR text:\n{}", document.text());

    assert_eq!(document.metadata()["ocr"], serde_json::json!(true));
    assert_eq!(document.metadata()["ocr_engine"], "windows-ocr");
    assert!(document.text().lines().count() >= 2);
    if has_zh {
        for key in ["信息世界", "本文档用于验证", "PDF"] {
            assert!(
                document.text().contains(key),
                "expected {key:?} in real OCR text: {:?}",
                document.text()
            );
        }
    } else {
        assert!(
            document.text().contains("PDF"),
            "expected ASCII \"PDF\" in real OCR text: {:?}",
            document.text()
        );
    }
    assert!(
        !document.text().contains('\u{FFFD}'),
        "OCR produced mojibake"
    );
}
