//! PDF page rendering and the process-wide pdfium dynamic-library backend.
//!
//! `pdfium-render` 0.9.6 can bind its C++ library exactly once per process: the
//! crate promotes the first successful [`Pdfium::new`] call into a global
//! `OnceLock`, and a second [`Pdfium::bind_to_library`] fails with
//! `PdfiumLibraryBindingsAlreadyInitialized`. [`PdfiumLibrary`] therefore owns
//! the one allowed bind and hands the same `Pdfium` instance to both the text
//! layer extractor ([`crate::pdf`]) and the renderer below. Repeated binds never
//! happen, and a second library path is reported as a stable error instead of
//! silently reusing a different DLL.
//!
//! Discovery order follows plan appendix A-S1:
//!
//! 1. `IW_PDFIUM_DLL` (set-but-missing is an error, so a typo cannot masquerade
//!    as "no dependency");
//! 2. `pdfium.dll` next to the running executable (packaged application);
//! 3. development-only fallbacks used by the repository tests: the S1 spike copy
//!    and the legacy Python virtualenv (`pypdfium2_raw`). Release builds never
//!    look at Python; production code passes a resource path explicitly through
//!    [`PdfiumLibrary::with_path`].
//!
//! Diagnostics never contain the DLL path: [`PdfiumLibrarySource`] is reported as
//! a coarse category (`environment`, `spike`, `python_venv`, ...), and every
//! failure reason is a fixed string. Raw `pdfium` error text is not echoed
//! because its `Display` form can include library or file paths.
//!
//! Rendering hands pixels to OCR as encoded in-memory PNG bytes; at most one raw
//! bitmap exists at a time, so a 20-page scan never keeps 20 decoded A4 bitmaps
//! resident.

use std::fmt::{self, Formatter};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use image::codecs::png::PngEncoder;
use image::{ExtendedColorType, ImageEncoder};
use inflow_domain::{limits, ErrorCode, IwError, Result};
use pdfium_render::prelude::{
    PdfBitmapFormat, PdfPage, PdfRenderConfig, Pdfium, PdfiumError, PdfiumInternalError,
};

use crate::engines::{PdfRenderer, RenderedPage};

/// Engine name reported by [`PdfiumRenderer`].
pub const PDFIUM_RENDERER_NAME: &str = "pdfium";

/// Default rasterisation resolution for OCR, matching the legacy renderer.
pub const DEFAULT_RENDER_DPI: f32 = 150.0;

/// Environment variable that overrides the `pdfium.dll` lookup.
pub const PDFIUM_DLL_ENV: &str = "IW_PDFIUM_DLL";

/// File name of the dynamic pdfium library.
#[cfg(windows)]
pub const PDFIUM_DLL_FILE_NAME: &str = "pdfium.dll";
/// File name of the dynamic pdfium library.
#[cfg(target_os = "macos")]
pub const PDFIUM_DLL_FILE_NAME: &str = "libpdfium.dylib";
/// File name of the dynamic pdfium library.
#[cfg(not(any(windows, target_os = "macos")))]
pub const PDFIUM_DLL_FILE_NAME: &str = "libpdfium.so";

/// Actionable hint for dependency errors; contains no paths or secrets.
#[cfg(windows)]
pub const PDFIUM_HINT: &str =
    "install pdfium.dll next to the application or set IW_PDFIUM_DLL to its full path";
/// Actionable hint for dependency errors; contains no paths or secrets.
#[cfg(target_os = "macos")]
pub const PDFIUM_HINT: &str =
    "install libpdfium.dylib next to the application or set IW_PDFIUM_DLL to its full path";
/// Actionable hint for dependency errors; contains no paths or secrets.
#[cfg(not(any(windows, target_os = "macos")))]
pub const PDFIUM_HINT: &str =
    "install libpdfium.so next to the application or set IW_PDFIUM_DLL to its full path";

/// Where the resolved pdfium library came from, as a non-secret category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfiumLibrarySource {
    /// Explicit `IW_PDFIUM_DLL` environment variable.
    Environment,
    /// `pdfium.dll` next to the running executable (packaged application).
    ApplicationDirectory,
    /// Development fallback: `spikes/s1-pdfium/lib/pdfium.dll`.
    Spike,
    /// Development fallback: the repository Python virtualenv `pypdfium2_raw`.
    PythonVenv,
    /// An explicit path supplied by the application.
    Explicit,
}

impl PdfiumLibrarySource {
    /// Stable lower-case category name (never a path).
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Environment => "environment",
            Self::ApplicationDirectory => "application_directory",
            Self::Spike => "spike",
            Self::PythonVenv => "python_venv",
            Self::Explicit => "explicit",
        }
    }
}

impl fmt::Display for PdfiumLibrarySource {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// How this [`PdfiumLibrary`] value resolved its DLL.
#[derive(Debug, Clone)]
enum Resolution {
    Found {
        path: PathBuf,
        source: PdfiumLibrarySource,
    },
    Missing {
        reason: &'static str,
        /// The category that was attempted, when one is known.
        source: Option<PdfiumLibrarySource>,
    },
}

const REASON_EMPTY_PATH: &str = "the configured pdfium library path is empty";
const REASON_ENV_FILE_MISSING: &str = "IW_PDFIUM_DLL is set but that file does not exist";
const REASON_FILE_MISSING: &str = "the configured pdfium library file does not exist";
#[cfg(windows)]
const REASON_NOT_FOUND: &str =
    "pdfium.dll was not found next to the application or in the development locations";
#[cfg(target_os = "macos")]
const REASON_NOT_FOUND: &str =
    "libpdfium.dylib was not found next to the application or in the development locations";
#[cfg(not(any(windows, target_os = "macos")))]
const REASON_NOT_FOUND: &str =
    "libpdfium.so was not found next to the application or in the development locations";
const REASON_UNREADABLE: &str = "the pdfium library file could not be read";
const REASON_DIFFERENT_FILE: &str = "pdfium was already initialized from a different library file";
const REASON_ALREADY_INITIALIZED: &str = "pdfium was already initialized by another component";
const REASON_LOAD_FAILED: &str =
    "the pdfium dynamic library could not be loaded; check that it matches the process architecture";
const REASON_LOAD_SYMBOL: &str = "the pdfium dynamic library is missing an expected function";
const REASON_UNUSABLE: &str = "the pdfium dynamic library is not usable";

/// A process-wide handle to the discovered or configured pdfium library.
///
/// Cloning the value only clones the resolution; the actual C++ library is
/// bound once in a process-global cell, so every clone and every parser sees the
/// same instance.
#[derive(Clone)]
pub struct PdfiumLibrary {
    resolution: Resolution,
}

impl fmt::Debug for PdfiumLibrary {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        let mut debug = formatter.debug_struct("PdfiumLibrary");
        match &self.resolution {
            Resolution::Found { source, .. } => debug
                .field("available", &true)
                .field("source", source)
                .finish(),
            Resolution::Missing { reason, source } => formatter
                .debug_struct("PdfiumLibrary")
                .field("available", &false)
                .field("reason", reason)
                .field("source", source)
                .finish(),
        }
    }
}

impl PdfiumLibrary {
    /// Resolve the DLL through the documented fast-path order.
    ///
    /// Discovery only stats candidate files; the library is bound lazily on the
    /// first actual use, so building a parser registry cannot fail just because
    /// no PDF is ever parsed.
    #[must_use]
    pub fn discover() -> Self {
        Self {
            resolution: discover_resolution(),
        }
    }

    /// Use an explicit DLL path (production resource directory, tests).
    #[must_use]
    pub fn with_path(path: impl Into<PathBuf>) -> Self {
        Self {
            resolution: resolve_explicit(path.into(), PdfiumLibrarySource::Explicit),
        }
    }

    /// Whether a candidate file was found.
    #[must_use]
    pub fn available(&self) -> bool {
        matches!(self.resolution, Resolution::Found { .. })
    }

    /// The resolution category.
    ///
    /// For a missing explicit/environment path this reports the attempted
    /// category (`explicit`/`environment`); it is `None` when discovery found no
    /// candidate at all.
    #[must_use]
    pub fn source(&self) -> Option<PdfiumLibrarySource> {
        match &self.resolution {
            Resolution::Found { source, .. } => Some(*source),
            Resolution::Missing { source, .. } => *source,
        }
    }

    /// Path-free reason why this library is unavailable.
    #[must_use]
    pub fn unavailable_reason(&self) -> Option<&'static str> {
        match &self.resolution {
            Resolution::Found { .. } => None,
            Resolution::Missing { reason, .. } => Some(reason),
        }
    }

    /// Bind the library once and confirm it is ready for use.
    ///
    /// # Errors
    ///
    /// `parser_dependency_missing` with path-free `reason`/`source`/`hint`
    /// details when the file is missing, cannot be loaded, or a different file
    /// was already bound in this process.
    pub fn ensure_ready(&self) -> Result<()> {
        self.pdfium().map(|_| ())
    }

    /// Serialize C++ `pdfium` calls behind the process-wide mutex.
    ///
    /// Underlying `libpdfium` error reporting (`FPDF_GetLastError()`) and parser
    /// state are global per process, so concurrent extraction or rendering threads
    /// must not overlap inside C++ PDFium.
    pub(crate) fn with_pdfium<T>(&self, op: impl FnOnce(&Pdfium) -> T) -> Result<T> {
        let pdfium = self.pdfium()?;
        let _guard = PDFIUM_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(op(pdfium))
    }

    fn pdfium(&self) -> Result<&'static Pdfium> {
        let (path, source) = match &self.resolution {
            Resolution::Found { path, source } => (path.as_path(), Some(*source)),
            Resolution::Missing { reason, source } => {
                return Err(dependency_error(reason, *source))
            }
        };

        let bound = BOUND.get_or_init(|| bind_pdfium(path));
        match bound {
            Ok(bound) => {
                let canonical = std::fs::canonicalize(path)
                    .map_err(|_| dependency_error(REASON_UNREADABLE, source))?;
                if canonical != bound.canonical_path {
                    return Err(dependency_error(REASON_DIFFERENT_FILE, source));
                }
                Ok(&bound.pdfium)
            }
            Err(failure) => Err(dependency_error(failure.reason, source)),
        }
    }
}

/// The single bound pdfium instance of this process.
struct BoundLibrary {
    canonical_path: PathBuf,
    pdfium: Pdfium,
}

/// Why the one allowed bind failed.
struct BindFailure {
    reason: &'static str,
}

static BOUND: OnceLock<std::result::Result<BoundLibrary, BindFailure>> = OnceLock::new();
static PDFIUM_LOCK: Mutex<()> = Mutex::new(());

/// Bind the dynamic library. Called at most once per process.
fn bind_pdfium(path: &Path) -> std::result::Result<BoundLibrary, BindFailure> {
    let canonical_path = std::fs::canonicalize(path).map_err(|_| BindFailure {
        reason: REASON_UNREADABLE,
    })?;
    let bindings = Pdfium::bind_to_library(path).map_err(describe_bind_error)?;
    Ok(BoundLibrary {
        canonical_path,
        pdfium: Pdfium::new(bindings),
    })
}

/// Map a bind error to a fixed reason without echoing paths.
fn describe_bind_error(error: PdfiumError) -> BindFailure {
    let reason = match error {
        PdfiumError::PdfiumLibraryBindingsAlreadyInitialized => REASON_ALREADY_INITIALIZED,
        PdfiumError::LoadLibraryError(_) => REASON_LOAD_FAILED,
        PdfiumError::LoadLibraryFunctionNameError(_) => REASON_LOAD_SYMBOL,
        _ => REASON_UNUSABLE,
    };
    BindFailure { reason }
}

/// Resolve the DLL through environment, application directory and dev fallbacks.
fn discover_resolution() -> Resolution {
    if let Some(raw) = std::env::var_os(PDFIUM_DLL_ENV) {
        let path = PathBuf::from(raw);
        if !path.as_os_str().is_empty() {
            return resolve_explicit(path, PdfiumLibrarySource::Environment);
        }
    }

    if let Some(directory) = std::env::current_exe()
        .ok()
        .and_then(|executable| executable.parent().map(Path::to_path_buf))
    {
        let candidate = directory.join(PDFIUM_DLL_FILE_NAME);
        if candidate.is_file() {
            return Resolution::Found {
                path: candidate,
                source: PdfiumLibrarySource::ApplicationDirectory,
            };
        }
        #[cfg(target_os = "macos")]
        {
            let bundle_resources = directory
                .join("..")
                .join("Resources")
                .join(PDFIUM_DLL_FILE_NAME);
            if bundle_resources.is_file() {
                return Resolution::Found {
                    path: bundle_resources,
                    source: PdfiumLibrarySource::ApplicationDirectory,
                };
            }
        }
    }

    #[cfg(debug_assertions)]
    {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        for (relative, source) in [
            (
                Path::new("desktop")
                    .join("src-tauri")
                    .join("binaries")
                    .join(PDFIUM_DLL_FILE_NAME),
                PdfiumLibrarySource::ApplicationDirectory,
            ),
            (
                Path::new("spikes")
                    .join("s1-pdfium")
                    .join("lib")
                    .join(PDFIUM_DLL_FILE_NAME),
                PdfiumLibrarySource::Spike,
            ),
            (
                Path::new(".venv")
                    .join("Lib")
                    .join("site-packages")
                    .join("pypdfium2_raw")
                    .join(PDFIUM_DLL_FILE_NAME),
                PdfiumLibrarySource::PythonVenv,
            ),
        ] {
            let candidate = root.join(relative);
            if candidate.is_file() {
                return Resolution::Found {
                    path: candidate,
                    source,
                };
            }
        }

        #[cfg(unix)]
        {
            let venv_lib = root.join(".venv").join("lib");
            if let Ok(entries) = std::fs::read_dir(&venv_lib) {
                for entry in entries.flatten() {
                    let name = entry.file_name();
                    if name.to_string_lossy().starts_with("python") {
                        let candidate = entry
                            .path()
                            .join("site-packages")
                            .join("pypdfium2_raw")
                            .join(PDFIUM_DLL_FILE_NAME);
                        if candidate.is_file() {
                            return Resolution::Found {
                                path: candidate,
                                source: PdfiumLibrarySource::PythonVenv,
                            };
                        }
                    }
                }
            }
        }
    }

    Resolution::Missing {
        reason: REASON_NOT_FOUND,
        source: None,
    }
}

/// Resolve one explicit candidate, distinguishing environment typos.
fn resolve_explicit(path: PathBuf, source: PdfiumLibrarySource) -> Resolution {
    if path.as_os_str().is_empty() {
        return Resolution::Missing {
            reason: REASON_EMPTY_PATH,
            source: Some(source),
        };
    }
    if path.is_file() {
        return Resolution::Found { path, source };
    }
    let reason = if source == PdfiumLibrarySource::Environment {
        REASON_ENV_FILE_MISSING
    } else {
        REASON_FILE_MISSING
    };
    Resolution::Missing {
        reason,
        source: Some(source),
    }
}

/// Stable path-free dependency error shared by text extraction and rendering.
fn dependency_error(reason: &str, source: Option<PdfiumLibrarySource>) -> IwError {
    let mut error = IwError::new(
        ErrorCode::ParserDependencyMissing,
        "PDF parsing requires the pdfium library",
    )
    .with_detail("dependency", PDFIUM_RENDERER_NAME)
    .with_detail("reason", reason)
    .with_detail("hint", PDFIUM_HINT);
    if let Some(source) = source {
        error = error.with_detail("source", source.as_str());
    }
    error
}

/// Fixed description of a pdfium error that never echoes file/library paths.
pub(crate) fn describe_pdfium_error(error: &PdfiumError) -> &'static str {
    match error {
        PdfiumError::PdfiumLibraryInternalError(inner) => match inner {
            PdfiumInternalError::FileError => "pdfium reported a file error",
            PdfiumInternalError::FormatError => "pdfium reported an invalid document format",
            PdfiumInternalError::PasswordError => "pdfium reported an incorrect password",
            PdfiumInternalError::SecurityError => "pdfium reported a document security error",
            PdfiumInternalError::PageError => "pdfium reported a page error",
            PdfiumInternalError::Unknown => "pdfium reported an unknown error",
        },
        PdfiumError::PageIndexOutOfBounds => "page index is outside the document",
        PdfiumError::NoPagesInDocument => "the document has no pages",
        PdfiumError::ImageSizeOutOfBounds => "the page is too large to render",
        PdfiumError::ImageError => "the rendered page could not be encoded",
        _ => "pdfium could not complete the operation",
    }
}

/// Real PDF renderer backed by the process-wide pdfium library.
#[derive(Debug, Clone)]
pub struct PdfiumRenderer {
    library: PdfiumLibrary,
}

impl PdfiumRenderer {
    /// Build a renderer that uses [`PdfiumLibrary::discover`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_library(PdfiumLibrary::discover())
    }

    /// Build a renderer around an already resolved library (production path).
    #[must_use]
    pub fn with_library(library: PdfiumLibrary) -> Self {
        Self { library }
    }

    /// The library handle shared with the PDF text extractor.
    #[must_use]
    pub fn library(&self) -> &PdfiumLibrary {
        &self.library
    }
}

impl Default for PdfiumRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfRenderer for PdfiumRenderer {
    fn name(&self) -> &str {
        PDFIUM_RENDERER_NAME
    }

    fn available(&self) -> bool {
        self.library.available()
    }

    fn render(&self, pdf_bytes: &[u8], pages: &[u32]) -> Result<Vec<RenderedPage>> {
        if pages.is_empty() {
            return Ok(Vec::new());
        }

        self.library
            .with_pdfium(|pdfium| -> Result<Vec<RenderedPage>> {
                let document = pdfium
                    .load_pdf_from_byte_slice(pdf_bytes, Some(""))
                    .map_err(|error| render_failed(None, describe_pdfium_error(&error)))?;
                let page_count = document.pages().len();

                let mut rendered = Vec::with_capacity(pages.len());
                for page_number in pages {
                    let index = checked_page_index(*page_number, page_count)?;
                    let page = document.pages().get(index).map_err(|error| {
                        render_failed(Some(*page_number), describe_pdfium_error(&error))
                    })?;
                    let (width, height) = target_pixel_size(&page, *page_number)?;
                    // Pdfium renders an all-white bitmap into `PdfBitmapFormat::Gray` on
                    // the shipped DLL, so render BGR (verified content) and convert to
                    // grayscale ourselves. Only one raw bitmap is alive at a time.
                    let config = PdfRenderConfig::new()
                        .set_format(PdfBitmapFormat::BGR)
                        .set_target_width(width)
                        .set_target_height(height);
                    let bitmap = page.render_with_config(&config).map_err(|error| {
                        render_failed(Some(*page_number), describe_pdfium_error(&error))
                    })?;

                    let bitmap_width = bitmap.width();
                    let bitmap_height = bitmap.height();
                    if bitmap_width <= 0 || bitmap_height <= 0 {
                        return Err(render_failed(
                            Some(*page_number),
                            "pdfium returned an empty bitmap",
                        ));
                    }
                    let raw = bitmap.as_raw_bytes();
                    let gray = bgr_to_gray(&raw, bitmap_width, bitmap_height, *page_number)?;
                    let png = encode_gray_png(&gray, bitmap_width, bitmap_height, *page_number)?;
                    rendered.push(RenderedPage::new(*page_number, png, "image/png")?);
                    // `bitmap`, `raw` and `gray` are dropped here: at most one raw bitmap
                    // is resident while the following pages render.
                }

                Ok(rendered)
            })
            .map_err(renderer_unavailable)?
    }
}

/// Validate a one-based requested page number and convert it to a zero-based index.
fn checked_page_index(page_number: u32, page_count: i32) -> Result<i32> {
    if page_number == 0 {
        return Err(render_failed(
            Some(page_number),
            "page numbers are one-based and must be positive",
        ));
    }
    let index = i32::try_from(u64::from(page_number).saturating_sub(1))
        .map_err(|_| render_failed(Some(page_number), "page number is too large"))?;
    if index >= page_count {
        return Err(render_failed(
            Some(page_number),
            "requested page is outside the document",
        ));
    }
    Ok(index)
}

/// Convert page points to a bounded pixel size at the render resolution.
fn target_pixel_size(page: &PdfPage<'_>, page_number: u32) -> Result<(i32, i32)> {
    let width_points = f64::from(page.width().value);
    let height_points = f64::from(page.height().value);
    if !width_points.is_finite()
        || !height_points.is_finite()
        || width_points <= 0.0
        || height_points <= 0.0
    {
        return Err(render_failed(
            Some(page_number),
            "the page has unusable dimensions",
        ));
    }

    let scale = f64::from(DEFAULT_RENDER_DPI) / 72.0;
    let mut width = (width_points * scale).round() as i32;
    let mut height = (height_points * scale).round() as i32;
    if width > limits::MAX_PDF_RENDER_DIMENSION || height > limits::MAX_PDF_RENDER_DIMENSION {
        let shrink = (f64::from(limits::MAX_PDF_RENDER_DIMENSION) / f64::from(width.max(1)))
            .min(f64::from(limits::MAX_PDF_RENDER_DIMENSION) / f64::from(height.max(1)));
        width = ((f64::from(width) * shrink).round() as i32).max(1);
        height = ((f64::from(height) * shrink).round() as i32).max(1);
    }
    if width <= 0 || height <= 0 {
        return Err(render_failed(
            Some(page_number),
            "the page has unusable dimensions",
        ));
    }
    Ok((width, height))
}

/// Convert a BGR pdfium bitmap (row padding allowed) to packed 8-bit grayscale.
///
/// Uses the ITU-R 601-2 luma weights that Python's `PIL.Image.convert("L")` uses,
/// so OCR sees the same luminance the legacy renderer produced.
fn bgr_to_gray(raw: &[u8], width: i32, height: i32, page_number: u32) -> Result<Vec<u8>> {
    let width = usize::try_from(width)
        .map_err(|_| render_failed(Some(page_number), "pdfium returned an invalid bitmap width"))?;
    let height = usize::try_from(height).map_err(|_| {
        render_failed(
            Some(page_number),
            "pdfium returned an invalid bitmap height",
        )
    })?;
    if width == 0 || height == 0 {
        return Err(render_failed(
            Some(page_number),
            "pdfium returned an empty bitmap",
        ));
    }
    let row_bytes = width
        .checked_mul(3)
        .ok_or_else(|| render_failed(Some(page_number), "bitmap dimensions overflow"))?;
    let pixel_count = width
        .checked_mul(height)
        .ok_or_else(|| render_failed(Some(page_number), "bitmap dimensions overflow"))?;
    let stride = raw.len() / height;
    if stride < row_bytes {
        return Err(render_failed(
            Some(page_number),
            "pdfium returned a truncated bitmap buffer",
        ));
    }

    let mut gray = vec![0u8; pixel_count];
    for (row_index, row) in raw.chunks_exact(stride).take(height).enumerate() {
        let Some(pixels) = row.get(..row_bytes) else {
            return Err(render_failed(Some(page_number), "bitmap row is too short"));
        };
        let start = row_index * width;
        let Some(target) = gray.get_mut(start..start + width) else {
            return Err(render_failed(
                Some(page_number),
                "bitmap buffer is too short",
            ));
        };
        for (pixel, target) in pixels.as_chunks::<3>().0.iter().zip(target.iter_mut()) {
            let blue = u32::from(pixel[0]);
            let green = u32::from(pixel[1]);
            let red = u32::from(pixel[2]);
            *target = u8::try_from((red * 299 + green * 587 + blue * 114) / 1000).unwrap_or(255);
        }
    }
    Ok(gray)
}

/// Encode packed 8-bit grayscale pixels as PNG.
fn encode_gray_png(gray: &[u8], width: i32, height: i32, page_number: u32) -> Result<Vec<u8>> {
    let width = u32::try_from(width)
        .map_err(|_| render_failed(Some(page_number), "bitmap width is too large"))?;
    let height = u32::try_from(height)
        .map_err(|_| render_failed(Some(page_number), "bitmap height is too large"))?;
    let expected = usize::try_from(u64::from(width) * u64::from(height))
        .map_err(|_| render_failed(Some(page_number), "bitmap dimensions overflow"))?;
    let Some(pixels) = gray.get(..expected) else {
        return Err(render_failed(
            Some(page_number),
            "bitmap buffer is too short",
        ));
    };
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(pixels, width, height, ExtendedColorType::L8)
        .map_err(|_| render_failed(Some(page_number), "the rendered page could not be encoded"))?;
    Ok(png)
}

/// Map the shared dependency error to the renderer-specific stable code.
fn renderer_unavailable(error: IwError) -> IwError {
    let mut mapped = IwError::new(
        ErrorCode::PdfRendererUnavailable,
        "PDF page rendering requires the pdfium library",
    )
    .with_detail("renderer", PDFIUM_RENDERER_NAME)
    .with_detail("hint", PDFIUM_HINT);
    for key in ["reason", "source"] {
        if let Some(value) = error.details().get(key) {
            mapped = mapped.with_detail(key, value.clone());
        }
    }
    mapped
}

/// Stable `pdf_render_failed` error with a fixed, path-free reason.
fn render_failed(page: Option<u32>, reason: &'static str) -> IwError {
    let mut error = IwError::new(ErrorCode::PdfRenderFailed, "PDF page could not be rendered")
        .with_detail("renderer", PDFIUM_RENDERER_NAME)
        .with_detail("reason", reason);
    if let Some(page) = page {
        error = error.with_detail("page", page);
    }
    error
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const SCANNED: &[u8] = include_bytes!("../tests/fixtures/pdf/zh-scanned-1p.pdf");
    const TEXT: &[u8] = include_bytes!("../tests/fixtures/pdf/zh-text-25p.pdf");

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert!(
            bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "rendered page must be a PNG"
        );
        let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        (width, height)
    }

    #[test]
    fn discovery_finds_a_real_library_and_reports_its_category() {
        let library = PdfiumLibrary::discover();
        let source = library
            .source()
            .expect("a real pdfium.dll must be discoverable for the PDF tests");
        println!("pdfium library source category: {source}");
        assert!(matches!(
            source,
            PdfiumLibrarySource::Environment
                | PdfiumLibrarySource::ApplicationDirectory
                | PdfiumLibrarySource::Spike
                | PdfiumLibrarySource::PythonVenv
        ));
        library.ensure_ready().expect("pdfium must load");
        library
            .ensure_ready()
            .expect("repeated ensure_ready must reuse the bound library");
    }

    #[test]
    fn pdfium_bindings_are_initialized_exactly_once_per_process() {
        PdfiumLibrary::discover()
            .ensure_ready()
            .expect("real pdfium must load");
        // A second bind is rejected by `pdfium-render` before the DLL is even
        // touched; this is the regression guard for the global `OnceLock`.
        let result = Pdfium::bind_to_library(Path::new("this-pdfium-does-not-exist.dll"));
        let error = match result {
            Ok(_) => panic!("a second bind must be rejected"),
            Err(error) => error,
        };
        assert!(matches!(
            error,
            PdfiumError::PdfiumLibraryBindingsAlreadyInitialized
        ));
    }

    #[test]
    fn missing_explicit_library_is_unavailable_without_leaking_the_path() {
        let library = PdfiumLibrary::with_path("target/pdfium-missing-for-test.dll");
        assert!(!library.available());
        assert_eq!(library.source(), Some(PdfiumLibrarySource::Explicit));
        assert_eq!(library.unavailable_reason(), Some(REASON_FILE_MISSING));

        let error = library.ensure_ready().expect_err("missing library");
        assert_eq!(error.code(), ErrorCode::ParserDependencyMissing);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("pdfium-missing-for-test"));
        assert!(!rendered.contains("target/"));
        assert!(!rendered.contains("target\\"));
    }

    #[test]
    fn renderer_renders_real_pages_to_in_memory_png() {
        let renderer = PdfiumRenderer::new();
        assert!(renderer.available());

        let rendered = renderer
            .render(SCANNED, &[1])
            .expect("real page rendering must succeed");
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].page_number(), 1);
        assert_eq!(rendered[0].mime_type(), "image/png");
        let (width, height) = png_dimensions(rendered[0].image_bytes());
        assert!(
            (1238..=1242).contains(&width) && (1752..=1756).contains(&height),
            "A4 at 150 dpi expected about 1240x1754, got {width}x{height}"
        );
        assert!(
            rendered[0].image_bytes().len() > 20_000,
            "a scanned page must not encode to an essentially blank image"
        );

        let rendered = renderer
            .render(TEXT, &[2, 1])
            .expect("real text-page rendering must succeed");
        assert_eq!(rendered.len(), 2);
        assert_eq!(
            rendered
                .iter()
                .map(RenderedPage::page_number)
                .collect::<Vec<_>>(),
            vec![2, 1],
            "the renderer must preserve the requested page order"
        );
        for page in &rendered {
            let (width, height) = png_dimensions(page.image_bytes());
            assert!(width >= 1200 && height >= 1700);
            assert!(!page.image_bytes().is_empty());
        }
    }

    #[test]
    fn renderer_returns_no_pages_for_an_empty_request_and_rejects_bad_numbers() {
        let renderer = PdfiumRenderer::new();
        assert!(renderer
            .render(TEXT, &[])
            .expect("empty request")
            .is_empty());

        for page in [0u32, 2] {
            let error = renderer
                .render(SCANNED, &[page])
                .expect_err("out-of-range page must fail");
            assert_eq!(error.code(), ErrorCode::PdfRenderFailed);
            assert_eq!(error.details()["page"], page);
            assert!(error.details()["reason"].is_string());
        }
    }

    #[test]
    fn unavailable_renderer_reports_the_stable_renderer_code() {
        let renderer = PdfiumRenderer::with_library(PdfiumLibrary::with_path(
            "target/pdfium-missing-for-test.dll",
        ));
        assert!(!renderer.available());
        let error = renderer
            .render(SCANNED, &[1])
            .expect_err("unavailable renderer must fail");
        assert_eq!(error.code(), ErrorCode::PdfRendererUnavailable);
        assert_eq!(error.details()["renderer"], PDFIUM_RENDERER_NAME);
        let rendered = format!("{error} {error:?}");
        assert!(!rendered.contains("pdfium-missing-for-test"));
    }

    #[test]
    fn renderer_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<PdfiumRenderer>();
        assert_send_sync::<PdfiumLibrary>();
    }
}
