//! M0.5 S1 spike: can `pdfium-render` (dynamic `pdfium.dll`) replace the Python
//! `pypdf` + `pypdfium2` pair for PDF text extraction and page rendering?
//!
//! This crate is deliberately a standalone workspace member under `spikes/`, so it
//! is excluded from the InfoWorld core build graph (see root `Cargo.toml`).
//!
//! Library entry points are also used by `tests/s1_pdfium.rs`, which makes
//! `cargo test` the reproducible verification command.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use pdfium_render::prelude::{PdfDocument, PdfRenderConfig, Pdfium, PdfiumError};

/// Rendering resolution required by the S1 pass criterion.
pub const TARGET_DPI: f32 = 300.0;

/// The plan caps a single PDF parse at 20 pages.
pub const MAX_PAGES: usize = 20;

/// Absolute path of the pdfium.dll shipped with the legacy Python environment.
/// This is the last-resort discovery location and is not redistributed.
const VENV_PDFIUM_DLL: &str =
    r"E:\Project\InfoWorld\.venv\Lib\site-packages\pypdfium2_raw\pdfium.dll";

/// Where the loaded `pdfium.dll` came from.
#[derive(Debug, Clone)]
pub struct DllLocation {
    pub path: PathBuf,
    pub source: &'static str,
}

/// Stable directory of this spike (works for `cargo test` and `cargo run`).
pub fn spike_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Resolves `pdfium.dll` using the documented precedence:
///
/// 1. `IW_PDFIUM_DLL` environment variable;
/// 2. `spikes/s1-pdfium/lib/pdfium.dll`;
/// 3. the legacy Python venv copy (`pypdfium2_raw`).
///
/// A set-but-invalid `IW_PDFIUM_DLL` is a hard error instead of silently falling
/// through, so a typo cannot be mistaken for a missing dependency.
pub fn discover_pdfium_dll() -> Result<DllLocation, String> {
    if let Some(raw) = std::env::var_os("IW_PDFIUM_DLL") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Ok(DllLocation {
                path,
                source: "IW_PDFIUM_DLL",
            });
        }

        return Err(format!(
            "IW_PDFIUM_DLL is set to `{}` but that file does not exist. \
             Fix the environment variable or unset it to use the default lookup order.",
            path.display()
        ));
    }

    let bundled = spike_dir().join("lib").join("pdfium.dll");
    if bundled.is_file() {
        return Ok(DllLocation {
            path: bundled,
            source: "spikes/s1-pdfium/lib",
        });
    }

    let venv = PathBuf::from(VENV_PDFIUM_DLL);
    if venv.is_file() {
        return Ok(DllLocation {
            path: venv,
            source: "legacy Python venv (pypdfium2_raw)",
        });
    }

    Err(format!(
        "未验证(S1): cannot find pdfium.dll. Tried, in order:\n  \
         1. IW_PDFIUM_DLL (not set)\n  \
         2. {}\n  \
         3. {}\n\
         Fix: copy the 64-bit pdfium.dll to `spikes/s1-pdfium/lib/pdfium.dll`, \
         or set IW_PDFIUM_DLL to an absolute path.",
        bundled.display(),
        venv.display()
    ))
}

static PDFIUM: OnceLock<Result<Pdfium, String>> = OnceLock::new();

fn init_pdfium() -> Result<Pdfium, String> {
    let location = discover_pdfium_dll()?;

    let bindings = Pdfium::bind_to_library(&location.path).map_err(|error| {
        format!(
            "pdfium.dll was found at `{}` (via {}) but loading it failed: {error}. \
             Check that it is a 64-bit DLL matching this process ({}-{}).",
            location.path.display(),
            location.source,
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;

    Ok(Pdfium::new(bindings))
}

/// Returns the process-wide pdfium instance, or panics with an explicit
/// "未验证(S1)" reason. There is deliberately no silent skip path.
pub fn pdfium() -> &'static Pdfium {
    match PDFIUM.get_or_init(init_pdfium) {
        Ok(pdfium) => pdfium,
        Err(reason) => panic!("{reason}"),
    }
}

/// One page of extracted text.
#[derive(Debug, Clone)]
pub struct TextPage {
    pub index: usize,
    pub text: String,
}

impl TextPage {
    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }
}

/// Result of extracting up to `MAX_PAGES` pages.
#[derive(Debug, Clone)]
pub struct TextReport {
    pub page_count: usize,
    pub extracted_pages: usize,
    pub pages: Vec<TextPage>,
    pub total_chars: usize,
    pub elapsed: Duration,
}

impl TextReport {
    pub fn all_text(&self) -> String {
        self.pages.iter().map(|page| page.text.as_str()).collect()
    }

    pub fn first_chars(&self, limit: usize) -> String {
        self.all_text().chars().take(limit).collect()
    }
}

/// Extracts text from the first `max_pages` pages of `path`.
///
/// A PDF without a text layer (for example a scan) is a normal result: its pages
/// contain empty strings. An extraction *error* is reported with the page index.
pub fn extract_text(path: &Path, max_pages: usize) -> Result<TextReport, String> {
    let started = Instant::now();

    let document = load_document(path)?;

    let page_count = document.pages().len() as usize;
    let extracted_pages = page_count.min(max_pages);

    let mut pages = Vec::with_capacity(extracted_pages);

    for index in 0..extracted_pages {
        let page = document
            .pages()
            .get(index as i32)
            .map_err(|error| format!("page {} could not be loaded: {error}", index + 1))?;

        let text = page
            .text()
            .map_err(|error| format!("page {} text extraction failed: {error}", index + 1))?
            .all();

        pages.push(TextPage { index, text });
    }

    let total_chars = pages.iter().map(TextPage::char_count).sum();

    Ok(TextReport {
        page_count,
        extracted_pages,
        pages,
        total_chars,
        elapsed: started.elapsed(),
    })
}

fn load_document<'a>(path: &Path) -> Result<PdfDocument<'a>, String> {
    if !path.is_file() {
        return Err(format!("PDF fixture not found: `{}`", path.display()));
    }

    pdfium()
        .load_pdf_from_file(path, None)
        .map_err(|error| format_pdfium_error(path, error))
}

fn format_pdfium_error(path: &Path, error: PdfiumError) -> String {
    format!("cannot open `{}`: {error}", path.display())
}

/// One rendered page.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    pub index: usize,
    pub width: i32,
    pub height: i32,
    pub expected_width: i32,
    pub expected_height: i32,
    pub dpi: f32,
    pub render_elapsed: Duration,
    pub bitmap_bytes: usize,
    pub non_white_pixels: usize,
}

impl RenderedPage {
    pub fn non_white_ratio(&self) -> f64 {
        let pixels = (self.width as u64) * (self.height as u64);
        if pixels == 0 {
            return 0.0;
        }

        self.non_white_pixels as f64 / pixels as f64
    }

    pub fn dimensions_match(&self) -> bool {
        (self.width - self.expected_width).abs() <= 2
            && (self.height - self.expected_height).abs() <= 2
    }
}

/// Process memory snapshot from `GetProcessMemoryInfo` (Windows only).
#[derive(Debug, Clone, Copy)]
pub struct ProcessMemory {
    pub working_set: usize,
    pub peak_working_set: usize,
}

/// Result of rendering up to `MAX_PAGES` pages into in-memory bitmaps.
#[derive(Debug, Clone)]
pub struct RenderReport {
    pub page_count: usize,
    pub rendered_pages: usize,
    pub dpi: f32,
    pub pages: Vec<RenderedPage>,
    pub total_elapsed: Duration,
    pub peak_bitmap_bytes: usize,
    pub baseline_working_set: Option<usize>,
    pub peak_sampled_working_set: Option<usize>,
    pub process_peak_working_set: Option<usize>,
}

impl RenderReport {
    pub fn average_page_elapsed(&self) -> Duration {
        if self.pages.is_empty() {
            Duration::ZERO
        } else {
            self.total_elapsed / self.pages.len() as u32
        }
    }

    /// Working-set growth observed while rendering, in bytes.
    pub fn sampled_working_set_growth(&self) -> Option<usize> {
        match (self.baseline_working_set, self.peak_sampled_working_set) {
            (Some(baseline), Some(peak)) => Some(peak.saturating_sub(baseline)),
            _ => None,
        }
    }
}

/// Renders the first `max_pages` pages at `dpi` into BGRA bitmaps, one at a
/// time. Bitmaps are dropped before the next page, so peak memory should be
/// roughly one bitmap plus pdfium's internal buffers.
pub fn render_pages(path: &Path, dpi: f32, max_pages: usize) -> Result<RenderReport, String> {
    if !(dpi.is_finite() && dpi > 0.0) {
        return Err(format!("invalid dpi value: {dpi}"));
    }

    let document = load_document(path)?;
    let page_count = document.pages().len() as usize;
    let rendered_pages = page_count.min(max_pages);

    let baseline_working_set = process_memory().map(|memory| memory.working_set);
    let mut peak_sampled_working_set = baseline_working_set;
    let mut process_peak_working_set = process_memory().map(|memory| memory.peak_working_set);

    let started = Instant::now();
    let mut pages = Vec::with_capacity(rendered_pages);

    for index in 0..rendered_pages {
        let page = document
            .pages()
            .get(index as i32)
            .map_err(|error| format!("page {} could not be loaded: {error}", index + 1))?;

        let expected_width = points_to_pixels(page.width().value, dpi);
        let expected_height = points_to_pixels(page.height().value, dpi);

        if expected_width <= 0 || expected_height <= 0 {
            return Err(format!(
                "page {} has unusable dimensions: {:.2}x{:.2} pt",
                index + 1,
                page.width().value,
                page.height().value
            ));
        }

        let config = PdfRenderConfig::new()
            .set_target_width(expected_width)
            .set_target_height(expected_height);

        let render_started = Instant::now();
        let bitmap = page
            .render_with_config(&config)
            .map_err(|error| format!("page {} rendering failed: {error}", index + 1))?;
        let render_elapsed = render_started.elapsed();

        let width = bitmap.width();
        let height = bitmap.height();
        let raw = bitmap.as_raw_bytes();
        let bitmap_bytes = raw.len();
        let non_white_pixels = count_non_white_pixels(&raw, width, height);

        if let Some(memory) = process_memory() {
            peak_sampled_working_set = Some(
                peak_sampled_working_set
                    .map_or(memory.working_set, |peak| peak.max(memory.working_set)),
            );
            process_peak_working_set = Some(
                process_peak_working_set.map_or(memory.peak_working_set, |peak| {
                    peak.max(memory.peak_working_set)
                }),
            );
        }

        pages.push(RenderedPage {
            index,
            width,
            height,
            expected_width,
            expected_height,
            dpi,
            render_elapsed,
            bitmap_bytes,
            non_white_pixels,
        });

        // Release the bitmap (and the raw copy) before loading the next page.
        drop(raw);
        drop(bitmap);
    }

    let total_elapsed = started.elapsed();
    let peak_bitmap_bytes = pages
        .iter()
        .map(|page| page.bitmap_bytes)
        .max()
        .unwrap_or(0);

    Ok(RenderReport {
        page_count,
        rendered_pages,
        dpi,
        pages,
        total_elapsed,
        peak_bitmap_bytes,
        baseline_working_set,
        peak_sampled_working_set,
        process_peak_working_set,
    })
}

fn points_to_pixels(points: f32, dpi: f32) -> i32 {
    (f64::from(points) * f64::from(dpi) / 72.0).round() as i32
}

/// Counts pixels whose B/G/R channels are not pure white. The default pdfium
/// bitmap format is BGRA, so byte order does not matter for this check.
fn count_non_white_pixels(bytes: &[u8], width: i32, height: i32) -> usize {
    if width <= 0 || height <= 0 {
        return 0;
    }

    let width = width as usize;
    let height = height as usize;
    let stride = bytes.len() / height;

    if stride < width * 4 {
        return 0;
    }

    let mut non_white = 0;

    for row in bytes.chunks_exact(stride).take(height) {
        for pixel in row[..width * 4].as_chunks::<4>().0 {
            if pixel[0] != 0xFF || pixel[1] != 0xFF || pixel[2] != 0xFF {
                non_white += 1;
            }
        }
    }

    non_white
}

/// Reads the current process memory counters. Returns `None` on non-Windows or
/// if the API call fails; callers must not treat that as zero memory usage.
#[cfg(windows)]
pub fn process_memory() -> Option<ProcessMemory> {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut counters: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;

    let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };

    if ok == 0 {
        None
    } else {
        Some(ProcessMemory {
            working_set: counters.WorkingSetSize,
            peak_working_set: counters.PeakWorkingSetSize,
        })
    }
}

/// Non-Windows stub; the spike is Windows-only but the core plan wants platform
/// code isolated instead of sprinkled through call sites.
#[cfg(not(windows))]
pub fn process_memory() -> Option<ProcessMemory> {
    None
}
