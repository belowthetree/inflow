//! Injectable OCR, PDF rendering and transcription boundaries.
//!
//! External programs and native APIs stay behind these traits so format parsers
//! can be tested deterministically without silently claiming unavailable native
//! capabilities. Implementations must return stable `IwError` codes and must not
//! include absolute paths, command secrets or untrusted stderr verbatim.

use std::time::Duration;

use inflow_domain::models::JsonMap;
use inflow_domain::validate::normalize_mime_type;
use inflow_domain::{limits, IwError, Result};

use crate::contracts::ParseInput;
use crate::model3d::scene::ModelScene;

/// OCR over an in-memory encoded image.
pub trait OcrEngine: Send + Sync {
    fn name(&self) -> &str;
    fn available(&self) -> bool;
    fn recognize(&self, image_bytes: &[u8], mime_type: &str) -> Result<String>;
}

/// One rendered PDF page, ready to pass directly to [`OcrEngine`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPage {
    page_number: u32,
    image_bytes: Vec<u8>,
    mime_type: String,
}

impl RenderedPage {
    /// Build a one-based page with an encoded in-memory image.
    pub fn new(page_number: u32, image_bytes: impl Into<Vec<u8>>, mime_type: &str) -> Result<Self> {
        if page_number == 0 {
            return Err(IwError::validation(
                "page_number",
                "page_number is one-based and must be positive",
            ));
        }
        let image_bytes = image_bytes.into();
        if image_bytes.is_empty() {
            return Err(IwError::new(
                inflow_domain::ErrorCode::PdfRenderFailed,
                "rendered page contains no image bytes",
            )
            .with_detail("page", page_number));
        }
        let mime_type = normalize_mime_type(Some(mime_type), "image/png")?;
        if !mime_type.starts_with("image/") {
            return Err(IwError::validation(
                "mime_type",
                "rendered pages must use an image MIME type",
            ));
        }
        Ok(Self {
            page_number,
            image_bytes,
            mime_type,
        })
    }

    #[must_use]
    pub fn page_number(&self) -> u32 {
        self.page_number
    }

    #[must_use]
    pub fn image_bytes(&self) -> &[u8] {
        &self.image_bytes
    }

    #[must_use]
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }
}

/// Render selected one-based PDF pages without writing intermediate images.
pub trait PdfRenderer: Send + Sync {
    fn name(&self) -> &str;
    fn available(&self) -> bool;
    fn render(&self, pdf_bytes: &[u8], pages: &[u32]) -> Result<Vec<RenderedPage>>;
}

/// Borrowed media bytes and normalized provenance for a transcription engine.
#[derive(Debug, Clone, Copy)]
pub struct TranscribeInput<'a> {
    pub data: &'a [u8],
    pub mime_type: &'a str,
    pub original_name: &'a str,
}

/// Speech-to-text over local media. Only whisper-cli is built in during M3.
pub trait Transcriber: Send + Sync {
    fn name(&self) -> &str;
    fn available(&self) -> bool;
    fn transcribe(&self, input: TranscribeInput<'_>) -> Result<String>;
}

/// Configuration for rendering visual snapshots of a parsed 3D model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRenderOptions {
    pub width: u32,
    pub height: u32,
    pub supersample: u8,
    pub generate_contact_sheet: bool,
    pub max_triangles: usize,
    pub timeout: Duration,
}

impl Default for SnapshotRenderOptions {
    fn default() -> Self {
        Self {
            width: limits::DEFAULT_MODEL_SNAPSHOT_EDGE,
            height: limits::DEFAULT_MODEL_SNAPSHOT_EDGE,
            supersample: 2,
            generate_contact_sheet: false,
            max_triangles: limits::MAX_MODEL_RENDER_TRIANGLES,
            timeout: Duration::from_secs(limits::DEFAULT_MODEL_RENDER_TIMEOUT_SECONDS),
        }
    }
}

/// One rendered image snapshot returned by a [`ModelSnapshotRenderer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedSnapshot {
    pub role: String,
    pub kind: String,
    pub image_bytes: Vec<u8>,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub metadata: JsonMap,
}

/// Offscreen 3D model snapshot rendering boundary.
///
/// Built-in [`crate::model3d::software_renderer::SoftwareModelRenderer`] renders
/// directly from [`ModelScene`] with zero GPU/CLI dependencies; future external
/// engines (e.g. `f3d` / `blender`) can implement this same trait and inspect
/// `raw_input`.
pub trait ModelSnapshotRenderer: Send + Sync {
    fn name(&self) -> &str;
    fn available(&self) -> bool;
    fn render_snapshots(
        &self,
        scene: &ModelScene,
        raw_input: Option<&ParseInput>,
        options: &SnapshotRenderOptions,
    ) -> Result<Vec<RenderedSnapshot>>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rendered_page_is_one_based_encoded_image() {
        let page = RenderedPage::new(1, [1, 2, 3], "image/jpeg")
            .unwrap_or_else(|error| panic!("valid page failed: {error}"));
        assert_eq!(page.page_number(), 1);
        assert_eq!(page.image_bytes(), [1, 2, 3]);
        assert_eq!(page.mime_type(), "image/jpeg");
        assert!(RenderedPage::new(0, [1], "image/png").is_err());
        assert!(RenderedPage::new(1, [], "image/png").is_err());
        assert!(RenderedPage::new(1, [1], "text/plain").is_err());
    }
}
