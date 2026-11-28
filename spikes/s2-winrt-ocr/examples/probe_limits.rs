//! What size limits does the recognizer impose?
//!
//! `OcrEngine::MaxImageDimension` is the documented ceiling; the PDF pipeline
//! renders 300 dpi pages, so M3 needs to know where that ceiling sits before it
//! decides to downscale. Not part of `cargo test`.
//!
//! Run: `cargo run --example probe_limits`.

use windows::Media::Ocr::OcrEngine as WinRtOcrEngine;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

fn main() {
    // SAFETY: no preconditions; single-threaded and this process exits below.
    let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    println!("RoInitialize(MTA) = {init:?}");

    match WinRtOcrEngine::MaxImageDimension() {
        Ok(limit) => {
            println!("MaxImageDimension = {limit} px");
            // 300 dpi A4 is 2480 x 3508 px.
            println!("300 dpi A4 (2480x3508) fits = {}", 3508 <= limit);
        }
        Err(err) => println!("MaxImageDimension unavailable: {err}"),
    }
}
