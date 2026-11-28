//! M0.5 / S2 spike: WinRT `Windows.Media.Ocr` from the `windows` crate.
//!
//! This crate is a throwaway technical-validation project, not production code.
//! Its job is to answer three questions for `docs/rust-core-rewrite-plan.md`
//! §8 M0.5:
//!
//! 1. Can the `windows` crate drive `Windows.Media.Ocr` on a Chinese image?
//! 2. Which OCR recognizer languages does this machine expose, and is a Chinese
//!    engine among them?
//! 3. Is it safe to call from a background thread, and what initialisation does
//!    each thread need?
//!
//! The shape mirrors the production seam from §4.3: an [`OcrEngine`] trait with a
//! Windows implementation behind `cfg`, so call sites never mention `windows`.
//! Errors carry the same stable codes the Python core already emits
//! (`ocr_unavailable` / `ocr_failed` / `ocr_no_text`), so a port can keep the
//! existing error contract unchanged.
//!
//! Everything WinRT lives in the private `imp` module; the public API is plain
//! Rust so the tests read like the production call sites.

use std::fmt;
use std::path::Path;

/// Stable error code: no OCR engine / language pack is available.
pub const CODE_UNAVAILABLE: &str = "ocr_unavailable";
/// Stable error code: the engine was available but the call failed.
pub const CODE_FAILED: &str = "ocr_failed";
/// Stable error code: the engine ran and found no readable text.
pub const CODE_NO_TEXT: &str = "ocr_no_text";

/// Error surface, deliberately aligned with `src/infoworld/parsing/ocr.py`.
///
/// Mapping suggestion for the Rust port (see README):
///
/// | WinRT outcome                       | Python code       | Rust variant              |
/// | ----------------------------------- | ----------------- | ------------------------- |
/// | no recognizer for the user profile  | `ocr_unavailable` | [`OcrError::Unavailable`] |
/// | language tag not installed          | `ocr_unavailable` | [`OcrError::Unavailable`] |
/// | `Language::CreateLanguage` rejects  | `ocr_unavailable` | [`OcrError::Unavailable`] |
/// | any `HRESULT` failure mid-pipeline  | `ocr_failed`      | [`OcrError::Failed`]      |
/// | decoded image but text was empty    | `ocr_no_text`     | [`OcrError::NoText`]      |
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OcrError {
    /// No engine can be constructed; retrying will not help without installing
    /// a language pack. `ocr_unavailable`, non-retryable.
    Unavailable(String),
    /// The engine existed but a WinRT call failed. `ocr_failed`, retryable.
    Failed(String),
    /// The engine ran and produced no text after normalisation. `ocr_no_text`.
    NoText,
}

impl OcrError {
    /// Stable, serialisable error code (`ocr_unavailable` and friends).
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => CODE_UNAVAILABLE,
            Self::Failed(_) => CODE_FAILED,
            Self::NoText => CODE_NO_TEXT,
        }
    }

    fn unavailable(message: impl Into<String>) -> Self {
        Self::Unavailable(message.into())
    }

    fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl fmt::Display for OcrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(message) => write!(f, "{CODE_UNAVAILABLE}: {message}"),
            Self::Failed(message) => write!(f, "{CODE_FAILED}: {message}"),
            Self::NoText => write!(f, "{CODE_NO_TEXT}: no readable text in the image"),
        }
    }
}

impl std::error::Error for OcrError {}

/// The seam from `docs/rust-core-rewrite-plan.md` §4.3.
///
/// `Path` rather than `&[u8]` keeps the trait object-safe and matches the
/// production pipeline, which spools the image to a temp file for the
/// Tesseract CLI anyway. [`WinOcr::recognize_bytes`] additionally proves the
/// temp file is not required on Windows.
pub trait OcrEngine {
    /// Engine identity for logs (`"windows-ocr"`).
    fn name(&self) -> &'static str;
    /// Whether the engine can be constructed right now.
    fn available(&self) -> bool;
    /// Recognise text in a PNG/JPEG file and return whitespace-normalised text.
    fn recognize(&self, image: &Path) -> Result<String, OcrError>;
}

/// All recognizer language tags Windows exposes on this machine.
pub fn available_language_tags() -> Result<Vec<String>, OcrError> {
    imp::language_tags()
}

/// Whether Windows ships an OCR recognizer for `tag` (e.g. `"zh-Hans-CN"`).
pub fn language_supported(tag: &str) -> Result<bool, OcrError> {
    imp::language_supported(tag)
}

/// Build an engine for `tag`, or for the user-profile languages when `None`.
///
/// Matches `WindowsOcrEngine._create_engine`: an unusable explicit tag degrades
/// to the user profile instead of failing the job outright, so tests that want
/// the hard-failure path call [`WinOcr::for_language`] directly.
pub fn create(tag: Option<&str>) -> Result<WinOcr, OcrError> {
    if let Some(tag) = tag.map(str::trim).filter(|tag| !tag.is_empty()) {
        return match WinOcr::for_language(tag) {
            Ok(engine) => Ok(engine),
            Err(err) => WinOcr::for_user_profile().map_err(|_| err),
        };
    }
    WinOcr::for_user_profile()
}

/// Collapse the layout whitespace Windows OCR emits and drop inter-CJK spaces.
///
/// Windows OCR returns each CJK glyph as its own run, so four Han characters
/// arrive separated by single spaces. This is the Rust port of `_clean_ocr_text`
/// in `src/infoworld/parsing/windows_ocr.py` and is **required** for any
/// substring assertion on Chinese text.
#[must_use]
pub fn clean_ocr_text(raw: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for raw_line in raw.replace("\r\n", "\n").split('\n') {
        let collapsed = raw_line.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        let line = strip_cjk_spaces(&collapsed);
        if !line.is_empty() {
            lines.push(line);
        }
    }
    lines.join("\n")
}

/// Remove spaces that sit between two CJK glyphs (or between a glyph and CJK
/// punctuation), which is what `_CJK_SPACE_RE` / `_CJK_PUNCT_SPACE_RE` do in the
/// Python adapter.
fn strip_cjk_spaces(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len());
    let mut index = 0;
    while index < chars.len() {
        let current = chars[index];
        if current != ' ' {
            out.push(current);
            index += 1;
            continue;
        }
        // Look past the whole run of spaces so a doubled space collapses too.
        let mut next_index = index;
        while next_index < chars.len() && chars[next_index] == ' ' {
            next_index += 1;
        }
        let previous = out.chars().next_back();
        let next = chars.get(next_index).copied();
        let drop_space = match (previous, next) {
            (Some(previous), Some(next)) => {
                (is_cjk(previous) && (is_cjk(next) || is_cjk_punct(next)))
                    || (is_cjk_punct(previous) && is_cjk(next))
            }
            _ => false,
        };
        if !drop_space {
            out.push(' ');
        }
        index = next_index;
    }
    out.trim().to_string()
}

/// Han, kana, Hangul and the CJK planes Windows OCR splits per glyph.
fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x30ff      // hiragana + katakana
        | 0x3400..=0x4dbf    // CJK extension A
        | 0x4e00..=0x9fff    // CJK unified ideographs
        | 0xac00..=0xd7af    // Hangul syllables
        | 0xf900..=0xfaff    // CJK compatibility ideographs
        | 0x20000..=0x2fa1f  // CJK extensions B-F
    )
}

/// The punctuation set `_CJK_PUNCT_SPACE_RE` bridges: CJK marks plus the ASCII
/// marks a Chinese document mixes in.
fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '\u{ff0c}' | '\u{3002}' | '\u{ff01}' | '\u{ff1f}' | '\u{ff1b}' | '\u{ff1a}' | '\u{3001}'
    ) || matches!(c, ',' | '.' | '!' | '?' | ';' | ':')
}

/// Pick the Simplified-Chinese recognizer tag out of `tags`.
///
/// Prefers `zh-Hans-CN` and falls back to any `zh-Hans*` / `zh-CN*` engine;
/// returns `None` when no Simplified-Chinese OCR pack is installed, which is the
/// "environment-limited, not validated" signal.
#[must_use]
pub fn chinese_tag_from(tags: &[String]) -> Option<String> {
    tags.iter()
        .find(|tag| tag.eq_ignore_ascii_case("zh-Hans-CN"))
        .or_else(|| {
            tags.iter()
                .find(|tag| tag.to_ascii_lowercase().starts_with("zh-hans"))
        })
        .or_else(|| {
            tags.iter()
                .find(|tag| tag.to_ascii_lowercase().starts_with("zh-cn"))
        })
        .cloned()
}

#[cfg(windows)]
mod imp {
    use super::{OcrEngine, OcrError};
    use std::path::Path;
    use windows::core::HSTRING;
    use windows::Globalization::Language;
    use windows::Graphics::Imaging::BitmapDecoder;
    use windows::Media::Ocr::{OcrEngine as WinRtOcrEngine, OcrResult};
    use windows::Security::Cryptography::CryptographicBuffer;
    use windows::Storage::Streams::InMemoryRandomAccessStream;
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

    /// `RPC_E_CHANGED_MODE`: the thread already lives in another apartment.
    /// Compared numerically so the spike does not need `Win32_System_Com`.
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106_u32 as i32;

    /// A `Windows.Media.Ocr.OcrEngine` bound to one recognizer language.
    pub struct WinOcr {
        engine: WinRtOcrEngine,
        language_tag: String,
        language_name: String,
    }

    impl WinOcr {
        /// Build the engine for an explicit BCP-47 tag. Fails with
        /// `ocr_unavailable` when no pack is installed for that tag.
        pub fn for_language(tag: &str) -> Result<Self, OcrError> {
            ensure_apartment()?;
            let language = Language::CreateLanguage(&HSTRING::from(tag)).map_err(|err| {
                OcrError::unavailable(format!("invalid OCR language tag {tag:?}: {err}"))
            })?;
            let supported = WinRtOcrEngine::IsLanguageSupported(&language).map_err(|err| {
                OcrError::unavailable(format!("IsLanguageSupported({tag:?}) failed: {err}"))
            })?;
            if !supported {
                return Err(OcrError::unavailable(format!(
                    "no Windows OCR language pack for {tag:?}; add it under Settings > Time & \
                     language > Language & region > <language> > Optional features > \
                     Optical character recognition"
                )));
            }
            let engine = WinRtOcrEngine::TryCreateFromLanguage(&language).map_err(|err| {
                OcrError::unavailable(format!(
                    "TryCreateFromLanguage({tag:?}) returned no engine: {err}"
                ))
            })?;
            Ok(Self::wrap(engine, tag))
        }

        /// Build the engine for the current user's language profile.
        pub fn for_user_profile() -> Result<Self, OcrError> {
            ensure_apartment()?;
            let engine = WinRtOcrEngine::TryCreateFromUserProfileLanguages().map_err(|err| {
                OcrError::unavailable(format!(
                    "no OCR engine for the user profile languages: {err}"
                ))
            })?;
            Ok(Self::wrap(engine, ""))
        }

        fn wrap(engine: WinRtOcrEngine, fallback_tag: &str) -> Self {
            let (language_tag, language_name) = match engine.RecognizerLanguage() {
                Ok(language) => (
                    language
                        .LanguageTag()
                        .map_or_else(|_| fallback_tag.to_owned(), |tag| tag.to_string()),
                    language
                        .DisplayName()
                        .map_or_else(|_| String::new(), |name| name.to_string()),
                ),
                Err(_) => (fallback_tag.to_owned(), String::new()),
            };
            Self {
                engine,
                language_tag,
                language_name,
            }
        }

        /// The recognizer language the engine actually resolved to.
        #[must_use]
        pub fn language_tag(&self) -> &str {
            &self.language_tag
        }

        /// Human-readable name of that language, for diagnostics.
        #[must_use]
        pub fn language_name(&self) -> &str {
            &self.language_name
        }

        /// Recognise a file by reading it with `std::fs` and decoding the bytes
        /// from memory.
        ///
        /// The obvious alternative, `StorageFile::GetFileFromPathAsync`, is
        /// **not usable here**: it returns `E_ACCESSDENIED` (0x80070005) for
        /// every path in this process, in MTA, STA and uninitialised threads
        /// alike, while the same call through Python's `winsdk` succeeds. See
        /// `examples/probe_storage.rs` and the README. Reading bytes with the
        /// standard library sidesteps the question entirely and is what the
        /// parsing pipeline already has in hand.
        pub fn recognize_file(&self, path: &Path) -> Result<String, OcrError> {
            let bytes = std::fs::read(path).map_err(|err| {
                OcrError::failed(format!("cannot read image {}: {err}", path.display()))
            })?;
            self.recognize_bytes(&bytes)
        }

        /// Recognise straight from bytes. No temp file: the decoder reads an
        /// `InMemoryRandomAccessStream`, which is what a Rust port wants since
        /// the pipeline already holds the bytes in memory.
        pub fn recognize_bytes(&self, bytes: &[u8]) -> Result<String, OcrError> {
            let result = self.ocr_from_bytes(bytes)?;
            let text = result
                .Text()
                .map_err(|err| OcrError::failed(format!("OcrResult::Text failed: {err}")))?;
            let cleaned = super::clean_ocr_text(&text.to_string());
            if cleaned.is_empty() {
                return Err(OcrError::NoText);
            }
            Ok(cleaned)
        }

        /// Recognise from bytes and keep the recognizer's own line breaks.
        ///
        /// `OcrResult::Text` joins every line with a space, so the fixture's two
        /// rows come back as one long line (the Python adapter behaves the same
        /// way). `OcrResult::Lines` preserves them, which is what a chunker
        /// wants: line breaks are paragraph evidence that `Text` throws away.
        pub fn recognize_bytes_lines(&self, bytes: &[u8]) -> Result<Vec<String>, OcrError> {
            let result = self.ocr_from_bytes(bytes)?;
            let lines = result
                .Lines()
                .map_err(|err| OcrError::failed(format!("OcrResult::Lines failed: {err}")))?;
            let size = lines
                .Size()
                .map_err(|err| OcrError::failed(format!("IVectorView::Size failed: {err}")))?;
            let mut out = Vec::with_capacity(size as usize);
            for index in 0..size {
                let line = lines
                    .GetAt(index)
                    .map_err(|err| OcrError::failed(format!("OcrResult::Lines::GetAt: {err}")))?;
                let text = line
                    .Text()
                    .map_err(|err| OcrError::failed(format!("OcrLine::Text failed: {err}")))?;
                let cleaned = super::clean_ocr_text(&text.to_string());
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
            }
            if out.is_empty() {
                return Err(OcrError::NoText);
            }
            Ok(out)
        }

        /// Decode the in-memory stream and run the recognizer: the part both
        /// entry points share.
        fn ocr_from_bytes(&self, bytes: &[u8]) -> Result<OcrResult, OcrError> {
            ensure_apartment()?;
            if bytes.is_empty() {
                return Err(OcrError::NoText);
            }
            let stream = InMemoryRandomAccessStream::new().map_err(|err| {
                OcrError::failed(format!("InMemoryRandomAccessStream::new failed: {err}"))
            })?;
            let buffer = CryptographicBuffer::CreateFromByteArray(bytes)
                .map_err(|err| OcrError::failed(format!("CreateFromByteArray failed: {err}")))?;
            stream
                .WriteAsync(&buffer)
                .and_then(|operation| operation.join())
                .map_err(|err| OcrError::failed(format!("WriteAsync failed: {err}")))?;
            stream
                .Seek(0)
                .map_err(|err| OcrError::failed(format!("Seek(0) failed: {err}")))?;
            let decoder = BitmapDecoder::CreateAsync(&stream)
                .and_then(|operation| operation.join())
                .map_err(|err| {
                    OcrError::failed(format!("BitmapDecoder::CreateAsync failed: {err}"))
                })?;
            let bitmap = decoder
                .GetSoftwareBitmapAsync()
                .and_then(|operation| operation.join())
                .map_err(|err| OcrError::failed(format!("GetSoftwareBitmapAsync failed: {err}")))?;
            self.engine
                .RecognizeAsync(&bitmap)
                .and_then(|operation| operation.join())
                .map_err(|err| OcrError::failed(format!("RecognizeAsync failed: {err}")))
        }
    }

    impl OcrEngine for WinOcr {
        fn name(&self) -> &'static str {
            "windows-ocr"
        }

        fn available(&self) -> bool {
            true
        }

        fn recognize(&self, image: &Path) -> Result<String, OcrError> {
            self.recognize_file(image)
        }
    }

    /// WinRT needs the calling thread in an apartment. MTA is the right choice
    /// for a worker pool; `RPC_E_CHANGED_MODE` means the caller is already STA
    /// (the Tauri main thread), which still works for OCR.
    ///
    /// `RoUninitialize` is deliberately never called: the apartment then stays
    /// valid for the thread's remaining lifetime, which removes the S_FALSE
    /// refcount ambiguity and is what a long-lived desktop process wants.
    fn ensure_apartment() -> Result<(), OcrError> {
        match unsafe { RoInitialize(RO_INIT_MULTITHREADED) } {
            Ok(()) => Ok(()),
            Err(err) if err.code().0 == RPC_E_CHANGED_MODE => Ok(()),
            Err(err) => Err(OcrError::failed(format!(
                "RoInitialize(RO_INIT_MULTITHREADED) failed: {err}"
            ))),
        }
    }

    pub(super) fn language_tags() -> Result<Vec<String>, OcrError> {
        ensure_apartment()?;
        let languages = WinRtOcrEngine::AvailableRecognizerLanguages()
            .map_err(|err| OcrError::failed(format!("AvailableRecognizerLanguages: {err}")))?;
        let size = languages
            .Size()
            .map_err(|err| OcrError::failed(format!("IVectorView::Size failed: {err}")))?;
        let mut tags = Vec::with_capacity(size as usize);
        for index in 0..size {
            let language = languages
                .GetAt(index)
                .map_err(|err| OcrError::failed(format!("IVectorView::GetAt failed: {err}")))?;
            let tag = language
                .LanguageTag()
                .map_err(|err| OcrError::failed(format!("Language::LanguageTag failed: {err}")))?;
            tags.push(tag.to_string());
        }
        Ok(tags)
    }

    pub(super) fn language_supported(tag: &str) -> Result<bool, OcrError> {
        ensure_apartment()?;
        let language = Language::CreateLanguage(&HSTRING::from(tag))
            .map_err(|err| OcrError::unavailable(format!("invalid language tag {tag:?}: {err}")))?;
        WinRtOcrEngine::IsLanguageSupported(&language)
            .map_err(|err| OcrError::failed(format!("IsLanguageSupported({tag:?}): {err}")))
    }
}

/// Non-Windows stub: the platform seam from §4.3, and an empty implementation
/// that reports honestly instead of pretending to recognise anything.
#[cfg(not(windows))]
mod imp {
    use super::{OcrEngine, OcrError};
    use std::path::Path;

    /// Placeholder engine; never available off Windows.
    pub struct WinOcr;

    impl WinOcr {
        /// Always `ocr_unavailable`; `Windows.Media.Ocr` does not exist here.
        pub fn for_language(tag: &str) -> Result<Self, OcrError> {
            Err(OcrError::unavailable(format!(
                "Windows.Media.Ocr is only available on Windows (asked for {tag:?})"
            )))
        }

        /// Always `ocr_unavailable`.
        pub fn for_user_profile() -> Result<Self, OcrError> {
            Err(OcrError::unavailable(
                "Windows.Media.Ocr is only available on Windows",
            ))
        }

        /// Empty tag: no engine.
        #[must_use]
        pub fn language_tag(&self) -> &str {
            ""
        }

        /// Empty name: no engine.
        #[must_use]
        pub fn language_name(&self) -> &str {
            ""
        }

        /// Always `ocr_unavailable`.
        pub fn recognize_file(&self, _path: &Path) -> Result<String, OcrError> {
            Err(OcrError::unavailable(
                "Windows.Media.Ocr is only available on Windows",
            ))
        }

        /// Always `ocr_unavailable`.
        pub fn recognize_bytes(&self, _bytes: &[u8]) -> Result<String, OcrError> {
            Err(OcrError::unavailable(
                "Windows.Media.Ocr is only available on Windows",
            ))
        }

        /// Always `ocr_unavailable`.
        pub fn recognize_bytes_lines(&self, _bytes: &[u8]) -> Result<Vec<String>, OcrError> {
            Err(OcrError::unavailable(
                "Windows.Media.Ocr is only available on Windows",
            ))
        }
    }

    impl OcrEngine for WinOcr {
        fn name(&self) -> &'static str {
            "windows-ocr"
        }

        fn available(&self) -> bool {
            false
        }

        fn recognize(&self, image: &Path) -> Result<String, OcrError> {
            self.recognize_file(image)
        }
    }

    pub(super) fn language_tags() -> Result<Vec<String>, OcrError> {
        Err(OcrError::unavailable(
            "Windows.Media.Ocr is only available on Windows",
        ))
    }

    pub(super) fn language_supported(_tag: &str) -> Result<bool, OcrError> {
        Ok(false)
    }
}

pub use imp::WinOcr;

#[cfg(test)]
mod tests {
    use super::{chinese_tag_from, clean_ocr_text, OcrError};

    #[test]
    fn clean_ocr_text_removes_inter_cjk_spaces() {
        // This is the shape Windows OCR actually returns for Chinese text.
        assert_eq!(clean_ocr_text("信 息 管 家"), "信息管家");
        assert_eq!(
            clean_ocr_text("信 息 管 家 ： 本地 优先"),
            "信息管家：本地优先"
        );
        // Latin words keep their single spaces.
        assert_eq!(clean_ocr_text("OCR 验证 2026"), "OCR 验证 2026");
        // Blank lines disappear and CRLF is normalised.
        assert_eq!(clean_ocr_text("第一行\r\n\r\n第二 行"), "第一行\n第二行");
        assert_eq!(clean_ocr_text("   "), "");
    }

    #[test]
    fn error_codes_match_the_python_adapter() {
        assert_eq!(
            OcrError::Unavailable(String::from("x")).code(),
            "ocr_unavailable"
        );
        assert_eq!(OcrError::Failed(String::from("x")).code(), "ocr_failed");
        assert_eq!(OcrError::NoText.code(), "ocr_no_text");
    }

    #[test]
    fn chinese_tag_prefers_simplified() {
        let tags = vec![
            String::from("en-US"),
            String::from("zh-Hant-TW"),
            String::from("zh-Hans-CN"),
        ];
        assert_eq!(chinese_tag_from(&tags).as_deref(), Some("zh-Hans-CN"));
        assert_eq!(
            chinese_tag_from(&[String::from("zh-Hans")]).as_deref(),
            Some("zh-Hans")
        );
        assert_eq!(chinese_tag_from(&[String::from("en-US")]), None);
    }
}
