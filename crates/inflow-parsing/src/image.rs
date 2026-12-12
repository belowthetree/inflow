//! Image OCR parser: image bytes in, canonical text out.
//!
//! Capability matching, byte limits and output limits stay in the registry; OCR
//! mechanics stay behind [`OcrEngine`]. When no engine is available the parser
//! fails with `image_ocr_unavailable` and an actionable hint, while the original
//! image remains untouched.

use std::sync::Arc;

use inflow_domain::models::JsonMap;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, Parser, ParserCapabilities};
use crate::engines::OcrEngine;
use crate::ocr::engine_hint;
use crate::text::clamp_text;

/// Stable parser id of the image OCR plugin.
pub const IMAGE_OCR_PARSER_ID: &str = "builtin.image_ocr";
/// Stable parser version of the image OCR plugin.
pub const IMAGE_OCR_PARSER_VERSION: &str = "1";

const IMAGE_MIME_PREFIXES: [&str; 1] = ["image/"];
const IMAGE_EXTENSIONS: [&str; 8] = [
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff",
];
const IMAGE_OCR_PRIORITY: i32 = 20;

/// Image parser backed by an injected OCR engine (`builtin.image_ocr`).
#[derive(Clone)]
pub struct ImageOcrParser {
    engine: Arc<dyn OcrEngine>,
    capabilities: ParserCapabilities,
}

impl ImageOcrParser {
    /// Build the parser with its frozen id, version and capabilities.
    ///
    /// # Errors
    ///
    /// `validation_error` when the injected engine has a blank name.
    pub fn try_new(engine: Arc<dyn OcrEngine>) -> Result<Self> {
        if engine.name().trim().is_empty() {
            return Err(IwError::validation(
                "ocr_engine",
                "OCR engine name must be non-empty text",
            ));
        }
        Ok(Self {
            engine,
            capabilities: ParserCapabilities::new(IMAGE_OCR_PRIORITY)
                .with_mime_prefixes(IMAGE_MIME_PREFIXES)?
                .with_extensions(IMAGE_EXTENSIONS)?,
        })
    }

    /// The injected engine, mainly for settings/status diagnostics.
    #[must_use]
    pub fn engine(&self) -> &dyn OcrEngine {
        self.engine.as_ref()
    }
}

impl Parser for ImageOcrParser {
    fn id(&self) -> &str {
        IMAGE_OCR_PARSER_ID
    }

    fn version(&self) -> &str {
        IMAGE_OCR_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let engine = self.engine.as_ref();
        if !engine.available() {
            return Err(image_unavailable(engine));
        }
        let text = match engine.recognize(input.data(), input.mime_type()) {
            Ok(text) => text,
            Err(error) if error.code() == ErrorCode::OcrUnavailable => {
                return Err(map_unavailable(engine, &error));
            }
            Err(error) => return Err(error),
        };
        if text.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::OcrNoText,
                "OCR found no readable text in the image",
            )
            .with_detail("engine", engine.name()));
        }

        let warnings = vec![
            format!("text extracted by {} OCR", engine.name()),
            "OCR may misrecognise characters; the original image is retained".to_owned(),
        ];
        let (text, warnings) = clamp_text(&text, warnings);

        let mut metadata = JsonMap::new();
        metadata.insert("ocr".to_owned(), Value::Bool(true));
        metadata.insert("ocr_engine".to_owned(), Value::from(engine.name()));
        metadata.insert(
            "mime_type".to_owned(),
            Value::from(input.mime_type().to_owned()),
        );
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));

        Ok(
            ParsedDocument::new(text, IMAGE_OCR_PARSER_ID, IMAGE_OCR_PARSER_VERSION)?
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_source_locator(input.source_locator()),
        )
    }
}

fn image_unavailable(engine: &dyn OcrEngine) -> IwError {
    IwError::new(
        ErrorCode::ImageOcrUnavailable,
        "image OCR needs an available OCR engine",
    )
    .with_detail("engine", engine.name())
    .with_detail("hint", engine_hint(engine))
}

fn map_unavailable(engine: &dyn OcrEngine, error: &IwError) -> IwError {
    let hint = error
        .details()
        .get("hint")
        .and_then(|value| value.as_str())
        .unwrap_or_else(|| engine_hint(engine));
    IwError::new(ErrorCode::ImageOcrUnavailable, error.message())
        .with_detail("engine", engine.name())
        .with_detail("hint", hint)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use inflow_domain::{ErrorCode, IwError, Result};

    use super::*;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";

    struct FakeEngine {
        name: &'static str,
        available: bool,
        reply: Result<String>,
    }

    impl OcrEngine for FakeEngine {
        fn name(&self) -> &str {
            self.name
        }

        fn available(&self) -> bool {
            self.available
        }

        fn recognize(&self, _image_bytes: &[u8], _mime_type: &str) -> Result<String> {
            match &self.reply {
                Ok(text) => Ok(text.clone()),
                Err(error) => Err(error.clone()),
            }
        }
    }

    fn build_parser(engine: FakeEngine) -> ImageOcrParser {
        ImageOcrParser::try_new(Arc::new(engine)).expect("valid parser")
    }

    #[test]
    fn parser_has_the_frozen_identity_and_capabilities() {
        let parser = build_parser(FakeEngine {
            name: "fake",
            available: true,
            reply: Ok(String::new()),
        });
        assert_eq!(parser.id(), "builtin.image_ocr");
        assert_eq!(parser.version(), "1");
        assert_eq!(parser.capabilities().priority(), 20);
        for (mime, name) in [
            ("image/png", "scan.bin"),
            ("application/octet-stream", "scan.png"),
        ] {
            let input = ParseInput::new(ITEM, b"image".to_vec(), mime, name).expect("valid input");
            assert!(parser.capabilities().matches(&input));
        }
    }

    #[test]
    fn unavailable_engine_maps_to_image_ocr_unavailable_with_hint() {
        let parser = build_parser(FakeEngine {
            name: "fake",
            available: false,
            reply: Ok("unused".to_owned()),
        });
        let input =
            ParseInput::new(ITEM, b"image".to_vec(), "image/png", "scan.png").expect("valid input");
        let error = parser.parse(&input).expect_err("unavailable");
        assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
        assert_eq!(error.details()["engine"], "fake");
        assert!(error.details()["hint"]
            .as_str()
            .is_some_and(|hint| !hint.is_empty()));
    }

    #[test]
    fn engine_unavailable_error_is_mapped_and_other_errors_pass_through() {
        let parser = build_parser(FakeEngine {
            name: "fake",
            available: true,
            reply: Err(IwError::new(ErrorCode::OcrUnavailable, "no engine")
                .with_detail("hint", "install one")),
        });
        let input =
            ParseInput::new(ITEM, b"image".to_vec(), "image/png", "scan.png").expect("valid input");
        let error = parser.parse(&input).expect_err("mapped");
        assert_eq!(error.code(), ErrorCode::ImageOcrUnavailable);
        assert_eq!(error.details()["hint"], "install one");

        let parser = build_parser(FakeEngine {
            name: "fake",
            available: true,
            reply: Err(IwError::new(ErrorCode::OcrFailed, "engine failed")),
        });
        let error = parser.parse(&input).expect_err("passes through");
        assert_eq!(error.code(), ErrorCode::OcrFailed);
    }

    #[test]
    fn empty_engine_text_is_not_a_success() {
        let parser = build_parser(FakeEngine {
            name: "fake",
            available: true,
            reply: Ok("   ".to_owned()),
        });
        let input =
            ParseInput::new(ITEM, b"image".to_vec(), "image/png", "scan.png").expect("valid input");
        let error = parser.parse(&input).expect_err("empty text");
        assert_eq!(error.code(), ErrorCode::OcrNoText);
    }
}
