//! Immutable parser inputs, canonical outputs and capability matching.
//!
//! These types are the only contract shared by the registry and all built-in
//! parsers. Constructors validate provenance once so plugins do not each invent
//! subtly different normalization rules.

use std::collections::BTreeSet;

use inflow_domain::ids::{AssetId, ItemId};
use inflow_domain::models::JsonMap;
use inflow_domain::validate::normalize_mime_type;
use inflow_domain::{IwError, Result};

const DEFAULT_MIME_TYPE: &str = "application/octet-stream";
const MEDIA_EXTENSIONS: &[&str] = &[
    ".aac", ".avi", ".flac", ".m4a", ".m4v", ".mkv", ".mov", ".mp3", ".mp4", ".mpeg", ".mpg",
    ".oga", ".ogg", ".ogv", ".opus", ".wav", ".webm", ".wma", ".wmv",
];
const MODEL_3D_EXTENSIONS: &[&str] = &[".fbx", ".glb", ".gltf", ".obj", ".stl", ".3mf"];
const IMAGE_EXTENSIONS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".tif", ".tiff",
];
const ALLOWED_SNAPSHOT_MIMES: &[&str] = &["image/png", "image/jpeg", "image/webp"];

/// Read-only bytes plus the provenance required for deterministic selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseInput {
    item_id: ItemId,
    asset_id: Option<AssetId>,
    data: Vec<u8>,
    mime_type: String,
    original_name: String,
    source_locator: Option<String>,
    metadata: JsonMap,
}

impl ParseInput {
    /// Build an input with no asset id, locator or extra metadata.
    ///
    /// `item_id` accepts the canonical UUID string used at application
    /// boundaries. Blank MIME falls back to `application/octet-stream`.
    pub fn new(
        item_id: &str,
        data: impl Into<Vec<u8>>,
        mime_type: &str,
        original_name: &str,
    ) -> Result<Self> {
        let original_name = original_name.trim();
        if original_name.is_empty() || original_name.contains('\0') {
            return Err(IwError::validation(
                "original_name",
                "original_name must be non-empty text without NUL",
            ));
        }
        Ok(Self {
            item_id: ItemId::parse(item_id, "item_id")?,
            asset_id: None,
            data: data.into(),
            mime_type: normalize_mime_type(Some(mime_type), DEFAULT_MIME_TYPE)?,
            original_name: original_name.to_owned(),
            source_locator: None,
            metadata: JsonMap::new(),
        })
    }

    /// Attach the persisted asset id, if this input came from an asset.
    pub fn with_asset_id(mut self, asset_id: &str) -> Result<Self> {
        self.asset_id = Some(AssetId::parse(asset_id, "asset_id")?);
        Ok(self)
    }

    /// Attach an optional source locator. Blank input clears it.
    #[must_use]
    pub fn with_source_locator(mut self, source_locator: Option<&str>) -> Self {
        self.source_locator = clean_optional(source_locator);
        self
    }

    /// Attach JSON-safe metadata. The map is owned and cannot alias the caller.
    #[must_use]
    pub fn with_metadata(mut self, metadata: JsonMap) -> Self {
        self.metadata = metadata;
        self
    }

    #[must_use]
    pub fn item_id(&self) -> ItemId {
        self.item_id
    }

    #[must_use]
    pub fn asset_id(&self) -> Option<AssetId> {
        self.asset_id
    }

    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    #[must_use]
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }

    /// Original display name. Callers must use [`Self::display_name`] when the
    /// value crosses an error/log boundary, so a path cannot leak directories.
    #[must_use]
    pub fn original_name(&self) -> &str {
        &self.original_name
    }

    /// Final non-empty path segment used for safe diagnostics and format sniffing.
    #[must_use]
    pub fn display_name(&self) -> &str {
        self.original_name
            .rsplit(['\\', '/'])
            .find(|segment| !segment.is_empty())
            .unwrap_or(self.original_name.as_str())
    }

    #[must_use]
    pub fn source_locator(&self) -> Option<&str> {
        self.source_locator.as_deref()
    }

    #[must_use]
    pub fn metadata(&self) -> &JsonMap {
        &self.metadata
    }

    #[must_use]
    pub fn size_bytes(&self) -> usize {
        self.data.len()
    }

    /// Lower-case extension including the leading dot, or an empty string.
    #[must_use]
    pub fn extension(&self) -> String {
        let name = self.display_name();
        let Some(dot) = name.rfind('.') else {
            return String::new();
        };
        if dot == 0 || dot + 1 == name.len() {
            return String::new();
        }
        name[dot..].to_lowercase()
    }

    /// Whether this input uses the separate 200 MiB media budget.
    #[must_use]
    pub fn is_media(&self) -> bool {
        self.mime_type.starts_with("audio/")
            || self.mime_type.starts_with("video/")
            || MEDIA_EXTENSIONS.contains(&self.extension().as_str())
    }

    /// Whether this input uses the separate 200 MiB 3D model budget.
    #[must_use]
    pub fn is_model_3d(&self) -> bool {
        self.mime_type.starts_with("model/")
            || self.mime_type == "application/vnd.ms-package.3dmanufacturing-3dmodel+xml"
            || MODEL_3D_EXTENSIONS.contains(&self.extension().as_str())
    }

    /// Whether this input uses the separate 20 MiB raster image budget.
    #[must_use]
    pub fn is_image(&self) -> bool {
        (self.mime_type.starts_with("image/") && self.mime_type != "image/svg+xml")
            || IMAGE_EXTENSIONS.contains(&self.extension().as_str())
    }
}

/// One derived raster image snapshot produced by a parser (e.g. rendered 3D view).
///
/// The parser remains pure: it returns bounded in-memory bytes and metadata, and
/// [`crate::handler::ParseHandler`] persists the bytes to `ObjectStore` and rows
/// to `item_snapshots` inside the parse commit transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSnapshot {
    role: String,
    kind: String,
    mime_type: String,
    width: u32,
    height: u32,
    data: Vec<u8>,
    metadata: JsonMap,
}

impl ParsedSnapshot {
    /// Construct a validated raster snapshot attachment.
    pub fn new(
        role: &str,
        kind: &str,
        mime_type: &str,
        width: u32,
        height: u32,
        data: impl Into<Vec<u8>>,
    ) -> Result<Self> {
        let role = required(role, "snapshot.role")?;
        let kind = required(kind, "snapshot.kind")?;
        let mime_type = normalize_mime_type(Some(mime_type), DEFAULT_MIME_TYPE)?;
        if !ALLOWED_SNAPSHOT_MIMES.contains(&mime_type.as_str()) {
            return Err(IwError::new(
                inflow_domain::ErrorCode::ParserContractError,
                "snapshot mime_type must be image/png, image/jpeg or image/webp",
            )
            .with_detail("mime_type", mime_type));
        }
        if width == 0 || height == 0 {
            return Err(IwError::new(
                inflow_domain::ErrorCode::ParserContractError,
                "snapshot width and height must be positive",
            ));
        }
        let data = data.into();
        if data.is_empty() {
            return Err(IwError::new(
                inflow_domain::ErrorCode::ParserContractError,
                "snapshot image bytes must not be empty",
            ));
        }
        Ok(Self {
            role,
            kind,
            mime_type,
            width,
            height,
            data,
            metadata: JsonMap::new(),
        })
    }

    #[must_use]
    pub fn with_metadata(mut self, metadata: JsonMap) -> Self {
        self.metadata = metadata;
        self
    }

    #[must_use]
    pub fn role(&self) -> &str {
        &self.role
    }

    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    #[must_use]
    pub fn mime_type(&self) -> &str {
        &self.mime_type
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    #[must_use]
    pub fn metadata(&self) -> &JsonMap {
        &self.metadata
    }
}

/// Canonical text and diagnostics produced by exactly one selected parser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedDocument {
    text: String,
    parser_id: String,
    parser_version: String,
    title: Option<String>,
    language: Option<String>,
    source_locator: Option<String>,
    metadata: JsonMap,
    warnings: Vec<String>,
    snapshots: Vec<ParsedSnapshot>,
}

impl ParsedDocument {
    /// Build a result with no optional metadata. Empty text is valid at this
    /// contract layer; individual formats decide whether it is a stable error.
    pub fn new(text: impl Into<String>, parser_id: &str, parser_version: &str) -> Result<Self> {
        Ok(Self {
            text: text.into(),
            parser_id: required(parser_id, "parser_id")?,
            parser_version: required(parser_version, "parser_version")?,
            title: None,
            language: None,
            source_locator: None,
            metadata: JsonMap::new(),
            warnings: Vec::new(),
            snapshots: Vec::new(),
        })
    }

    #[must_use]
    pub fn with_title(mut self, title: Option<&str>) -> Self {
        self.title = clean_optional(title);
        self
    }

    #[must_use]
    pub fn with_language(mut self, language: Option<&str>) -> Self {
        self.language = clean_optional(language);
        self
    }

    #[must_use]
    pub fn with_source_locator(mut self, source_locator: Option<&str>) -> Self {
        self.source_locator = clean_optional(source_locator);
        self
    }

    #[must_use]
    pub fn with_metadata(mut self, metadata: JsonMap) -> Self {
        self.metadata = metadata;
        self
    }

    #[must_use]
    pub fn with_warnings<I, S>(mut self, warnings: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.warnings = warnings
            .into_iter()
            .filter_map(|warning| clean_optional(Some(warning.as_ref())))
            .collect();
        self
    }

    #[must_use]
    pub fn with_snapshots(mut self, snapshots: Vec<ParsedSnapshot>) -> Self {
        self.snapshots = snapshots;
        self
    }

    #[must_use]
    pub fn snapshots(&self) -> &[ParsedSnapshot] {
        &self.snapshots
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    #[must_use]
    pub fn parser_id(&self) -> &str {
        &self.parser_id
    }

    #[must_use]
    pub fn parser_version(&self) -> &str {
        &self.parser_version
    }

    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }

    #[must_use]
    pub fn language(&self) -> Option<&str> {
        self.language.as_deref()
    }

    #[must_use]
    pub fn source_locator(&self) -> Option<&str> {
        self.source_locator.as_deref()
    }

    #[must_use]
    pub fn metadata(&self) -> &JsonMap {
        &self.metadata
    }

    #[must_use]
    pub fn warnings(&self) -> &[String] {
        &self.warnings
    }

    #[must_use]
    pub fn text_length(&self) -> usize {
        self.text.chars().count()
    }
}

/// Declarative rules used by the ordered parser registry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParserCapabilities {
    mime_types: BTreeSet<String>,
    mime_prefixes: Vec<String>,
    mime_suffixes: Vec<String>,
    extensions: BTreeSet<String>,
    priority: i32,
}

impl ParserCapabilities {
    #[must_use]
    pub fn new(priority: i32) -> Self {
        Self {
            priority,
            ..Self::default()
        }
    }

    pub fn with_mime_types<I, S>(mut self, values: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for value in values {
            let value = value.as_ref();
            if value.trim().is_empty() {
                return Err(IwError::validation(
                    "mime_types",
                    "mime_types must contain non-empty MIME values",
                ));
            }
            self.mime_types
                .insert(normalize_mime_type(Some(value), DEFAULT_MIME_TYPE)?);
        }
        Ok(self)
    }

    pub fn with_mime_prefixes<I, S>(mut self, values: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.mime_prefixes = normalized_rules(values, "mime_prefixes")?;
        Ok(self)
    }

    pub fn with_mime_suffixes<I, S>(mut self, values: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.mime_suffixes = normalized_rules(values, "mime_suffixes")?;
        Ok(self)
    }

    pub fn with_extensions<I, S>(mut self, values: I) -> Result<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for value in values {
            let mut extension = value.as_ref().trim().to_lowercase();
            if !extension.starts_with('.') {
                extension.insert(0, '.');
            }
            if extension.len() < 2
                || extension.contains(['/', '\\', '\0'])
                || extension.chars().any(char::is_whitespace)
            {
                return Err(IwError::validation(
                    "extensions",
                    "extensions must look like '.txt'",
                ));
            }
            self.extensions.insert(extension);
        }
        Ok(self)
    }

    #[must_use]
    pub fn priority(&self) -> i32 {
        self.priority
    }

    #[must_use]
    pub fn matches(&self, input: &ParseInput) -> bool {
        let extension = input.extension();
        let mime = input.mime_type();
        (!extension.is_empty() && self.extensions.contains(&extension))
            || self.mime_types.contains(mime)
            || self
                .mime_prefixes
                .iter()
                .any(|prefix| mime.starts_with(prefix))
            || self
                .mime_suffixes
                .iter()
                .any(|suffix| mime.ends_with(suffix))
    }
}

/// A pure parser plugin. Registry panic containment surrounds this call.
pub trait Parser: Send + Sync {
    fn id(&self) -> &str;
    fn version(&self) -> &str;
    fn capabilities(&self) -> &ParserCapabilities;
    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument>;
}

fn required(value: &str, field: &str) -> Result<String> {
    let cleaned = value.trim();
    if cleaned.is_empty() {
        return Err(IwError::new(
            inflow_domain::ErrorCode::ParserContractError,
            format!("{field} must be non-empty text"),
        )
        .with_detail("field", field));
    }
    Ok(cleaned.to_owned())
}

fn clean_optional(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn normalized_rules<I, S>(values: I, field: &str) -> Result<Vec<String>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    values
        .into_iter()
        .map(|value| {
            let cleaned = value.as_ref().trim().to_lowercase();
            if cleaned.is_empty() || cleaned.contains('\0') {
                Err(IwError::validation(
                    field,
                    format!("{field} must contain non-empty strings without NUL"),
                ))
            } else {
                Ok(cleaned)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";
    const ASSET: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a12";

    #[test]
    fn input_normalizes_provenance_and_exposes_safe_extension() {
        let input = ParseInput::new(
            &ITEM.to_uppercase(),
            b"hello".to_vec(),
            " Text/Markdown; charset=utf-8 ",
            r" C:\private\notes\REPORT.MD ",
        )
        .and_then(|input| input.with_asset_id(&ASSET.to_uppercase()))
        .map(|input| input.with_source_locator(Some(" source ")))
        .unwrap_or_else(|error| panic!("valid input failed: {error}"));
        assert_eq!(input.item_id().to_string(), ITEM);
        assert_eq!(
            input.asset_id().map(|id| id.to_string()).as_deref(),
            Some(ASSET)
        );
        assert_eq!(input.mime_type(), "text/markdown");
        assert_eq!(input.display_name(), "REPORT.MD");
        assert_eq!(input.extension(), ".md");
        assert_eq!(input.source_locator(), Some("source"));
        assert_eq!(input.size_bytes(), 5);
        assert!(!input.is_media());
    }

    #[test]
    fn media_budget_recognizes_mime_and_extension_fallback() {
        let by_mime = ParseInput::new(ITEM, Vec::new(), "video/mp4", "blob.bin")
            .unwrap_or_else(|error| panic!("valid input failed: {error}"));
        let by_extension = ParseInput::new(ITEM, Vec::new(), "", "voice.MP3")
            .unwrap_or_else(|error| panic!("valid input failed: {error}"));
        assert!(by_mime.is_media());
        assert!(by_extension.is_media());
    }

    #[test]
    fn output_normalizes_optional_fields_and_warnings() {
        let output = ParsedDocument::new("text", " builtin.text ", "1")
            .unwrap_or_else(|error| panic!("valid output failed: {error}"))
            .with_title(Some(" title "))
            .with_warnings([" one ", "", "two"]);
        assert_eq!(output.title(), Some("title"));
        assert_eq!(output.warnings(), ["one", "two"]);
        assert_eq!(output.text_length(), 4);
        assert!(ParsedDocument::new("", "", "1").is_err());
    }

    #[test]
    fn capabilities_match_every_rule_and_normalize_extensions() {
        let capabilities = ParserCapabilities::new(20)
            .with_extensions(["MD"])
            .and_then(|value| value.with_mime_types(["text/markdown"]))
            .and_then(|value| value.with_mime_prefixes(["image/"]))
            .and_then(|value| value.with_mime_suffixes(["+xml"]))
            .unwrap_or_else(|error| panic!("valid capabilities failed: {error}"));
        for (mime, name) in [
            ("application/octet-stream", "a.md"),
            ("text/markdown", "a.bin"),
            ("image/png", "a.bin"),
            ("application/xhtml+xml", "a.bin"),
        ] {
            let input = ParseInput::new(ITEM, Vec::new(), mime, name)
                .unwrap_or_else(|error| panic!("valid input failed: {error}"));
            assert!(capabilities.matches(&input), "{mime} / {name}");
        }
    }

    #[test]
    fn malformed_values_are_rejected_without_path_echo() {
        let error = ParseInput::new(ITEM, Vec::new(), "text/plain", " ").unwrap_err();
        assert_eq!(
            error.details().get("field").and_then(|v| v.as_str()),
            Some("original_name")
        );
        assert!(!error.to_string().contains("C:\\"));
        assert!(ParserCapabilities::default()
            .with_extensions(["bad/ext"])
            .is_err());
        assert!(ParseInput::new("not-a-uuid", Vec::new(), "text/plain", "a.txt").is_err());
    }
}
