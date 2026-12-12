//! Registry selection, limits, provenance validation and the panic boundary.

use std::sync::Arc;

use inflow_domain::limits;
use inflow_domain::{ErrorCode, IwError, Result};
use inflow_parsing::{ParseInput, ParsedDocument, Parser, ParserCapabilities, ParserRegistry};

const ITEM_ID: &str = "00000000-0000-0000-0000-000000000001";

fn input(data: impl Into<Vec<u8>>, mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data, mime_type, name).expect("valid parse input")
}

fn document(id: &str, version: &str, text: &str) -> ParsedDocument {
    ParsedDocument::new(text, id, version).expect("valid parsed document")
}

/// What a test parser does when it is called.
enum Behavior {
    /// Echo the input bytes as UTF-8 with the parser's own id.
    Echo,
    /// Return this fixed text with the parser's own id.
    Fixed(&'static str),
    /// Claim another parser's id.
    WrongId,
    /// Claim another version.
    WrongVersion,
    /// Panic with a payload that must never reach the caller.
    Panic,
    /// Return one specific stable error unchanged.
    Fail(IwError),
}

struct TestParser {
    id: &'static str,
    version: &'static str,
    capabilities: ParserCapabilities,
    behavior: Behavior,
}

impl Parser for TestParser {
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
        match &self.behavior {
            Behavior::Echo => Ok(document(
                self.id,
                self.version,
                &String::from_utf8_lossy(input.data()),
            )),
            Behavior::Fixed(text) => Ok(document(self.id, self.version, text)),
            Behavior::WrongId => Ok(document("test.someone-else", self.version, "x")),
            Behavior::WrongVersion => Ok(document(self.id, "999", "x")),
            Behavior::Panic => panic!("panic payload secret-boom"),
            Behavior::Fail(error) => Err(error.clone()),
        }
    }
}

fn parser(
    id: &'static str,
    version: &'static str,
    priority: i32,
    extension: &str,
    behavior: Behavior,
) -> Arc<dyn Parser> {
    Arc::new(TestParser {
        id,
        version,
        capabilities: ParserCapabilities::new(priority)
            .with_extensions([extension])
            .expect("static capabilities"),
        behavior,
    })
}

#[test]
fn selection_prefers_priority_then_registration_order() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.low", "1", 10, ".x", Behavior::Echo))
        .expect("register low");
    registry
        .register(parser("test.high", "1", 30, ".x", Behavior::Echo))
        .expect("register high");
    registry
        .register(parser("test.tie", "1", 30, ".x", Behavior::Echo))
        .expect("register tie");

    let selected = registry
        .select(&input(b"x", "application/octet-stream", "file.x"))
        .expect("select");
    assert_eq!(selected.id(), "test.high");
    assert_eq!(
        registry.parser_ids(),
        vec!["test.low", "test.high", "test.tie"]
    );
    assert_eq!(registry.len(), 3);
}

#[test]
fn selection_honours_mime_types_and_is_deterministic() {
    let mut registry = ParserRegistry::new();
    let by_mime = Arc::new(TestParser {
        id: "test.mime",
        version: "1",
        capabilities: ParserCapabilities::new(20)
            .with_mime_types(["application/x-thing"])
            .expect("static capabilities"),
        behavior: Behavior::Echo,
    });
    registry.register(by_mime).expect("register mime parser");
    let selected = registry
        .select(&input(b"x", "application/x-thing", "no-extension"))
        .expect("select by mime");
    assert_eq!(selected.id(), "test.mime");
    assert!(registry
        .select(&input(b"x", "application/x-other", "no-extension"))
        .is_err());
}

#[test]
fn duplicate_registration_needs_an_explicit_replacement() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.first", "1", 10, ".a", Behavior::Echo))
        .expect("register first");
    registry
        .register(parser("test.second", "1", 20, ".b", Behavior::Echo))
        .expect("register second");

    let error = registry
        .register(parser("test.first", "1", 10, ".a", Behavior::Echo))
        .expect_err("duplicate id must fail");
    assert_eq!(error.code(), ErrorCode::ParserRegistrationError);
    assert_eq!(error.details()["parser_id"], "test.first");

    registry
        .replace(parser("test.first", "2", 40, ".a", Behavior::Echo))
        .expect("replace keeps the order");
    assert_eq!(registry.parser_ids(), vec!["test.first", "test.second"]);
    let selected = registry
        .select(&input(b"", "application/octet-stream", "x.a"))
        .expect("select");
    assert_eq!(selected.version(), "2");
    assert_eq!(selected.capabilities().priority(), 40);
}

#[test]
fn a_replacement_may_target_a_new_id_and_unregister_is_idempotent() {
    let mut registry = ParserRegistry::new();
    registry
        .replace(parser("test.new", "1", 1, ".a", Behavior::Echo))
        .expect("replace inserts");
    assert_eq!(registry.parser_ids(), vec!["test.new"]);
    assert!(registry.get("test.new").is_some());
    assert!(registry.get("test.missing").is_none());
    assert!(registry.unregister("test.new"));
    assert!(!registry.unregister("test.new"));
    assert!(registry.is_empty());
}

#[test]
fn unknown_format_reports_safe_and_detachable_diagnostics() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.known", "1", 1, ".known", Behavior::Echo))
        .expect("register");
    let error = registry
        .parse(&input(
            b"\x00\x01",
            "application/x-unknown",
            r"C:\private\notes\x.bin",
        ))
        .expect_err("unknown format");
    assert_eq!(error.code(), ErrorCode::UnsupportedFormat);
    assert_eq!(error.details()["mime_type"], "application/x-unknown");
    assert_eq!(error.details()["extension"], ".bin");
    assert_eq!(error.details()["display_name"], "x.bin");
    assert_eq!(
        error.details()["registered_parsers"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(error.details()["registered_parsers"][0], "test.known");
    assert!(
        !format!("{error:?}").contains("private"),
        "diagnostics must not leak the original path: {error:?}"
    );
}

#[test]
fn input_size_is_checked_before_format_selection() {
    let mut registry =
        ParserRegistry::with_limits(4, limits::MAX_MEDIA_INPUT_BYTES, 100).expect("valid limits");
    // No parser is registered: the size check still wins over "unsupported".
    let error = registry
        .parse(&input(b"12345", "application/x-unknown", "x.unknown"))
        .expect_err("input too large");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert_eq!(error.details()["size_bytes"], 5);
    assert_eq!(error.details()["max_input_bytes"], 4);
    assert_eq!(error.details()["item_id"], ITEM_ID);

    registry
        .register(parser("test.echo", "1", 1, ".echo", Behavior::Echo))
        .expect("register");
    assert!(registry
        .parse(&input(b"abcd", "application/x-echo", "a.echo"))
        .is_ok());
    assert_eq!(
        registry
            .parse(&input(b"abcde", "application/x-echo", "a.echo"))
            .expect_err("still too large")
            .code(),
        ErrorCode::InputTooLarge
    );
}

#[test]
fn media_inputs_use_the_separate_larger_budget() {
    let mut registry =
        ParserRegistry::with_limits(4, 1024, limits::MAX_TEXT_CHARS).expect("valid limits");
    registry
        .register(parser("test.media", "1", 1, ".mp3", Behavior::Echo))
        .expect("register");

    // Ten bytes exceed the 4-byte document budget but fit the media budget.
    assert!(registry
        .parse(&input(b"0123456789", "audio/mpeg", "voice.mp3"))
        .is_ok());
    let error = registry
        .parse(&input(vec![0u8; 2048], "audio/mpeg", "voice.mp3"))
        .expect_err("media input too large");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert_eq!(error.details()["max_input_bytes"], 1024);

    assert_eq!(registry.max_input_bytes(), 4);
    assert_eq!(registry.max_media_input_bytes(), 1024);
    assert_eq!(registry.max_text_chars(), limits::MAX_TEXT_CHARS);
}

#[test]
fn the_output_limit_counts_unicode_characters() {
    let mut registry =
        ParserRegistry::with_limits(limits::MAX_INPUT_BYTES, limits::MAX_MEDIA_INPUT_BYTES, 3)
            .expect("valid limits");
    registry
        .register(parser(
            "test.fixed",
            "1",
            1,
            ".fixed",
            Behavior::Fixed("👍👍👍"),
        ))
        .expect("register");

    let parsed = registry
        .parse(&input(b"", "application/x-fixed", "a.fixed"))
        .expect("three scalars fit three characters");
    assert_eq!(parsed.text(), "👍👍👍");

    let mut small =
        ParserRegistry::with_limits(limits::MAX_INPUT_BYTES, limits::MAX_MEDIA_INPUT_BYTES, 2)
            .expect("valid limits");
    small
        .register(parser(
            "test.fixed",
            "1",
            1,
            ".fixed",
            Behavior::Fixed("👍👍👍"),
        ))
        .expect("register");
    let error = small
        .parse(&input(b"", "application/x-fixed", "a.fixed"))
        .expect_err("output too large");
    assert_eq!(error.code(), ErrorCode::TextTooLarge);
    assert_eq!(error.details()["text_length"], 3);
    assert_eq!(error.details()["max_text_chars"], 2);
    assert_eq!(error.details()["parser_id"], "test.fixed");
}

#[test]
fn a_result_must_name_the_selected_parser_and_version() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.wrong-id", "1", 1, ".wid", Behavior::WrongId))
        .expect("register");
    let error = registry
        .parse(&input(b"x", "application/x-wid", "a.wid"))
        .expect_err("wrong id");
    assert_eq!(error.code(), ErrorCode::ParserContractError);
    assert!(error.message().contains("does not match"));
    assert_eq!(error.details()["parser_id"], "test.wrong-id");
    assert_eq!(error.details()["result_parser_id"], "test.someone-else");

    let mut registry = ParserRegistry::new();
    registry
        .register(parser(
            "test.wrong-version",
            "1",
            1,
            ".wver",
            Behavior::WrongVersion,
        ))
        .expect("register");
    let error = registry
        .parse(&input(b"x", "application/x-wver", "a.wver"))
        .expect_err("wrong version");
    assert_eq!(error.code(), ErrorCode::ParserContractError);
    assert_eq!(error.details()["parser_version"], "1");
    assert_eq!(error.details()["result_parser_version"], "999");
}

#[test]
fn ids_are_compared_after_trimming_like_the_contract_normalises_them() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser(
            "  test.trimmed  ",
            " 1 ",
            1,
            ".trim",
            Behavior::Echo,
        ))
        .expect("register");
    let parsed = registry
        .parse(&input(b"ok", "application/x-trim", "a.trim"))
        .expect("trimmed ids compare equal");
    assert_eq!(parsed.parser_id(), "test.trimmed");
    assert_eq!(parsed.parser_version(), "1");
}

#[test]
fn a_panic_is_isolated_and_never_leaks_its_payload() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.panic", "1", 1, ".boom", Behavior::Panic))
        .expect("register");
    let error = registry
        .parse(&input(b"x", "application/x-boom", "a.boom"))
        .expect_err("panic must become an error");
    assert_eq!(error.code(), ErrorCode::ParseFailed);
    assert_eq!(error.details()["parser_id"], "test.panic");
    assert_eq!(error.details()["parser_version"], "1");
    assert_eq!(error.details()["reason"], "panic");
    assert!(
        !format!("{error:?}").contains("secret-boom"),
        "panic payload must be discarded: {error:?}"
    );
}

#[test]
fn stable_parser_errors_pass_through_unchanged() {
    let original = IwError::validation("field", "structured failure").with_detail("marker", 7);
    let mut registry = ParserRegistry::new();
    registry
        .register(parser(
            "test.fail",
            "1",
            1,
            ".fail",
            Behavior::Fail(original.clone()),
        ))
        .expect("register");
    let error = registry
        .parse(&input(b"x", "application/x-fail", "a.fail"))
        .expect_err("stable error");
    assert_eq!(error.code(), original.code());
    assert_eq!(error.message(), original.message());
    assert_eq!(error.details(), original.details());
}

#[test]
fn empty_text_is_a_valid_document_at_the_contract_layer() {
    let mut registry = ParserRegistry::new();
    registry
        .register(parser("test.empty", "1", 1, ".empty", Behavior::Fixed("")))
        .expect("register");
    let parsed = registry
        .parse(&input(b"", "application/x-empty", "a.empty"))
        .expect("empty text is allowed");
    assert_eq!(parsed.text(), "");
    assert_eq!(parsed.text_length(), 0);
}

#[test]
fn unregistering_a_middle_parser_keeps_the_remaining_positions_valid() {
    let mut registry = ParserRegistry::new();
    for (id, extension) in [("test.a", ".a"), ("test.b", ".b"), ("test.c", ".c")] {
        registry
            .register(parser(id, "1", 1, extension, Behavior::Echo))
            .expect("register");
    }
    assert!(registry.unregister("test.b"));
    assert_eq!(registry.parser_ids(), vec!["test.a", "test.c"]);
    assert!(registry.get("test.a").is_some());
    assert!(registry.get("test.b").is_none());
    assert!(registry.get("test.c").is_some());
    assert_eq!(
        registry
            .select(&input(b"", "application/octet-stream", "x.c"))
            .expect("select after removal")
            .id(),
        "test.c"
    );
    // A new registration must not collide with the re-indexed entries.
    registry
        .register(parser("test.d", "1", 1, ".d", Behavior::Echo))
        .expect("register after removal");
    assert_eq!(registry.parser_ids(), vec!["test.a", "test.c", "test.d"]);
    assert_eq!(
        registry
            .select(&input(b"", "application/octet-stream", "x.a"))
            .expect("select a")
            .id(),
        "test.a"
    );
}

#[test]
fn the_default_document_budget_is_five_mebibytes_and_media_is_wider() {
    let registry = ParserRegistry::new();
    let at_limit = vec![0u8; limits::MAX_INPUT_BYTES];
    let error = registry
        .parse(&input(at_limit, "application/octet-stream", "big.bin"))
        .expect_err("no parser matches");
    assert_eq!(
        error.code(),
        ErrorCode::UnsupportedFormat,
        "exactly at the limit must reach format selection"
    );

    let over = vec![0u8; limits::MAX_INPUT_BYTES + 1];
    let error = registry
        .parse(&input(over.clone(), "application/octet-stream", "big.bin"))
        .expect_err("one byte over the limit");
    assert_eq!(error.code(), ErrorCode::InputTooLarge);
    assert_eq!(error.details()["max_input_bytes"], limits::MAX_INPUT_BYTES);

    // The same bytes are fine as media, because that budget is much wider.
    let error = registry
        .parse(&input(over, "audio/mpeg", "voice.mp3"))
        .expect_err("no parser matches media either");
    assert_eq!(
        error.code(),
        ErrorCode::UnsupportedFormat,
        "media must not be rejected by the document budget"
    );
}

#[test]
fn the_registry_and_its_inputs_are_send_and_sync() {
    // Workers parse from a thread pool, so these types must cross threads.
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ParserRegistry>();
    assert_send_sync::<ParseInput>();
    assert_send_sync::<ParsedDocument>();
    assert_send_sync::<inflow_parsing::TextParser>();
    assert_send_sync::<inflow_parsing::MarkdownParser>();
    assert_send_sync::<inflow_parsing::JsonParser>();
    assert_send_sync::<inflow_parsing::HtmlParser>();
    assert_send_sync::<inflow_parsing::TextChunker>();
    assert_send_sync::<inflow_parsing::Classification>();
}

#[test]
fn zero_limits_are_rejected() {
    for result in [
        ParserRegistry::with_limits(0, 1, 1),
        ParserRegistry::with_limits(1, 0, 1),
        ParserRegistry::with_limits(1, 1, 0),
    ] {
        let error = result.expect_err("zero budget");
        assert_eq!(error.code(), ErrorCode::ValidationError);
    }
    let registry = ParserRegistry::default();
    assert_eq!(registry.max_input_bytes(), limits::MAX_INPUT_BYTES);
    assert_eq!(
        registry.max_media_input_bytes(),
        limits::MAX_MEDIA_INPUT_BYTES
    );
    assert_eq!(registry.max_text_chars(), limits::MAX_TEXT_CHARS);
    assert!(registry.is_empty());
}
