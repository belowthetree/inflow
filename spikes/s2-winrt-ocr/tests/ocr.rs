//! S2 validation: WinRT `Windows.Media.Ocr` on a Chinese fixture, plus the
//! thread-model questions that decide whether the engine can run in a worker.
//!
//! Run with output: `cargo test -- --nocapture` (plain `cargo test` still
//! asserts everything, it just captures the diagnostics).
//!
//! Every test talks to the real WinRT stack. None of them is `#[ignore]`d and
//! none of them can pass with a stubbed engine: the substring assertions compare
//! against text that only a working OCR recognizer can produce.

use std::path::{Path, PathBuf};
use std::time::Instant;

use spike_s2_winrt_ocr::{
    available_language_tags, chinese_tag_from, language_supported, OcrEngine, WinOcr,
};

/// Line one of `fixtures/zh_text.png` (see `tools/gen_image.py`).
const LINE_ONE: &str = "信息管家：本地优先的个人知识库";
/// Line two: mixed Latin + digits, to prove the CJK cleaner does not eat them.
const LINE_TWO: &str = "OCR 验证 2026 Version 1.0";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("zh_text.png")
}

/// The Simplified-Chinese engine, or a failure that names the actual language
/// list — a missing language pack is "environment-limited", never "passed".
fn chinese_engine() -> (String, WinOcr) {
    let tags = available_language_tags().expect("AvailableRecognizerLanguages");
    let tag = chinese_tag_from(&tags).unwrap_or_else(|| {
        panic!("no Simplified-Chinese OCR pack installed; available tags = {tags:?}")
    });
    let engine = WinOcr::for_language(&tag).expect("create the Chinese OCR engine");
    (tag, engine)
}

/// The first four Han characters of [`LINE_ONE`], derived rather than retyped so
/// the assertion cannot drift from the fixture.
fn line_one_key() -> String {
    LINE_ONE.chars().take(4).collect()
}

/// The digit run of [`LINE_TWO`] (`"2026"`), same idea.
fn line_two_key() -> &'static str {
    LINE_TWO
        .split_whitespace()
        .find(|token| token.chars().all(|c| c.is_ascii_digit()))
        .expect("LINE_TWO must contain a numeric token")
}

#[test]
fn recognizer_languages_include_chinese() {
    let tags = available_language_tags().expect("AvailableRecognizerLanguages");
    println!("available OCR recognizer languages: {}", tags.len());
    for tag in &tags {
        println!("  - {tag}");
    }

    // At least one engine must be constructible, otherwise the feature is dead
    // on this machine.
    assert!(!tags.is_empty(), "no OCR recognizer language is installed");
    let profile = spike_s2_winrt_ocr::create(None).expect("engine from the user profile");
    println!(
        "user-profile engine = {} ({})",
        profile.language_tag(),
        profile.language_name()
    );
    assert!(profile.available());

    let chinese = chinese_tag_from(&tags);
    println!("Simplified-Chinese engine: {chinese:?}");
    assert!(
        chinese.is_some(),
        "no zh-Hans OCR engine: Chinese OCR is environment-limited on this machine"
    );

    // IsLanguageSupported must agree with the enumeration we just printed.
    let chinese = chinese.expect("checked above");
    assert!(
        language_supported(&chinese).expect("IsLanguageSupported"),
        "enumerated {chinese} but IsLanguageSupported says no"
    );
}

#[test]
fn chinese_engine_reads_the_chinese_fixture() {
    let (tag, engine) = chinese_engine();
    println!("engine = {} ({tag})", engine.language_name());

    let text = engine.recognize(&fixture()).expect("recognize zh_text.png");
    println!("----- raw OCR text -----");
    println!("{text}");
    println!("------------------------");
    println!("expected line 1: {LINE_ONE}");
    println!("expected line 2: {LINE_TWO}");

    assert!(!text.trim().is_empty(), "OCR returned no text at all");

    let key = line_one_key();
    assert!(
        text.contains(&key),
        "expected {key:?} in the recognised text, got {text:?}"
    );
    assert!(
        text.contains("知识库"),
        "expected 知识库 in the recognised text, got {text:?}"
    );
    assert!(
        text.contains("本地优先"),
        "expected 本地优先 in the recognised text, got {text:?}"
    );

    let digits = line_two_key();
    assert!(
        text.contains(digits),
        "expected the Latin/digit line to survive ({digits:?}), got {text:?}"
    );

    // Windows OCR separates Han glyphs with spaces; clean_ocr_text must have
    // removed them, otherwise the contiguous key above could not match.
    assert!(
        !text.contains("信 息"),
        "inter-CJK spaces still present in {text:?}"
    );
}

#[test]
fn worker_thread_repeats_consistently() {
    let path = fixture();
    let tags = available_language_tags().expect("AvailableRecognizerLanguages");
    let tag = chinese_tag_from(&tags).expect("a Simplified-Chinese OCR engine");

    // Everything WinRT happens on this thread, including the apartment setup:
    // the test asserts that a plain `std::thread` needs nothing from its parent.
    let worker = std::thread::spawn(move || {
        let engine = WinOcr::for_language(&tag).expect("engine on the worker thread");
        let mut texts = Vec::new();
        let mut timings = Vec::new();
        for run in 1..=3 {
            let started = Instant::now();
            let text = engine
                .recognize(&path)
                .expect("recognize on the worker thread");
            let elapsed = started.elapsed();
            println!("worker run {run}: {} ms", elapsed.as_millis());
            timings.push(elapsed);
            texts.push(text);
        }
        (texts, timings)
    });

    let (texts, timings) = worker.join().expect("worker thread must not panic");
    assert_eq!(texts.len(), 3);
    assert_eq!(texts[0], texts[1], "run 1 and run 2 disagree");
    assert_eq!(texts[1], texts[2], "run 2 and run 3 disagree");
    assert!(texts[0].contains(line_one_key().as_str()));

    let millis: Vec<u128> = timings.iter().map(|d| d.as_millis()).collect();
    println!("worker timings (ms): {millis:?}");
}

#[test]
fn recognize_bytes_matches_the_file_route() {
    let (_, engine) = chinese_engine();
    let bytes = std::fs::read(fixture()).expect("read the fixture");

    // The in-memory route avoids the temp file the Python adapter needs, and is
    // what the pipeline should use: it already holds the bytes.
    let from_bytes = engine
        .recognize_bytes(&bytes)
        .expect("recognize from bytes");
    let from_path = engine.recognize(&fixture()).expect("recognize from path");

    println!("bytes == path: {}", from_bytes == from_path);
    assert_eq!(from_bytes, from_path);
    assert!(from_bytes.contains(line_one_key().as_str()));
}

#[test]
fn lines_keep_the_two_rendered_rows() {
    let (_, engine) = chinese_engine();
    let bytes = std::fs::read(fixture()).expect("read the fixture");

    // `Text()` flattens the page into one line; `Lines()` should not. This is the
    // difference the parser needs, because line breaks are paragraph evidence.
    let lines = engine
        .recognize_bytes_lines(&bytes)
        .expect("recognize lines from bytes");
    println!("lines ({}) = {lines:?}", lines.len());

    assert_eq!(
        lines.len(),
        2,
        "expected the two rendered rows as two lines, got {lines:?}"
    );
    assert!(lines[0].contains(line_one_key().as_str()), "{:?}", lines[0]);
    assert!(lines[1].contains(line_two_key()), "{:?}", lines[1]);

    let flattened = engine.recognize_bytes(&bytes).expect("recognize text");
    assert!(
        !flattened.contains('\n'),
        "OcrResult::Text is expected to flatten lines, got {flattened:?}"
    );
}

#[test]
fn unsupported_language_maps_to_ocr_unavailable() {
    // Well-formed BCP-47 tags with no Windows OCR pack behind them. At least one
    // must be unsupported, otherwise this assertion is meaningless.
    let probes = ["cy-GB", "ga-IE", "is-IS", "mt-MT"];
    let tag = probes
        .iter()
        .copied()
        .find(|tag| !language_supported(tag).unwrap_or(false))
        .expect("one probe language must lack an OCR pack");

    let err = match WinOcr::for_language(tag) {
        Ok(_) => panic!("{tag} unexpectedly produced an OCR engine"),
        Err(err) => err,
    };
    println!("{tag} -> {} ({err})", err.code());
    assert_eq!(err.code(), "ocr_unavailable");
}
