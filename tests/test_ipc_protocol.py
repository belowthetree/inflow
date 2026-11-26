"""Protocol-level tests that do not need a named pipe."""

from __future__ import annotations

import json

import pytest

from infoworld.ipc.protocol import (
    APPLICATION_ERROR,
    INTERNAL_ERROR,
    INVALID_PARAMS,
    INVALID_REQUEST,
    MAX_FRAME_BYTES,
    METHOD_NOT_FOUND,
    PARSE_ERROR,
    PROTOCOL_VERSION,
    UNAUTHORIZED,
    CoreDispatcher,
    decode_frame_body,
    encode_frame,
    parse_request,
)

_TOKEN = "t" * 48


class FakeAPI:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.fail_with: dict | None = None

    def invoke(self, operation: str, **kwargs):
        self.calls.append((operation, kwargs))
        if self.fail_with is not None:
            return {"ok": False, "error": self.fail_with}
        return {"ok": True, "data": {"operation": operation, "params": kwargs}}


def _request(**overrides):
    payload = {
        "jsonrpc": "2.0",
        "id": "req-1",
        "method": "ping",
        "params": {},
        "infoworld_token": _TOKEN,
    }
    payload.update(overrides)
    return payload


def _dispatch(payload, *, token=_TOKEN, api=None, **kwargs):
    dispatcher = CoreDispatcher(api or FakeAPI(), token, **kwargs)
    return dispatcher.handle_frame(
        json.dumps(payload, ensure_ascii=False).encode("utf-8")
    )


def _error(result):
    assert "error" in result.response
    return result.response["error"]


def test_frame_roundtrip_preserves_unicode_and_limit() -> None:
    frame = encode_frame({"text": "项目 ✓"})
    length = int.from_bytes(frame[:4], "big")
    assert length == len(frame) - 4
    payload = decode_frame_body(frame[4:])
    assert payload["text"] == "项目 ✓"


@pytest.mark.parametrize(
    ("body", "code"),
    [
        (b"", "empty_frame"),
        (b"\xff\xfe", "invalid_encoding"),
        (b"{not json", "invalid_json"),
        (b"[1, 2, 3]", "invalid_payload"),
        (b"null", "invalid_payload"),
    ],
)
def test_decode_rejects_non_object_and_bad_encoding(body, code) -> None:
    with pytest.raises(Exception) as captured:
        decode_frame_body(body)
    assert getattr(captured.value, "code", None) == code


def test_encode_rejects_oversized_payload() -> None:
    with pytest.raises(Exception) as captured:
        encode_frame({"text": "x" * (MAX_FRAME_BYTES + 1)})
    assert captured.value.code == "frame_too_large"


def test_request_validation_rules() -> None:
    with pytest.raises(Exception) as missing_id:
        parse_request({"jsonrpc": "2.0", "method": "ping"})
    assert missing_id.value.rpc_code == INVALID_REQUEST
    assert missing_id.value.request_id is None

    with pytest.raises(Exception) as bad_id:
        parse_request(
            {"jsonrpc": "2.0", "id": True, "method": "ping"}
        )
    assert bad_id.value.rpc_code == INVALID_REQUEST

    with pytest.raises(Exception) as bad_version:
        parse_request(
            {"jsonrpc": "1.0", "id": 1, "method": "ping"}
        )
    assert bad_version.value.rpc_code == INVALID_REQUEST

    with pytest.raises(Exception) as bad_params:
        parse_request(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "ping",
                "params": [],
            }
        )
    assert bad_params.value.rpc_code == INVALID_PARAMS

    with pytest.raises(Exception) as no_token:
        parse_request({"jsonrpc": "2.0", "id": 1, "method": "ping"})
    assert no_token.value.rpc_code == UNAUTHORIZED


def test_ping_and_token_authentication() -> None:
    outcome = _dispatch(_request())
    assert outcome.response == {
        "jsonrpc": "2.0",
        "id": "req-1",
        "result": {"pong": True, "protocol_version": PROTOCOL_VERSION},
    }
    assert outcome.shutdown_requested is False

    denied = _dispatch(_request(infoworld_token="wrong" * 10))
    error = _error(denied)
    assert error["code"] == UNAUTHORIZED
    assert error["data"]["code"] == "unauthorized"
    assert _TOKEN not in json.dumps(denied.response)


def test_unknown_method_and_malformed_frame_do_not_leak() -> None:
    unknown = _dispatch(_request(method="not.a.method"))
    error = _error(unknown)
    assert error["code"] == METHOD_NOT_FOUND
    assert error["data"]["code"] == "method_not_found"

    malformed = CoreDispatcher(FakeAPI(), _TOKEN).handle_frame(b"{oops")
    error = _error(malformed)
    assert error["code"] == PARSE_ERROR
    assert malformed.response["id"] is None
    assert "Traceback" not in json.dumps(malformed.response)


def test_application_method_validation_and_dispatch() -> None:
    api = FakeAPI()
    outcome = _dispatch(
        _request(method="capture_text", params={"text": "hello"}),
        api=api,
    )
    assert outcome.response["result"]["operation"] == "capture_text"
    assert api.calls == [("capture_text", {"text": "hello"})]

    missing = _dispatch(
        _request(method="capture_text", params={}),
        api=api,
    )
    assert _error(missing)["code"] == INVALID_PARAMS
    assert _error(missing)["data"]["details"]["field"] == "text"

    extra = _dispatch(
        _request(
            method="capture_text",
            params={"text": "ok", "unexpected": True},
        ),
        api=api,
    )
    assert _error(extra)["code"] == INVALID_PARAMS


def test_application_error_keeps_domain_code() -> None:
    api = FakeAPI()
    api.fail_with = {
        "code": "invalid_query",
        "message": "query must contain at least one word character",
        "details": {"field": "query"},
        "operation": "search",
    }
    outcome = _dispatch(
        _request(method="search", params={"query": "..."}), api=api
    )
    error = _error(outcome)
    assert error["code"] == APPLICATION_ERROR
    assert error["data"]["code"] == "invalid_query"
    assert error["data"]["operation"] == "search"


def test_unexpected_api_failure_becomes_generic_internal_error() -> None:
    class BrokenAPI:
        def invoke(self, operation, **kwargs):
            raise RuntimeError(r"C:\secret\path")

    outcome = _dispatch(
        _request(method="search", params={"query": "x"}),
        api=BrokenAPI(),
    )
    error = _error(outcome)
    assert error["code"] == INTERNAL_ERROR
    rendered = json.dumps(outcome.response)
    assert "secret" not in rendered
    assert "Traceback" not in rendered


def test_shutdown_requires_confirm_true_and_stops_after_response() -> None:
    missing = _dispatch(
        _request(method="core.shutdown", params={})
    )
    assert _error(missing)["code"] == INVALID_PARAMS
    assert missing.shutdown_requested is False

    accepted = _dispatch(
        _request(method="core.shutdown", params={"confirm": True})
    )
    assert accepted.response["result"] == {"stopping": True}
    assert accepted.shutdown_requested is True

    # 1 is not True: the contract requires the JSON boolean.
    rejected = _dispatch(
        _request(method="core.shutdown", params={"confirm": 1})
    )
    assert _error(rejected)["code"] == INVALID_PARAMS


def test_process_jobs_can_be_hidden_from_transport_whitelist() -> None:
    outcome = _dispatch(
        _request(method="process_jobs", params={}),
        allow_process_jobs=False,
    )
    assert _error(outcome)["code"] == METHOD_NOT_FOUND

    api = FakeAPI()
    allowed = _dispatch(
        _request(method="process_jobs", params={}), api=api
    )
    assert allowed.response["result"]["operation"] == "process_jobs"
    assert api.calls == [("process_jobs", {})]


def test_aggregate_detail_methods_are_whitelisted() -> None:
    api = FakeAPI()

    listed = _dispatch(
        _request(
            method="list_details",
            params={"limit": 20, "offset": 0},
        ),
        api=api,
    )
    assert listed.response["result"]["operation"] == "list_details"

    searched = _dispatch(
        _request(
            method="search_details",
            params={"query": "项目", "limit": 5},
        ),
        api=api,
    )
    assert searched.response["result"]["operation"] == "search_details"

    rejected = _dispatch(
        _request(method="search_details", params={"query": "x", "offset": 1}),
        api=api,
    )
    assert _error(rejected)["code"] == INVALID_PARAMS
