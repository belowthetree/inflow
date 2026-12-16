//! Ordered parser registry with capability selection and resource limits.
//!
//! The registry is the single entry point the parse handler uses. It chooses a
//! parser from declarative capabilities, enforces the input byte limit *before*
//! selecting a format, isolates plugin panics, validates the returned
//! provenance, and only then enforces the canonical-text limit.
//!
//! Selection rules (frozen in M3):
//!
//! * registration order is preserved; a duplicate id fails unless the caller
//!   explicitly replaces it, and a replacement keeps the original order;
//! * the highest `priority` wins; ties go to the parser registered first;
//! * unknown formats fail with `unsupported_format` and detachable diagnostics
//!   (MIME, extension, safe display name and the registered ids) so the job
//!   record is actionable without discarding the original bytes;
//! * media inputs use the separate [`limits::MAX_MEDIA_INPUT_BYTES`] budget.
//!
//! Plugins are called under [`std::panic::catch_unwind`]: a panic becomes a
//! retryable `parse_failed` error that never contains the panic payload, while a
//! stable [`IwError`] returned by the plugin passes through unchanged.

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::sync::Arc;

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, Parser};

/// One registered plugin. Entries are ordered by first registration.
struct Entry {
    parser: Arc<dyn Parser>,
}

/// Ordered collection of parser plugins with deterministic selection.
pub struct ParserRegistry {
    max_input_bytes: usize,
    max_media_input_bytes: usize,
    max_model_input_bytes: usize,
    max_image_input_bytes: usize,
    max_text_chars: usize,
    parsers: Vec<Entry>,
    positions: HashMap<String, usize>,
}

impl ParserRegistry {
    /// A registry with the domain defaults: 5 MiB documents, 20 MiB images,
    /// 200 MiB media, 200 MiB 3D models and 1,000,000 canonical-text characters.
    #[must_use]
    pub fn new() -> Self {
        Self {
            max_input_bytes: limits::MAX_INPUT_BYTES,
            max_media_input_bytes: limits::MAX_MEDIA_INPUT_BYTES,
            max_model_input_bytes: limits::MAX_MODEL_INPUT_BYTES,
            max_image_input_bytes: limits::MAX_IMAGE_INPUT_BYTES,
            max_text_chars: limits::MAX_TEXT_CHARS,
            parsers: Vec::new(),
            positions: HashMap::new(),
        }
    }

    /// A registry with explicit budgets.
    ///
    /// # Errors
    ///
    /// `validation_error` with `details["field"]` set when a budget is zero.
    pub fn with_limits(
        max_input_bytes: usize,
        max_media_input_bytes: usize,
        max_text_chars: usize,
    ) -> Result<Self> {
        Ok(Self {
            max_input_bytes: positive(max_input_bytes, "max_input_bytes")?,
            max_media_input_bytes: positive(max_media_input_bytes, "max_media_input_bytes")?,
            max_model_input_bytes: limits::MAX_MODEL_INPUT_BYTES,
            max_image_input_bytes: limits::MAX_IMAGE_INPUT_BYTES,
            max_text_chars: positive(max_text_chars, "max_text_chars")?,
            parsers: Vec::new(),
            positions: HashMap::new(),
        })
    }

    /// Override the 3D model input byte limit.
    pub fn with_max_model_input_bytes(mut self, max_model_input_bytes: usize) -> Result<Self> {
        self.max_model_input_bytes = positive(max_model_input_bytes, "max_model_input_bytes")?;
        Ok(self)
    }

    /// Override the raster image input byte limit.
    pub fn with_max_image_input_bytes(mut self, max_image_input_bytes: usize) -> Result<Self> {
        self.max_image_input_bytes = positive(max_image_input_bytes, "max_image_input_bytes")?;
        Ok(self)
    }

    /// The document input byte limit.
    #[must_use]
    pub fn max_input_bytes(&self) -> usize {
        self.max_input_bytes
    }

    /// The audio/video input byte limit.
    #[must_use]
    pub fn max_media_input_bytes(&self) -> usize {
        self.max_media_input_bytes
    }

    /// The 3D model input byte limit.
    #[must_use]
    pub fn max_model_input_bytes(&self) -> usize {
        self.max_model_input_bytes
    }

    /// The raster image input byte limit.
    #[must_use]
    pub fn max_image_input_bytes(&self) -> usize {
        self.max_image_input_bytes
    }

    /// The canonical-text character limit.
    #[must_use]
    pub fn max_text_chars(&self) -> usize {
        self.max_text_chars
    }

    /// Registered parser ids in registration order.
    #[must_use]
    pub fn parser_ids(&self) -> Vec<&str> {
        self.parsers
            .iter()
            .map(|entry| entry.parser.id().trim())
            .collect()
    }

    /// Number of registered parsers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.parsers.len()
    }

    /// Whether no parser is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.parsers.is_empty()
    }

    /// Look a parser up by its (trimmed) stable id.
    #[must_use]
    pub fn get(&self, parser_id: &str) -> Option<&dyn Parser> {
        let id = parser_id.trim();
        self.positions
            .get(id)
            .map(|position| self.parsers[*position].parser.as_ref())
    }

    /// Register a parser, failing when its id is already registered.
    ///
    /// # Errors
    ///
    /// `parser_registration_error` when the id or version is blank, or when the
    /// id is already registered (replace it explicitly instead).
    pub fn register(&mut self, parser: Arc<dyn Parser>) -> Result<()> {
        self.insert(parser, false)
    }

    /// Register a parser, replacing an existing one with the same id.
    ///
    /// The replaced entry keeps its original registration order, so capability
    /// selection stays stable across a settings change. A new id is appended.
    ///
    /// # Errors
    ///
    /// `parser_registration_error` when the id or version is blank.
    pub fn replace(&mut self, parser: Arc<dyn Parser>) -> Result<()> {
        self.insert(parser, true)
    }

    /// Remove a parser by id, returning whether one was registered.
    pub fn unregister(&mut self, parser_id: &str) -> bool {
        let id = parser_id.trim();
        let Some(position) = self.positions.remove(id) else {
            return false;
        };
        self.parsers.remove(position);
        // Position indexes after the removed entry shift down by one.
        for index in self.positions.values_mut() {
            if *index > position {
                *index -= 1;
            }
        }
        true
    }

    /// Return the highest-priority parser whose capabilities match `input`.
    ///
    /// # Errors
    ///
    /// `unsupported_format` when no parser matches. Details carry `mime_type`,
    /// `extension`, the safe `display_name` and `registered_parsers`; absolute
    /// paths never appear in the error.
    pub fn select(&self, input: &ParseInput) -> Result<&dyn Parser> {
        let mut chosen: Option<&Entry> = None;
        for entry in &self.parsers {
            if !entry.parser.capabilities().matches(input) {
                continue;
            }
            let better = chosen.is_none_or(|current| {
                entry.parser.capabilities().priority() > current.parser.capabilities().priority()
            });
            if better {
                chosen = Some(entry);
            }
        }
        match chosen {
            Some(entry) => Ok(entry.parser.as_ref()),
            None => {
                let registered: Vec<Value> = self
                    .parser_ids()
                    .into_iter()
                    .map(|id| Value::String(id.to_owned()))
                    .collect();
                Err(IwError::new(
                    ErrorCode::UnsupportedFormat,
                    "no parser supports this input format",
                )
                .with_detail("mime_type", input.mime_type())
                .with_detail("extension", input.extension())
                .with_detail("display_name", input.display_name())
                .with_detail("registered_parsers", registered))
            }
        }
    }

    /// Select a parser, run it under the panic boundary and validate the result.
    ///
    /// # Errors
    ///
    /// * `input_too_large` before any format decision;
    /// * `unsupported_format` when nothing matches;
    /// * `parse_failed` when the plugin panicked (the payload is discarded);
    /// * any stable error the plugin itself returned;
    /// * `parser_contract_error` when the result's id or version does not name
    ///   the selected plugin;
    /// * `text_too_large` when the canonical text exceeds `max_text_chars`.
    pub fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        self.check_input_size(input)?;
        let parser = self.select(input)?;
        let parser_id = parser.id().trim();
        let parser_version = parser.version().trim();

        let outcome = panic::catch_unwind(AssertUnwindSafe(|| parser.parse(input)));
        let document = match outcome {
            Ok(Ok(document)) => document,
            // A stable error from the plugin is authoritative and must not be
            // rewritten: the handler decides retryability from its code.
            Ok(Err(error)) => return Err(error),
            Err(_) => {
                return Err(IwError::new(
                    ErrorCode::ParseFailed,
                    "parser raised an unexpected error",
                )
                .with_detail("parser_id", parser_id)
                .with_detail("parser_version", parser_version)
                .with_detail("reason", "panic"))
            }
        };

        if document.parser_id() != parser_id {
            return Err(IwError::new(
                ErrorCode::ParserContractError,
                "parser result id does not match the selected parser",
            )
            .with_detail("parser_id", parser_id)
            .with_detail("result_parser_id", document.parser_id()));
        }
        if document.parser_version() != parser_version {
            return Err(IwError::new(
                ErrorCode::ParserContractError,
                "parser result version does not match the selected parser",
            )
            .with_detail("parser_id", parser_id)
            .with_detail("parser_version", parser_version)
            .with_detail("result_parser_version", document.parser_version()));
        }

        let text_length = document.text_length();
        if text_length > self.max_text_chars {
            return Err(IwError::new(
                ErrorCode::TextTooLarge,
                "canonical text exceeds the parser output limit",
            )
            .with_detail("text_length", text_length)
            .with_detail("max_text_chars", self.max_text_chars)
            .with_detail("parser_id", parser_id));
        }
        validate_snapshots(document.snapshots(), parser_id)?;
        Ok(document)
    }

    /// Reject oversized bytes before a parser is even selected.
    fn check_input_size(&self, input: &ParseInput) -> Result<()> {
        let limit = if input.is_media() {
            self.max_media_input_bytes
        } else if input.is_model_3d() {
            self.max_model_input_bytes
        } else if input.is_image() {
            self.max_image_input_bytes
        } else {
            self.max_input_bytes
        };
        if input.size_bytes() > limit {
            return Err(IwError::new(
                ErrorCode::InputTooLarge,
                "input exceeds the parser size limit",
            )
            .with_detail("size_bytes", input.size_bytes())
            .with_detail("max_input_bytes", limit)
            .with_detail("item_id", input.item_id().to_string()));
        }
        Ok(())
    }

    fn insert(&mut self, parser: Arc<dyn Parser>, replace: bool) -> Result<()> {
        let id = parser.id().trim().to_owned();
        if id.is_empty() {
            return Err(IwError::new(
                ErrorCode::ParserRegistrationError,
                "parser id must be non-empty text",
            ));
        }
        if parser.version().trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::ParserRegistrationError,
                "parser version must be non-empty text",
            )
            .with_detail("parser_id", id));
        }
        if let Some(position) = self.positions.get(&id).copied() {
            if !replace {
                return Err(IwError::new(
                    ErrorCode::ParserRegistrationError,
                    format!("parser already registered: {id}"),
                )
                .with_detail("parser_id", id));
            }
            self.parsers[position] = Entry { parser };
            return Ok(());
        }
        let position = self.parsers.len();
        self.parsers.push(Entry { parser });
        self.positions.insert(id, position);
        Ok(())
    }
}

impl Default for ParserRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ParserRegistry {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ParserRegistry")
            .field("max_input_bytes", &self.max_input_bytes)
            .field("max_media_input_bytes", &self.max_media_input_bytes)
            .field("max_text_chars", &self.max_text_chars)
            .field("parser_ids", &self.parser_ids())
            .finish()
    }
}

/// Validate a positive budget.
fn positive(value: usize, field: &str) -> Result<usize> {
    if value == 0 {
        return Err(IwError::validation(
            field,
            format!("{field} must be a positive integer"),
        ));
    }
    Ok(value)
}

/// Enforce output-snapshot bounds at the registry boundary.
fn validate_snapshots(
    snapshots: &[crate::contracts::ParsedSnapshot],
    parser_id: &str,
) -> Result<()> {
    if snapshots.len() > limits::MAX_SNAPSHOTS_PER_DOCUMENT {
        return Err(IwError::new(
            ErrorCode::ParserContractError,
            "parser returned more snapshots than the allowed ceiling",
        )
        .with_detail("parser_id", parser_id)
        .with_detail("snapshot_count", snapshots.len())
        .with_detail("max_snapshots", limits::MAX_SNAPSHOTS_PER_DOCUMENT));
    }
    for snapshot in snapshots {
        if snapshot.data().len() > limits::MAX_SNAPSHOT_BYTES {
            return Err(IwError::new(
                ErrorCode::ParserContractError,
                "parser snapshot exceeds maximum allowed bytes",
            )
            .with_detail("parser_id", parser_id)
            .with_detail("role", snapshot.role())
            .with_detail("size_bytes", snapshot.data().len())
            .with_detail("max_snapshot_bytes", limits::MAX_SNAPSHOT_BYTES));
        }
        if snapshot.width() < limits::MIN_SNAPSHOT_DIMENSION
            || snapshot.height() < limits::MIN_SNAPSHOT_DIMENSION
            || snapshot.width() > limits::MAX_SNAPSHOT_DIMENSION
            || snapshot.height() > limits::MAX_SNAPSHOT_DIMENSION
        {
            return Err(IwError::new(
                ErrorCode::ParserContractError,
                "parser snapshot dimensions are outside allowed bounds",
            )
            .with_detail("parser_id", parser_id)
            .with_detail("role", snapshot.role())
            .with_detail("width", snapshot.width())
            .with_detail("height", snapshot.height()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::ParserCapabilities;

    const ITEM: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a11";

    struct EchoParser {
        id: &'static str,
        version: &'static str,
        capabilities: ParserCapabilities,
    }

    impl Parser for EchoParser {
        fn id(&self) -> &str {
            self.id
        }

        fn version(&self) -> &str {
            self.version
        }

        fn capabilities(&self) -> &ParserCapabilities {
            &self.capabilities
        }

        fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
            ParsedDocument::new(
                String::from_utf8_lossy(input.data()).into_owned(),
                self.id,
                self.version,
            )
        }
    }

    fn echo(id: &'static str, priority: i32, extension: &str) -> Arc<dyn Parser> {
        Arc::new(EchoParser {
            id,
            version: "1",
            capabilities: ParserCapabilities::new(priority)
                .with_extensions([extension])
                .expect("static capabilities"),
        })
    }

    struct StubParser {
        id: &'static str,
        version: &'static str,
        capabilities: ParserCapabilities,
    }

    impl Parser for StubParser {
        fn id(&self) -> &str {
            self.id
        }

        fn version(&self) -> &str {
            self.version
        }

        fn capabilities(&self) -> &ParserCapabilities {
            &self.capabilities
        }

        fn parse(&self, _input: &ParseInput) -> Result<ParsedDocument> {
            ParsedDocument::new("ok", self.id, self.version)
        }
    }

    fn stub_ok(id: &'static str, extension: &str) -> Arc<dyn Parser> {
        Arc::new(StubParser {
            id,
            version: "1",
            capabilities: ParserCapabilities::new(1)
                .with_extensions([extension])
                .expect("static capabilities"),
        })
    }

    fn input(data: &[u8], mime: &str, name: &str) -> ParseInput {
        ParseInput::new(ITEM, data.to_vec(), mime, name).expect("valid input")
    }

    #[test]
    fn selection_prefers_priority_then_registration_order() {
        let mut registry = ParserRegistry::new();
        registry
            .register(echo("a.low", 10, ".x"))
            .expect("register");
        registry
            .register(echo("b.high", 30, ".x"))
            .expect("register");
        registry
            .register(echo("c.tie", 30, ".x"))
            .expect("register");
        let selected = registry
            .select(&input(b"x", "application/octet-stream", "file.x"))
            .expect("select");
        assert_eq!(selected.id(), "b.high");
        assert_eq!(registry.parser_ids(), vec!["a.low", "b.high", "c.tie"]);
    }

    #[test]
    fn replacement_keeps_the_original_order() {
        let mut registry = ParserRegistry::new();
        registry
            .register(echo("first", 10, ".a"))
            .expect("register");
        registry
            .register(echo("second", 20, ".b"))
            .expect("register");
        registry.replace(echo("first", 40, ".a")).expect("replace");
        assert_eq!(registry.parser_ids(), vec!["first", "second"]);
        let selected = registry
            .select(&input(b"", "application/octet-stream", "x.a"))
            .expect("select");
        assert_eq!(selected.capabilities().priority(), 40);
        assert!(registry.get("first").is_some());
        assert!(registry.get("missing").is_none());
        assert!(registry.unregister("first"));
        assert!(!registry.unregister("first"));
        assert_eq!(registry.parser_ids(), vec!["second"]);
        assert_eq!(registry.len(), 1);
        assert!(!registry.is_empty());
    }

    #[test]
    fn duplicate_ids_and_blank_ids_are_registration_errors() {
        let mut registry = ParserRegistry::new();
        registry.register(echo("dup", 1, ".a")).expect("register");
        let error = registry
            .register(echo("dup", 1, ".a"))
            .expect_err("duplicate");
        assert_eq!(error.code(), ErrorCode::ParserRegistrationError);
        assert_eq!(error.details()["parser_id"], "dup");

        let blank = Arc::new(EchoParser {
            id: "   ",
            version: "1",
            capabilities: ParserCapabilities::new(0),
        });
        let error = registry.register(blank).expect_err("blank id");
        assert_eq!(error.code(), ErrorCode::ParserRegistrationError);

        let blank_version = Arc::new(EchoParser {
            id: "noversion",
            version: "  ",
            capabilities: ParserCapabilities::new(0),
        });
        let error = registry.register(blank_version).expect_err("blank version");
        assert_eq!(error.code(), ErrorCode::ParserRegistrationError);
        assert_eq!(error.details()["parser_id"], "noversion");
    }

    #[test]
    fn unknown_format_reports_safe_diagnostics() {
        let mut registry = ParserRegistry::new();
        registry
            .register(echo("a.low", 10, ".known"))
            .expect("register");
        let error = registry
            .parse(&input(
                b"\x00\x01",
                "application/x-unknown",
                r"C:\private\x.bin",
            ))
            .expect_err("unknown format");
        assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
        assert_eq!(error.details()["mime_type"], "application/x-unknown");
        assert_eq!(error.details()["extension"], ".bin");
        assert_eq!(error.details()["display_name"], "x.bin");
        assert_eq!(
            error.details()["registered_parsers"],
            serde_json::json!(["a.low"])
        );
        assert!(!format!("{error:?}").contains("private"));
    }

    #[test]
    fn limits_are_enforced_before_and_after_the_plugin_call() {
        let mut registry =
            ParserRegistry::with_limits(4, limits::MAX_MEDIA_INPUT_BYTES, 3).expect("limits");
        registry
            .register(echo("a.echo", 1, ".echo"))
            .expect("register");

        let error = registry
            .parse(&input(b"12345", "text/plain", "a.echo"))
            .expect_err("too large");
        assert_eq!(error.code(), ErrorCode::InputTooLarge);
        assert_eq!(error.details()["max_input_bytes"], 4);

        let error = registry
            .parse(&input(b"abcd", "text/plain", "a.echo"))
            .expect_err("too much text");
        assert_eq!(error.code(), ErrorCode::TextTooLarge);
        assert_eq!(error.details()["max_text_chars"], 3);
        assert_eq!(error.details()["text_length"], 4);

        assert!(registry
            .parse(&input(b"abc", "text/plain", "a.echo"))
            .is_ok());
        assert!(ParserRegistry::with_limits(0, 1, 1).is_err());
        assert!(ParserRegistry::with_limits(1, 0, 1).is_err());
        assert!(ParserRegistry::with_limits(1, 1, 0).is_err());
    }

    #[test]
    fn media_inputs_use_the_separate_budget() {
        let mut registry =
            ParserRegistry::with_limits(4, 1024, limits::MAX_TEXT_CHARS).expect("limits");
        registry
            .register(echo("a.media", 1, ".mp3"))
            .expect("register");
        // Ten bytes exceed the document budget but fit the media budget.
        assert!(registry
            .parse(&input(b"0123456789", "audio/mpeg", "voice.mp3"))
            .is_ok());
        let error = registry
            .parse(&input(&[0u8; 2048], "audio/mpeg", "voice.mp3"))
            .expect_err("media too large");
        assert_eq!(error.code(), ErrorCode::InputTooLarge);
        assert_eq!(error.details()["max_input_bytes"], 1024);
    }

    #[test]
    fn image_inputs_use_the_20_mib_budget_while_documents_keep_5_mib() {
        let mut registry = ParserRegistry::new();
        assert_eq!(
            registry.max_image_input_bytes(),
            limits::MAX_IMAGE_INPUT_BYTES
        );
        registry
            .register(stub_ok("a.image", ".png"))
            .expect("register image");
        registry
            .register(stub_ok("a.svg", ".svg"))
            .expect("register svg");
        registry
            .register(stub_ok("a.text", ".txt"))
            .expect("register text");

        let six_mib = vec![0u8; 6 * 1024 * 1024];
        assert!(registry
            .parse(&input(&six_mib, "image/png", "photo.png"))
            .is_ok());

        let svg_err = registry
            .parse(&input(&six_mib, "image/svg+xml", "icon.svg"))
            .expect_err("6 MiB SVG must keep the 5 MiB document budget");
        assert_eq!(svg_err.code(), ErrorCode::InputTooLarge);
        assert_eq!(
            svg_err.details()["max_input_bytes"],
            limits::MAX_INPUT_BYTES
        );

        let doc_err = registry
            .parse(&input(&six_mib, "text/plain", "note.txt"))
            .expect_err("6 MiB text exceeds 5 MiB limit");
        assert_eq!(doc_err.code(), ErrorCode::InputTooLarge);
        assert_eq!(
            doc_err.details()["max_input_bytes"],
            limits::MAX_INPUT_BYTES
        );

        let twenty_one_mib = vec![0u8; 21 * 1024 * 1024];
        let img_err = registry
            .parse(&input(&twenty_one_mib, "image/png", "huge.png"))
            .expect_err("21 MiB image exceeds 20 MiB limit");
        assert_eq!(img_err.code(), ErrorCode::InputTooLarge);
        assert_eq!(
            img_err.details()["max_input_bytes"],
            limits::MAX_IMAGE_INPUT_BYTES
        );
    }
}
