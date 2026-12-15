//! macOS built-in OCR via Apple's Vision framework (`VNRecognizeTextRequest`).
//!
//! Uses `objc2-vision` directly inside an Objective-C `@autoreleasepool` on
//! macOS 14+ without spawning external processes or requiring language-pack
//! downloads. Off macOS, [`AppleVisionOcrEngine`] compiles cleanly and
//! honestly reports `ocr_unavailable`.

use inflow_domain::Result;

use crate::engines::OcrEngine;

/// Engine name reported by [`AppleVisionOcrEngine`].
pub const APPLE_VISION_OCR_NAME: &str = "apple-vision";
/// Actionable hint when Apple Vision OCR is requested on a non-macOS host.
pub const APPLE_VISION_OCR_HINT: &str = "Apple Vision OCR is only available on macOS 14+";
const DEFAULT_RECOGNITION_LANGUAGES: [&str; 3] = ["zh-Hans", "zh-Hant", "en-US"];

/// Native macOS OCR adapter backed by `VNRecognizeTextRequest`.
#[derive(Debug, Clone)]
pub struct AppleVisionOcrEngine {
    recognition_languages: Vec<String>,
}

impl Default for AppleVisionOcrEngine {
    fn default() -> Self {
        Self::new(None)
    }
}

impl AppleVisionOcrEngine {
    /// Build an Apple Vision OCR engine with an optional comma/semicolon-separated
    /// language list (falling back to Simplified/Traditional Chinese + English).
    #[must_use]
    pub fn new(languages: Option<&str>) -> Self {
        let parsed: Vec<String> = languages
            .map(|raw| {
                raw.split([',', ';'])
                    .map(str::trim)
                    .filter(|lang| !lang.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let recognition_languages = if parsed.is_empty() {
            DEFAULT_RECOGNITION_LANGUAGES
                .iter()
                .map(|lang| (*lang).to_owned())
                .collect()
        } else {
            parsed
        };
        Self {
            recognition_languages,
        }
    }

    /// Configured recognition language preference order.
    #[must_use]
    pub fn recognition_languages(&self) -> &[String] {
        &self.recognition_languages
    }

    /// Actionable availability hint for diagnostics.
    #[must_use]
    pub fn install_hint(&self) -> &'static str {
        APPLE_VISION_OCR_HINT
    }
}

impl OcrEngine for AppleVisionOcrEngine {
    fn name(&self) -> &str {
        APPLE_VISION_OCR_NAME
    }

    fn available(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn recognize(&self, image_bytes: &[u8], _mime_type: &str) -> Result<String> {
        #[cfg(not(target_os = "macos"))]
        {
            use inflow_domain::{ErrorCode, IwError};

            let _ = image_bytes;
            Err(IwError::new(
                ErrorCode::OcrUnavailable,
                "Apple Vision OCR is only available on macOS",
            )
            .with_detail("engine", APPLE_VISION_OCR_NAME)
            .with_detail("hint", APPLE_VISION_OCR_HINT))
        }

        #[cfg(target_os = "macos")]
        {
            imp::recognize(&self.recognition_languages, image_bytes)
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use inflow_domain::{redact_sensitive, ErrorCode, IwError, Result};
    use objc2::rc::autoreleasepool;
    use objc2::runtime::AnyObject;
    use objc2::AnyThread;
    use objc2_foundation::{NSArray, NSData, NSDictionary, NSString};
    use objc2_vision::{
        VNImageOption, VNImageRequestHandler, VNRecognizeTextRequest, VNRequest,
        VNRequestTextRecognitionLevel,
    };

    use super::APPLE_VISION_OCR_NAME;
    use crate::windows_ocr::clean_ocr_text;

    pub(super) fn recognize(languages: &[String], image_bytes: &[u8]) -> Result<String> {
        if image_bytes.is_empty() {
            return Err(no_text("image is empty"));
        }

        autoreleasepool(|_| {
            let data = NSData::with_bytes(image_bytes);
            let options = NSDictionary::<VNImageOption, AnyObject>::new();
            let handler = VNImageRequestHandler::initWithData_options(
                VNImageRequestHandler::alloc(),
                &data,
                &options,
            );

            let request = VNRecognizeTextRequest::new();
            request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
            request.setUsesLanguageCorrection(true);
            request.setAutomaticallyDetectsLanguage(true);

            let ns_lang_storage: Vec<_> = languages
                .iter()
                .map(|lang| NSString::from_str(lang))
                .collect();
            let ns_lang_refs: Vec<&NSString> = ns_lang_storage.iter().map(|s| &**s).collect();
            let ns_langs = NSArray::from_slice(&ns_lang_refs);
            request.setRecognitionLanguages(&ns_langs);

            let base_req: &VNRequest = request.as_ref();
            let requests = NSArray::from_slice(&[base_req]);
            if let Err(error) = handler.performRequests_error(&requests) {
                let reason = redact_sensitive(&error.localizedDescription().to_string(), 300);
                return Err(
                    IwError::new(ErrorCode::OcrFailed, "Apple Vision OCR failed")
                        .with_detail("engine", APPLE_VISION_OCR_NAME)
                        .with_detail("reason", reason),
                );
            }

            let mut raw_lines = Vec::new();
            if let Some(observations) = request.results() {
                for observation in observations.iter() {
                    if let Some(candidate) = observation.topCandidates(1).firstObject() {
                        let line = candidate.string().to_string();
                        if !line.trim().is_empty() {
                            raw_lines.push(line);
                        }
                    }
                }
            }

            let cleaned = clean_ocr_text(&raw_lines.join("\n"));
            if cleaned.is_empty() {
                return Err(no_text("Apple Vision OCR found no readable text"));
            }
            Ok(cleaned)
        })
    }

    fn no_text(reason: &str) -> IwError {
        IwError::new(
            ErrorCode::OcrNoText,
            "Apple Vision OCR found no readable text",
        )
        .with_detail("engine", APPLE_VISION_OCR_NAME)
        .with_detail("reason", reason)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_and_custom_languages_are_parsed_cleanly() {
        let default_engine = AppleVisionOcrEngine::default();
        assert_eq!(default_engine.name(), APPLE_VISION_OCR_NAME);
        assert_eq!(default_engine.available(), cfg!(target_os = "macos"));
        assert_eq!(
            default_engine.recognition_languages(),
            ["zh-Hans", "zh-Hant", "en-US"]
        );

        let custom = AppleVisionOcrEngine::new(Some(" en-US , zh-Hans ; ja-JP "));
        assert_eq!(
            custom.recognition_languages(),
            ["en-US", "zh-Hans", "ja-JP"]
        );

        let blank = AppleVisionOcrEngine::new(Some(" , ; "));
        assert_eq!(
            blank.recognition_languages(),
            ["zh-Hans", "zh-Hant", "en-US"]
        );
    }
}
