"""JSON parsing to searchable canonical text.

JSON is validated with the standard library and re-serialised deterministically
(sorted keys, indented, UTF-8 preserved).  Non-standard constants such as
``NaN``/``Infinity`` and excessively deep nesting are rejected.  Nothing in the
payload is evaluated or executed.
"""

from __future__ import annotations

import json
from typing import Any

from .contracts import ParserCapabilities, ParserInput, ParserPlugin, ParserResult
from .errors import ParserInputError
from .text import decode_utf8_text


def _reject_constant(value: str) -> Any:
    raise ValueError(f"non-standard JSON constant: {value}")


class JsonParser(ParserPlugin):
    """Validated, pretty-printed JSON canonical text."""

    id = "builtin.json"
    version = "1"
    capabilities = ParserCapabilities(
        mime_types=frozenset({"application/json", "text/json"}),
        mime_suffixes=("+json",),
        extensions=frozenset({".json"}),
        priority=30,
    )

    def parse(self, parser_input: ParserInput) -> ParserResult:
        text, had_bom = decode_utf8_text(parser_input.data)
        try:
            document = json.loads(text, parse_constant=_reject_constant)
        except json.JSONDecodeError as exc:
            raise ParserInputError(
                "JSON is malformed",
                code="invalid_json",
                details={
                    "line": exc.lineno,
                    "column": exc.colno,
                    "reason": exc.msg,
                },
            ) from exc
        except RecursionError as exc:
            raise ParserInputError(
                "JSON nesting is too deep",
                code="json_too_deep",
            ) from exc
        except ValueError as exc:
            raise ParserInputError(
                "JSON contains a non-standard value",
                code="invalid_json",
            ) from exc

        try:
            canonical = json.dumps(
                document,
                ensure_ascii=False,
                allow_nan=False,
                indent=2,
                sort_keys=True,
            )
        except (TypeError, ValueError, RecursionError) as exc:
            raise ParserInputError(
                "JSON cannot be normalised",
                code="invalid_json",
            ) from exc

        if isinstance(document, dict):
            root_type = "object"
            item_count = len(document)
        elif isinstance(document, list):
            root_type = "array"
            item_count = len(document)
        else:
            root_type = type(document).__name__
            item_count = 1

        warnings = (
            ("stripped UTF-8 byte-order mark",) if had_bom else ()
        )
        return ParserResult(
            text=canonical,
            parser_id=self.id,
            parser_version=self.version,
            metadata={
                "encoding": "utf-8",
                "size_bytes": parser_input.size_bytes,
                "root_type": root_type,
                "item_count": item_count,
            },
            warnings=warnings,
            source_locator=parser_input.source_locator,
        )
