//! Reproducible S1 verification. Run with:
//!
//! ```text
//! cargo test                 # assertions + timing/memory summaries
//! cargo test -- --nocapture # also see the per-page table and text sample
//! ```
//!
//! Fixtures are committed under `fixtures/`:
//! * `zh-text-25p.pdf`   – Chromium-printed Chinese text layer, 25 pages;
//! * `zh-scanned-1p.pdf` – image-only page, no text layer;
//! * `en-hermes-kanban-spec.pdf` – 33-page English text PDF (20-page cap check).
//!
//! The real Chinese PDFs found on this machine contain personal data, so they
//! are intentionally not copied into the repository. See README.md.

use std::path::PathBuf;
use std::time::Duration;

use s1_pdfium::{
    discover_pdfium_dll, extract_text, render_pages, spike_dir, MAX_PAGES, TARGET_DPI,
};

fn fixture(name: &str) -> PathBuf {
    spike_dir().join("fixtures").join(name)
}

fn require_fixture(name: &str) -> PathBuf {
    let path = fixture(name);

    assert!(
        path.is_file(),
        "未验证(S1): fixture `{}` is missing. Regenerate it with \
         `.venv\\Scripts\\python.exe tools\\make_fixtures.py`, or put a real PDF \
         at that path.",
        path.display()
    );

    path
}

fn replacement_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| *character == '\u{FFFD}')
        .collect()
}

/// Latin-1 letters that show up when UTF-8 Chinese bytes are decoded as Latin-1
/// (classic `Ã¥`-style mojibake). `×`, `÷`, `°` and similar legitimate symbols
/// are deliberately excluded so this stays a mojibake check, not a "no Latin-1"
/// check.
fn mojibake_latin1_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|character| {
            matches!(
                character,
                'Ã' | 'Â'
                    | 'å'
                    | 'ä'
                    | 'æ'
                    | 'ç'
                    | 'è'
                    | 'é'
                    | 'ð'
                    | 'ñ'
                    | 'ò'
                    | 'ó'
                    | 'ô'
                    | 'õ'
                    | 'ö'
                    | 'ø'
                    | 'ù'
                    | 'ú'
                    | 'û'
                    | 'ü'
                    | 'ý'
                    | 'þ'
                    | 'ÿ'
            )
        })
        .collect()
}

#[test]
fn pdfium_dll_is_discoverable() {
    let location = discover_pdfium_dll().unwrap_or_else(|reason| panic!("{reason}"));
    let size = std::fs::metadata(&location.path)
        .unwrap_or_else(|error| panic!("cannot stat `{}`: {error}", location.path.display()))
        .len();

    assert!(
        size > 1_000_000,
        "pdfium.dll at `{}` is only {size} bytes; that looks like a stub, not a real build",
        location.path.display()
    );

    println!(
        "pdfium.dll: {} ({} bytes, source: {})",
        location.path.display(),
        size,
        location.source
    );
}

#[test]
fn chinese_text_extraction_and_300dpi_render() {
    let path = require_fixture("zh-text-25p.pdf");

    let text = extract_text(&path, MAX_PAGES)
        .unwrap_or_else(|reason| panic!("text extraction failed: {reason}"));

    assert!(text.page_count > 0, "the PDF must have at least one page");
    assert_eq!(
        text.extracted_pages,
        text.page_count.min(MAX_PAGES),
        "extraction must honor the {MAX_PAGES}-page cap"
    );
    assert!(
        text.page_count >= MAX_PAGES,
        "fixture should exercise the 20-page cap, got {} pages",
        text.page_count
    );
    assert!(
        text.total_chars > 1_000,
        "Chinese text layer looks too small: {} chars",
        text.total_chars
    );

    let joined = text.all_text();

    let replacements = replacement_chars(&joined);
    assert!(
        replacements.is_empty(),
        "text contains {} U+FFFD replacement characters",
        replacements.len()
    );

    let mojibake = mojibake_latin1_chars(&joined);
    assert!(
        mojibake.is_empty(),
        "text contains {} likely mojibake characters: {:?}",
        mojibake.len(),
        mojibake.iter().take(20).collect::<Vec<_>>()
    );

    for keyword in ["信息世界", "技术验证", "中文", "页面渲染"] {
        assert!(
            joined.contains(keyword),
            "expected Chinese keyword `{keyword}` is missing from extracted text"
        );
    }

    // Text order: each page's <h1> must precede its unique marker, and the footer
    // must follow the marker. This catches reversed/garbled content streams.
    for page in &text.pages {
        let marker = format!("IW-PAGE-{:02}", page.index + 1);
        let marker_position = page.text.find(&marker);
        assert!(
            marker_position.is_some(),
            "page {} is missing its marker `{marker}`; got {:?}",
            page.index + 1,
            page.text.chars().take(80).collect::<String>()
        );

        let title_position = page.text.find("信息世界");
        assert!(
            title_position.is_some(),
            "page {} is missing the title; extraction order is broken",
            page.index + 1
        );

        let footer = format!("第 {} 页", page.index + 1);
        let footer_position = page.text.rfind(&footer);
        assert!(
            footer_position.is_some(),
            "page {} is missing footer `{footer}`",
            page.index + 1
        );

        assert!(
            title_position < marker_position && marker_position < footer_position,
            "page {} text order is wrong: title={title_position:?}, marker={marker_position:?}, footer={footer_position:?}",
            page.index + 1
        );
    }

    println!(
        "text: {} pages, {} extracted, {} chars in {:.3}s",
        text.page_count,
        text.extracted_pages,
        text.total_chars,
        text.elapsed.as_secs_f64()
    );
    println!("sample: {:?}", text.first_chars(400));

    let render = render_pages(&path, TARGET_DPI, MAX_PAGES)
        .unwrap_or_else(|reason| panic!("rendering failed: {reason}"));

    assert_eq!(render.rendered_pages, MAX_PAGES);
    assert!(
        render.total_elapsed < Duration::from_secs(60),
        "rendering 20 pages at 300 dpi took {:.1}s, over the 60s budget",
        render.total_elapsed.as_secs_f64()
    );
    assert!(
        render.process_peak_working_set.is_some(),
        "GetProcessMemoryInfo failed; memory usage cannot be reported honestly"
    );

    for page in &render.pages {
        assert!(
            page.dimensions_match(),
            "page {} rendered {}x{} but {:.0} dpi implies {}x{}",
            page.index + 1,
            page.width,
            page.height,
            page.dpi,
            page.expected_width,
            page.expected_height
        );
        assert!(
            page.expected_width >= 2_400 && page.expected_height >= 3_400,
            "page {} is not A4 at 300 dpi: {}x{}",
            page.index + 1,
            page.expected_width,
            page.expected_height
        );
        assert!(
            page.non_white_ratio() > 0.001,
            "page {} rendered an essentially blank bitmap (non-white ratio {:.5})",
            page.index + 1,
            page.non_white_ratio()
        );
        assert!(
            page.bitmap_bytes >= (page.width as usize) * (page.height as usize) * 4,
            "page {} bitmap buffer is shorter than width*height*4",
            page.index + 1
        );
    }

    println!(
        "render: {} pages at {} dpi in {:.3}s (avg {:.1} ms/page), peak bitmap {:.2} MiB",
        render.rendered_pages,
        render.dpi,
        render.total_elapsed.as_secs_f64(),
        render.average_page_elapsed().as_secs_f64() * 1000.0,
        render.peak_bitmap_bytes as f64 / (1024.0 * 1024.0)
    );
    println!(
        "memory: baseline {:.1} MiB, sampled growth {:.1} MiB, process lifetime peak {:.1} MiB",
        render.baseline_working_set.unwrap_or(0) as f64 / (1024.0 * 1024.0),
        render.sampled_working_set_growth().unwrap_or(0) as f64 / (1024.0 * 1024.0),
        render.process_peak_working_set.unwrap_or(0) as f64 / (1024.0 * 1024.0),
    );

    for page in &render.pages {
        println!(
            "  page {:>2}: {}x{} (expected {}x{}) {:>7.1} ms, non-white {:.2}%",
            page.index + 1,
            page.width,
            page.height,
            page.expected_width,
            page.expected_height,
            page.render_elapsed.as_secs_f64() * 1000.0,
            page.non_white_ratio() * 100.0
        );
    }
}

#[test]
fn scanned_pdf_has_no_text_layer_and_still_renders() {
    let path = require_fixture("zh-scanned-1p.pdf");

    let text = extract_text(&path, MAX_PAGES)
        .unwrap_or_else(|reason| panic!("scanned PDF extraction failed: {reason}"));

    assert_eq!(text.page_count, 1);
    assert_eq!(text.total_chars, 0, "image-only PDF must not yield text");
    assert!(
        text.pages.iter().all(|page| page.text.is_empty()),
        "no page of an image-only PDF may contain text"
    );

    let render = render_pages(&path, TARGET_DPI, MAX_PAGES)
        .unwrap_or_else(|reason| panic!("scanned PDF rendering failed: {reason}"));

    assert_eq!(render.rendered_pages, 1);
    let page = &render.pages[0];

    assert!(
        page.dimensions_match(),
        "scanned page rendered {}x{}, expected {}x{}",
        page.width,
        page.height,
        page.expected_width,
        page.expected_height
    );
    assert!(
        page.non_white_ratio() > 0.001,
        "scanned page rendered blank (ratio {:.5})",
        page.non_white_ratio()
    );

    println!(
        "scanned PDF: 0 chars (expected), rendered {}x{} in {:.1} ms, non-white {:.2}%",
        page.width,
        page.height,
        page.render_elapsed.as_secs_f64() * 1000.0,
        page.non_white_ratio() * 100.0
    );
}

#[test]
fn english_pdf_extraction_respects_page_cap() {
    let path = require_fixture("en-hermes-kanban-spec.pdf");

    let text = extract_text(&path, MAX_PAGES)
        .unwrap_or_else(|reason| panic!("English PDF extraction failed: {reason}"));

    assert!(text.page_count >= MAX_PAGES);
    assert_eq!(text.extracted_pages, MAX_PAGES);
    assert!(
        text.total_chars > 10_000,
        "English text layer looks too small: {} chars",
        text.total_chars
    );
    let joined = text.all_text();
    let replacements = replacement_chars(&joined);
    assert!(
        replacements.is_empty(),
        "English PDF contains {} U+FFFD replacement characters",
        replacements.len()
    );

    println!(
        "English PDF: {} pages total, {} extracted, {} chars in {:.3}s",
        text.page_count,
        text.extracted_pages,
        text.total_chars,
        text.elapsed.as_secs_f64()
    );
}
