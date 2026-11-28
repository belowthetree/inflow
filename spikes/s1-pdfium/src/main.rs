//! Manual runner for the S1 spike. `cargo test` is the authoritative check;
//! this binary makes it easy to inspect a real-world PDF as well.
//!
//! Usage:
//!   cargo run -- <pdf-path> [dpi] [max-pages]

use std::path::PathBuf;
use std::process::ExitCode;

use s1_pdfium::{discover_pdfium_dll, extract_text, render_pages, MAX_PAGES, TARGET_DPI};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);

    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: cargo run -- <pdf-path> [dpi] [max-pages]");
        return ExitCode::from(2);
    };

    let dpi = args
        .next()
        .and_then(|value| value.to_str().and_then(|value| value.parse().ok()))
        .unwrap_or(TARGET_DPI);

    let max_pages = args
        .next()
        .and_then(|value| value.to_str().and_then(|value| value.parse().ok()))
        .unwrap_or(MAX_PAGES);

    match discover_pdfium_dll() {
        Ok(location) => println!(
            "pdfium.dll: {} (source: {})",
            location.path.display(),
            location.source
        ),
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::FAILURE;
        }
    }

    let text = match extract_text(&path, max_pages) {
        Ok(report) => report,
        Err(reason) => {
            eprintln!("text extraction failed: {reason}");
            return ExitCode::FAILURE;
        }
    };

    println!(
        "pages: {} (extracted {}), chars: {}, elapsed: {:.3}s",
        text.page_count,
        text.extracted_pages,
        text.total_chars,
        text.elapsed.as_secs_f64()
    );
    println!("sample: {:?}", text.first_chars(400));

    let render = match render_pages(&path, dpi, max_pages) {
        Ok(report) => report,
        Err(reason) => {
            eprintln!("rendering failed: {reason}");
            return ExitCode::FAILURE;
        }
    };

    println!(
        "rendered {} pages at {} dpi in {:.3}s (avg {:.3}s, peak bitmap {:.2} MiB)",
        render.rendered_pages,
        render.dpi,
        render.total_elapsed.as_secs_f64(),
        render.average_page_elapsed().as_secs_f64(),
        render.peak_bitmap_bytes as f64 / (1024.0 * 1024.0)
    );

    if let Some(growth) = render.sampled_working_set_growth() {
        println!(
            "working set: baseline {:.1} MiB, sampled peak +{:.1} MiB, process lifetime peak {:.1} MiB",
            render.baseline_working_set.unwrap_or(0) as f64 / (1024.0 * 1024.0),
            growth as f64 / (1024.0 * 1024.0),
            render.process_peak_working_set.unwrap_or(0) as f64 / (1024.0 * 1024.0),
        );
    }

    for page in &render.pages {
        println!(
            "  page {:>2}: {:>4}x{:<4} (expected {:>4}x{:<4}) {:>7.1} ms, non-white {:.2}%",
            page.index + 1,
            page.width,
            page.height,
            page.expected_width,
            page.expected_height,
            page.render_elapsed.as_secs_f64() * 1000.0,
            page.non_white_ratio() * 100.0,
        );
    }

    ExitCode::SUCCESS
}
