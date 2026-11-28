//! Does a panic near a WinRT call take the process down?
//!
//! The root `Cargo.toml` deliberately keeps `panic = "unwind"` because parsing
//! runs under `catch_unwind`, so the OCR path must not turn a poisoned image into
//! a dead desktop process. During the spike one failing run exited with
//! `0xc0000005` (STATUS_ACCESS_VIOLATION) right after a test panicked, and it was
//! never reproduced afterwards — so this binary checks the pattern the way the
//! production pipeline will use it.
//!
//! Run: `cargo run --example panic_probe`.

use std::path::PathBuf;

use spike_s2_winrt_ocr::{OcrEngine, WinOcr};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join("zh_text.png")
}

fn ocr_once() -> String {
    let engine = WinOcr::for_language("zh-Hans-CN").expect("zh engine");
    engine.recognize(&fixture()).expect("recognize")
}

fn main() {
    // 1. Panic on the same thread while a WinRT engine is alive, caught by
    //    `catch_unwind` — the shape the parser uses for a bad document.
    let caught = std::panic::catch_unwind(|| {
        let _text = ocr_once();
        panic!("deliberate panic after a successful OCR call");
    });
    println!(
        "catch_unwind on the calling thread -> is_err = {}",
        caught.is_err()
    );

    // 2. Panic on a worker thread that owns the engine; the parent joins and the
    //    process must keep running.
    let worker = std::thread::spawn(|| {
        let _text = ocr_once();
        panic!("deliberate panic on the OCR worker thread");
    });
    println!("worker join -> is_err = {}", worker.join().is_err());

    // 3. OCR must still work after both panics.
    let text = ocr_once();
    println!("OCR after the panics -> {text}");
    println!("survived = true");
}
