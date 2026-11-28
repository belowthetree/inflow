//! Privacy-safe audit of one PDF: prints counts, not raw text.
//!
//! Usage:
//!   cargo run --example audit_pdf -- <pdf> [max-pages] [keyword1,keyword2,...]
//!
//! This is how the real-world Chinese PDF found on this machine is compared
//! against the legacy `pypdf` baseline without copying personal data into the
//! repository.

use std::path::PathBuf;
use std::process::ExitCode;

use s1_pdfium::{discover_pdfium_dll, extract_text, MAX_PAGES};

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);

    let Some(path) = args.next().map(PathBuf::from) else {
        eprintln!("usage: cargo run --example audit_pdf -- <pdf> [max-pages] [keywords]");
        return ExitCode::from(2);
    };

    let max_pages = args
        .next()
        .and_then(|value| value.to_str().and_then(|value| value.parse().ok()))
        .unwrap_or(MAX_PAGES);

    let keywords: Vec<String> = args
        .next()
        .and_then(|value| value.to_str().map(str::to_owned))
        .map(|value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    match discover_pdfium_dll() {
        Ok(location) => println!(
            "pdfium.dll: {} ({})",
            location.path.display(),
            location.source
        ),
        Err(reason) => {
            eprintln!("{reason}");
            return ExitCode::FAILURE;
        }
    }

    let report = match extract_text(&path, max_pages) {
        Ok(report) => report,
        Err(reason) => {
            eprintln!("extraction failed: {reason}");
            return ExitCode::FAILURE;
        }
    };

    let joined = report.all_text();
    let cjk = joined
        .chars()
        .filter(|character| ('\u{4E00}'..='\u{9FFF}').contains(character))
        .count();
    let replacement = joined
        .chars()
        .filter(|character| *character == '\u{FFFD}')
        .count();
    let non_whitespace = joined
        .chars()
        .filter(|character| !character.is_whitespace())
        .count();

    println!("pages: {}", report.page_count);
    println!("extracted_pages: {}", report.extracted_pages);
    println!("chars: {}", report.total_chars);
    println!("non_whitespace_chars: {non_whitespace}");
    println!("cjk_chars: {cjk}");
    println!("replacement_chars: {replacement}");
    println!("crlf_sequences: {}", joined.matches("\r\n").count());
    println!("elapsed_seconds: {:.3}", report.elapsed.as_secs_f64());

    for keyword in &keywords {
        println!("keyword[{keyword}]: {}", joined.contains(keyword.as_str()));
    }

    ExitCode::SUCCESS
}
