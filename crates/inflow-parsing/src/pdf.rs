//! PDF text-layer extraction with an OCR fallback for scanned documents.
//!
//! The embedded text layer is always preferred. Text is read page by page from
//! the process-wide pdfium library ([`crate::pdf_render::PdfiumLibrary`]); a page
//! that cannot be read is counted as empty instead of discarding every other
//! page. When no page carries text, the parser checks, in order, whether an OCR
//! engine is available, whether a PDF renderer is available, renders at most
//! [`limits::MAX_OCR_PAGES`] pages through an injected [`PdfRenderer`] and runs
//! the injected [`OcrEngine`] over the in-memory page images. Rendered pages are
//! ordered by page number before OCR so the aggregated text keeps document order.
//!
//! Stable failures:
//!
//! * encrypted with an unusable empty password → `pdf_encrypted`;
//! * damaged document → `invalid_pdf`;
//! * no text layer and no OCR engine → `pdf_no_text` / `reason=no_ocr_engine`;
//! * no text layer and no renderer → `pdf_no_text` / `reason=no_pdf_renderer`;
//! * renderer produced no pages → `pdf_no_text` / `reason=no_rendered_pages`;
//! * OCR found no text on any rendered page → `pdf_no_text` / `reason=ocr_no_text`.
//!
//! Empty text is never reported as a successful parse. `builtin.pdf/2`
//! capabilities, title/metadata/warning shapes and the 500-page text limit mirror
//! `src/infoworld/parsing/pdf_parser.py`; the one deliberate difference is that
//! pdfium's CRLF line endings are normalised to LF so canonical text matches the
//! legacy pypdf baseline (S1 measured identical non-whitespace characters).

use std::fmt::{self, Formatter};
use std::sync::Arc;

use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use pdfium_render::prelude::{
    PdfDocumentMetadataTagType, Pdfium, PdfiumError, PdfiumInternalError,
};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::engines::{OcrEngine, PdfRenderer, RenderedPage};
use crate::ocr::engine_hint;
use crate::pdf_render::{describe_pdfium_error, PdfiumLibrary, PDFIUM_HINT};
use crate::text::clamp_text;

/// Stable parser id of the PDF plugin.
pub const PDF_PARSER_ID: &str = "builtin.pdf";
/// Stable parser version of the PDF plugin.
pub const PDF_PARSER_VERSION: &str = "2";

const PDF_MIME_TYPES: [&str; 1] = ["application/pdf"];
const PDF_EXTENSIONS: [&str; 1] = [".pdf"];
const PDF_PRIORITY: i32 = 30;

/// Raw text-layer extraction of one PDF.
struct TextLayer {
    page_count: usize,
    /// Trimmed, non-empty page texts in document order.
    pages: Vec<String>,
    empty_pages: usize,
    title: Option<String>,
}

/// PDF parser backed by pdfium text extraction plus injected OCR and rendering.
#[derive(Clone)]
pub struct PdfParser {
    ocr: Arc<dyn OcrEngine>,
    renderer: Arc<dyn PdfRenderer>,
    library: PdfiumLibrary,
    capabilities: ParserCapabilities,
}

impl fmt::Debug for PdfParser {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PdfParser")
            .field("id", &PDF_PARSER_ID)
            .field("version", &PDF_PARSER_VERSION)
            .field("ocr_engine", &self.ocr.name())
            .field("renderer", &self.renderer.name())
            .field("pdfium_available", &self.library.available())
            .finish()
    }
}

impl PdfParser {
    /// Build the parser with the default pdfium discovery.
    ///
    /// # Errors
    ///
    /// `validation_error` when the injected engine or renderer has a blank name.
    pub fn try_new(ocr: Arc<dyn OcrEngine>, renderer: Arc<dyn PdfRenderer>) -> Result<Self> {
        Self::with_library(ocr, renderer, PdfiumLibrary::discover())
    }

    /// Build the parser with an explicitly resolved pdfium library.
    ///
    /// Production assembly passes the packaged resource path through
    /// [`PdfiumLibrary::with_path`] so the parser and renderer share one bind.
    ///
    /// # Errors
    ///
    /// `validation_error` when the injected engine or renderer has a blank name.
    pub fn with_library(
        ocr: Arc<dyn OcrEngine>,
        renderer: Arc<dyn PdfRenderer>,
        library: PdfiumLibrary,
    ) -> Result<Self> {
        if ocr.name().trim().is_empty() {
            return Err(IwError::validation(
                "ocr_engine",
                "OCR engine name must be non-empty text",
            ));
        }
        if renderer.name().trim().is_empty() {
            return Err(IwError::validation(
                "pdf_renderer",
                "PDF renderer name must be non-empty text",
            ));
        }
        Ok(Self {
            ocr,
            renderer,
            library,
            capabilities: ParserCapabilities::new(PDF_PRIORITY)
                .with_mime_types(PDF_MIME_TYPES)?
                .with_extensions(PDF_EXTENSIONS)?,
        })
    }

    /// The injected OCR engine, for settings/status diagnostics.
    #[must_use]
    pub fn ocr_engine(&self) -> &dyn OcrEngine {
        self.ocr.as_ref()
    }

    /// The injected renderer, for settings/status diagnostics.
    #[must_use]
    pub fn renderer(&self) -> &dyn PdfRenderer {
        self.renderer.as_ref()
    }

    /// The shared pdfium library handle.
    #[must_use]
    pub fn library(&self) -> &PdfiumLibrary {
        &self.library
    }

    /// OCR the bounded pages of a document whose text layer is completely empty.
    ///
    /// Returns `(text, rendered_pages, warnings)`.
    fn ocr_scanned_pages(
        &self,
        input: &ParseInput,
        page_count: usize,
    ) -> Result<(String, usize, Vec<String>)> {
        let engine = self.ocr.as_ref();
        if !engine.available() {
            return Err(IwError::new(
                ErrorCode::PdfNoText,
                "PDF has no text layer and no OCR engine is available",
            )
            .with_detail("ocr_available", false)
            .with_detail("reason", "no_ocr_engine")
            .with_detail("hint", engine_hint(engine)));
        }
        if !self.renderer.available() {
            return Err(IwError::new(
                ErrorCode::PdfNoText,
                "PDF has no text layer and the PDF renderer is unavailable",
            )
            .with_detail("ocr_available", true)
            .with_detail("reason", "no_pdf_renderer")
            .with_detail("hint", PDFIUM_HINT));
        }

        let page_limit = page_count.min(limits::MAX_OCR_PAGES);
        // Bounded by MAX_OCR_PAGES (20), so the u32 conversion cannot truncate.
        let requested: Vec<u32> = (1..=page_limit as u32).collect();
        let mut images = self.renderer.render(input.data(), &requested)?;
        if images.is_empty() {
            return Err(IwError::new(
                ErrorCode::PdfNoText,
                "PDF pages could not be rendered for OCR",
            )
            .with_detail("ocr_available", true)
            .with_detail("reason", "no_rendered_pages"));
        }
        // Page order is part of the contract even if a renderer returns its
        // results out of order.
        images.sort_by_key(RenderedPage::page_number);

        let mut texts = Vec::new();
        for image in &images {
            match engine.recognize(image.image_bytes(), image.mime_type()) {
                Ok(text) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        texts.push(text.to_owned());
                    }
                }
                // One page without readable text must not discard the others.
                Err(error) if error.code() == ErrorCode::OcrNoText => continue,
                Err(error) => return Err(error),
            }
        }
        if texts.is_empty() {
            return Err(IwError::new(
                ErrorCode::PdfNoText,
                "OCR found no readable text in the scanned PDF",
            )
            .with_detail("ocr_available", true)
            .with_detail("reason", "ocr_no_text")
            .with_detail("pages_ocr", images.len()));
        }

        let rendered_pages = images.len();
        let warnings = vec![format!(
            "{rendered_pages} scanned page(s) were processed with {} OCR; \
             verify important details against the original",
            engine.name()
        )];
        Ok((texts.join("\n\n"), rendered_pages, warnings))
    }
}

impl Parser for PdfParser {
    fn id(&self) -> &str {
        PDF_PARSER_ID
    }

    fn version(&self) -> &str {
        PDF_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let layer = extract_text_layer(&self.library, input.data())?;
        let page_count = layer.page_count;
        let text_pages = layer.pages.len();
        let mut warnings = Vec::new();
        if page_count > limits::MAX_PDF_PAGES {
            warnings.push(format!(
                "only the first {} of {page_count} pages were extracted",
                limits::MAX_PDF_PAGES
            ));
        }

        let (text, ocr_pages) = if layer.pages.is_empty() {
            let (text, ocr_pages, ocr_warnings) = self.ocr_scanned_pages(input, page_count)?;
            warnings.extend(ocr_warnings);
            (text, ocr_pages)
        } else {
            if layer.empty_pages > 0 {
                warnings.push(format!(
                    "{} page(s) contained no extractable text",
                    layer.empty_pages
                ));
            }
            (layer.pages.join("\n\n"), 0)
        };

        let (text, warnings) = clamp_text(&text, warnings);
        let pages_extracted = if ocr_pages > 0 { ocr_pages } else { text_pages };

        let mut metadata = JsonMap::new();
        metadata.insert("page_count".to_owned(), Value::from(page_count));
        metadata.insert("pages_extracted".to_owned(), Value::from(pages_extracted));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        if ocr_pages > 0 {
            metadata.insert("ocr".to_owned(), Value::Bool(true));
            metadata.insert("ocr_engine".to_owned(), Value::from(self.ocr.name()));
            metadata.insert("pages_ocr".to_owned(), Value::from(ocr_pages));
        }

        Ok(
            ParsedDocument::new(text, PDF_PARSER_ID, PDF_PARSER_VERSION)?
                .with_title(layer.title.as_deref())
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_source_locator(input.source_locator()),
        )
    }
}

/// Load the document once and extract the bounded text layer plus its title.
fn extract_text_layer(library: &PdfiumLibrary, data: &[u8]) -> Result<TextLayer> {
    library.with_pdfium(|pdfium: &Pdfium| -> Result<TextLayer> {
        // An empty password matches the legacy `reader.decrypt("")` probe: owner-only
        // encrypted documents stay readable, user-password documents fail as
        // `pdf_encrypted`.
        let document = pdfium
            .load_pdf_from_byte_slice(data, Some(""))
            .map_err(map_document_error)?;
        let page_count = usize::try_from(document.pages().len().max(0)).unwrap_or(0);
        let extracted_pages = page_count.min(limits::MAX_PDF_PAGES);

        let mut pages = Vec::new();
        let mut empty_pages = 0usize;
        for index in 0..extracted_pages {
            // A page-level failure or an empty page counts as one empty page and
            // must not drop the remaining pages.
            let text = document
                .pages()
                .get(index as i32)
                .and_then(|page| page.text().map(|text| text.all()))
                .map(|text| clean_page_text(&text))
                .unwrap_or_default();
            if text.is_empty() {
                empty_pages += 1;
            } else {
                pages.push(text);
            }
        }

        let title = document
            .metadata()
            .get(PdfDocumentMetadataTagType::Title)
            .and_then(|tag| clean_pdf_title(tag.value()));

        Ok(TextLayer {
            page_count,
            pages,
            empty_pages,
            title,
        })
    })?
}

/// Normalise pdfium's CRLF page text to LF and strip page-edge whitespace.
fn clean_page_text(raw: &str) -> String {
    raw.replace("\r\n", "\n").trim().to_owned()
}

/// Collapse metadata whitespace and bound the title like the legacy helper.
fn clean_pdf_title(raw: &str) -> Option<String> {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    Some(
        collapsed
            .chars()
            .take(limits::MAX_TITLE_LENGTH)
            .collect::<String>(),
    )
}

/// Map a document-open failure to the stable PDF errors without echoing paths.
fn map_document_error(error: PdfiumError) -> IwError {
    match &error {
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError) => {
            IwError::new(ErrorCode::PdfEncrypted, "PDF is password protected")
        }
        _ => IwError::new(ErrorCode::InvalidPdf, "PDF cannot be parsed")
            .with_detail("reason", describe_pdfium_error(&error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_text_normalises_crlf_and_trims_edges() {
        assert_eq!(clean_page_text("  第一行\r\n第二行  "), "第一行\n第二行");
        assert_eq!(clean_page_text("\r\n\r\n"), "");
    }

    #[test]
    fn titles_collapse_whitespace_and_are_bounded() {
        assert_eq!(clean_pdf_title("  "), None);
        assert_eq!(
            clean_pdf_title("  inflow \t PDF \r\n title ").as_deref(),
            Some("inflow PDF title")
        );
        let long = format!("  {}  尾  ", "标".repeat(limits::MAX_TITLE_LENGTH + 50));
        let cleaned = clean_pdf_title(&long).expect("non-empty title");
        assert_eq!(cleaned.chars().count(), limits::MAX_TITLE_LENGTH);
        assert!(!cleaned.contains("  "));
    }
}
