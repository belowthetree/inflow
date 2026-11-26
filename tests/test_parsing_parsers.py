"""Tests for the parser contract, registry, and built-in text parsers."""

from __future__ import annotations

import json

import pytest

from infoworld.domain.errors import ValidationError
from infoworld.parsing import (
    ParserCapabilities,
    ParserContractError,
    ParserExecutionError,
    ParserInput,
    ParserInputError,
    ParserInputTooLargeError,
    ParserOutputTooLargeError,
    ParserPlugin,
    ParserRegistrationError,
    ParserRegistry,
    ParserResult,
    UnsupportedFormatError,
    build_default_registry,
)

ITEM_ID = "00000000-0000-0000-0000-000000000001"
ASSET_ID = "00000000-0000-0000-0000-000000000002"


def make_input(
    data: bytes | str,
    *,
    mime_type: str = "text/plain",
    name: str = "note.txt",
    **kwargs,
) -> ParserInput:
    if isinstance(data, str):
        data = data.encode("utf-8")
    return ParserInput(
        item_id=ITEM_ID,
        asset_id=ASSET_ID,
        data=data,
        mime_type=mime_type,
        original_name=name,
        **kwargs,
    )


@pytest.fixture
def registry() -> ParserRegistry:
    return build_default_registry()


def test_parser_input_normalises_and_exposes_provenance() -> None:
    parser_input = make_input(
        "héllo",
        mime_type="Text/Plain; charset=utf-8",
        name="Report.TXT",
        source_locator="object:aa/bb/hash",
    )
    assert parser_input.mime_type == "text/plain"
    assert parser_input.extension == ".txt"
    assert parser_input.size_bytes == len("héllo".encode("utf-8"))
    assert parser_input.source_locator == "object:aa/bb/hash"


def test_parser_input_rejects_invalid_values() -> None:
    with pytest.raises(ValidationError):
        ParserInput(
            item_id="not-a-uuid",
            data=b"x",
            mime_type="text/plain",
            original_name="x.txt",
        )
    with pytest.raises(ValidationError):
        make_input(b"x", name="   ")
    with pytest.raises(ValidationError):
        make_input("x", mime_type="not a mime")


def test_text_parser_reads_utf8_and_metadata() -> None:
    result = build_default_registry().parse(make_input("第一行\nline two\n"))
    assert result.parser_id == "builtin.text"
    assert result.parser_version == "1"
    assert result.text == "第一行\nline two\n"
    assert result.metadata["encoding"] == "utf-8"
    assert result.metadata["line_count"] == 2
    assert result.warnings == ()


def test_text_parser_strips_utf8_bom() -> None:
    result = build_default_registry().parse(
        make_input(b"\xef\xbb\xbfhello", name="bom.txt")
    )
    assert result.text == "hello"
    assert result.metadata["byte_order_mark"] is True
    assert "byte-order mark" in result.warnings[0]


@pytest.mark.parametrize(
    ("data", "code"),
    [
        (b"\xff\xfeh\x00i\x00", "unsupported_encoding"),
        (b"\x00\x00\xfe\xff", "unsupported_encoding"),
        (b"hello\x00world", "binary_content"),
        (b"\xc3\x28", "text_encoding_error"),
    ],
)
def test_text_parser_rejects_non_utf8_or_binary(data: bytes, code: str) -> None:
    with pytest.raises(ParserInputError) as caught:
        build_default_registry().parse(make_input(data))
    assert caught.value.code == code


def test_text_parser_preserves_suspicious_content_without_executing() -> None:
    payload = "__import__('os').system('echo pwned')\n<script>alert(1)</script>"
    result = build_default_registry().parse(make_input(payload))
    assert result.text == payload


def test_markdown_parser_extracts_headings_and_preserves_source() -> None:
    source = "# Trip plan\n\n## Day 1\n\n```\n# not a heading\n```\nBody text\n"
    result = build_default_registry().parse(
        make_input(source, mime_type="text/markdown", name="plan.md")
    )
    assert result.parser_id == "builtin.markdown"
    assert result.text == source
    assert result.title == "Trip plan"
    assert result.metadata["headings"] == [
        {"level": 1, "text": "Trip plan"},
        {"level": 2, "text": "Day 1"},
    ]
    assert result.metadata["heading_count"] == 2


def test_markdown_parser_warns_on_unbalanced_fence() -> None:
    result = build_default_registry().parse(
        make_input("```\nunclosed\n", name="broken.md", mime_type="text/markdown")
    )
    assert "unbalanced Markdown code fence" in result.warnings


def test_json_parser_emits_deterministic_canonical_text() -> None:
    result = build_default_registry().parse(
        make_input('{"b": 2, "a": [1, 2]}', mime_type="application/json", name="d.json")
    )
    assert result.parser_id == "builtin.json"
    assert result.metadata["root_type"] == "object"
    assert result.metadata["item_count"] == 2
    assert result.text.index('"a"') < result.text.index('"b"')
    assert json.loads(result.text) == {"a": [1, 2], "b": 2}


def test_json_parser_accepts_suffix_and_bom() -> None:
    payload = b'\xef\xbb\xbf{"ok": true}'
    result = build_default_registry().parse(
        make_input(payload, mime_type="application/ld+json", name="data.json")
    )
    assert result.parser_id == "builtin.json"
    assert json.loads(result.text) == {"ok": True}


@pytest.mark.parametrize(
    "payload",
    ['{"a": }', '{"a": NaN}', "[" * 2000 + "]" * 2000],
)
def test_json_parser_reports_invalid_documents(payload: str) -> None:
    with pytest.raises(ParserInputError) as caught:
        build_default_registry().parse(
            make_input(payload, mime_type="application/json", name="bad.json")
        )
    assert caught.value.code in {"invalid_json", "json_too_deep"}


def test_json_error_includes_line_and_column() -> None:
    with pytest.raises(ParserInputError) as caught:
        build_default_registry().parse(
            make_input("{\n  \"a\":\n}", mime_type="application/json", name="bad.json")
        )
    assert caught.value.code == "invalid_json"
    assert caught.value.details["line"] >= 1
    assert caught.value.details["column"] >= 1


def test_registry_selects_most_specific_parser(registry: ParserRegistry) -> None:
    assert registry.select(make_input("x", name="a.txt")).id == "builtin.text"
    assert (
        registry.select(
            make_input("x", mime_type="text/plain", name="a.md")
        ).id
        == "builtin.markdown"
    )
    assert (
        registry.select(
            make_input("x", mime_type="application/json", name="a.bin")
        ).id
        == "builtin.json"
    )


def test_unknown_format_is_diagnosable(registry: ParserRegistry) -> None:
    with pytest.raises(UnsupportedFormatError) as caught:
        registry.parse(make_input(b"\x00\x01", mime_type="application/x-unknown", name="x.bin"))
    details = caught.value.details
    assert details["mime_type"] == "application/x-unknown"
    assert details["extension"] == ".bin"
    assert "builtin.text" in details["registered_parsers"]


def test_registry_enforces_input_byte_limit() -> None:
    small = build_default_registry(max_input_bytes=4)
    with pytest.raises(ParserInputTooLargeError) as caught:
        small.parse(make_input("12345"))
    assert caught.value.details["max_input_bytes"] == 4


class _EchoParser(ParserPlugin):
    id = "test.echo"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"application/x-echo"}),
        extensions=frozenset({".echo"}),
        priority=50,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        return ParserResult(
            text=parser_input.data.decode("utf-8", errors="replace"),
            parser_id=self.id,
            parser_version=self.version,
        )


def test_registry_enforces_canonical_text_limit() -> None:
    registry = ParserRegistry(max_text_chars=3)
    registry.register(_EchoParser())
    with pytest.raises(ParserOutputTooLargeError) as caught:
        registry.parse(
            make_input("abcd", mime_type="application/x-echo", name="a.echo")
        )
    assert caught.value.details["max_text_chars"] == 3


class _BrokenResultParser(_EchoParser):
    id = "test.broken"
    version = "1"

    def parse(self, parser_input: ParserInput):
        return "not a result"


class _WrongIdParser(_EchoParser):
    id = "test.wrong-id"
    version = "1"

    def parse(self, parser_input: ParserInput) -> ParserResult:
        return ParserResult(
            text="x", parser_id="test.someone-else", parser_version=self.version
        )


class _ExplodingParser(_EchoParser):
    id = "test.exploding"
    version = "1"

    def parse(self, parser_input: ParserInput) -> ParserResult:
        raise RuntimeError("boom")


def test_parser_contract_violations_are_explicit() -> None:
    registry = ParserRegistry()
    registry.register(_BrokenResultParser())
    with pytest.raises(ParserContractError):
        registry.parse(
            make_input("x", mime_type="application/x-echo", name="a.echo")
        )

    registry = ParserRegistry()
    registry.register(_WrongIdParser())
    with pytest.raises(ParserContractError) as caught:
        registry.parse(
            make_input("x", mime_type="application/x-echo", name="a.echo")
        )
    assert "does not match" in caught.value.message


def test_unexpected_parser_exception_is_wrapped_and_retryable() -> None:
    registry = ParserRegistry()
    registry.register(_ExplodingParser())
    with pytest.raises(ParserExecutionError) as caught:
        registry.parse(
            make_input("x", mime_type="application/x-echo", name="a.echo")
        )
    assert caught.value.retryable is True
    assert caught.value.details["exception_type"] == "RuntimeError"


def test_duplicate_registration_requires_replace() -> None:
    registry = ParserRegistry()
    registry.register(_EchoParser())
    with pytest.raises(ParserRegistrationError):
        registry.register(_EchoParser())
    registry.register(_EchoParser(), replace=True)
    assert registry.parser_ids == ("test.echo",)
    assert registry.unregister("test.echo") is True
    assert registry.parser_ids == ()


def test_empty_text_is_a_valid_document() -> None:
    result = build_default_registry().parse(make_input(b""))
    assert result.text == ""
    assert result.metadata["line_count"] == 0
