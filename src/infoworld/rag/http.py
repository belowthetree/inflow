"""Minimal JSON-over-HTTP transport used by optional model providers.

Only the standard library is used so the offline core keeps working without
extra packages.  The module-level :func:`post_json` and :func:`get_json` are
deliberately small and replaceable: tests monkeypatch them instead of opening
sockets, and every failure is converted into a stable
:class:`~infoworld.domain.errors.InfoWorldError` subclass so callers never see
urllib tracebacks.
"""

from __future__ import annotations

import json
import urllib.error
import urllib.request
from typing import Any, Mapping

from ..domain.errors import InfoWorldError

__all__ = [
    "HttpTransportError",
    "get_json",
    "post_json",
]

_SAFE_ERROR_BODY_CHARS = 300
# Some providers (OpenCode in particular) sit behind a WAF that rejects generic
# HTTP-library user agents.  Identify this client honestly instead of either
# pretending to be a browser or sending Python-urllib's default signature.
USER_AGENT = "InfoWorld/0.1 (desktop agent)"


class HttpTransportError(InfoWorldError):
    """A model provider endpoint could not be reached or returned junk."""

    default_code = "model_http_error"


def post_json(
    url: str,
    payload: Mapping[str, Any],
    *,
    headers: Mapping[str, str] | None = None,
    timeout: float = 30.0,
) -> dict[str, Any]:
    """POST a JSON object and decode a JSON object response.

    Network errors, non-2xx statuses, and malformed bodies all raise
    :class:`HttpTransportError` with a scrubbed message: response bodies are
    truncated and API keys are never included (they live only in headers).
    """

    _validate_request(url, timeout)
    body = json.dumps(dict(payload), ensure_ascii=False).encode("utf-8")
    request_headers = {
        "Content-Type": "application/json",
        "User-Agent": USER_AGENT,
    }
    if headers:
        request_headers.update(
            {str(key): str(value) for key, value in headers.items()}
        )
    request = urllib.request.Request(
        url.strip(),
        data=body,
        headers=request_headers,
        method="POST",
    )
    return _read_json_object(request, timeout)


def get_json(
    url: str,
    *,
    headers: Mapping[str, str] | None = None,
    timeout: float = 30.0,
) -> dict[str, Any]:
    """GET a JSON object using the same scrubbed failures as :func:`post_json`.

    Model discovery needs a read-only request; keeping it here means provider
    adapters never build ``urllib`` objects themselves and tests can replace a
    single function.
    """

    _validate_request(url, timeout)
    request_headers = {"Accept": "application/json", "User-Agent": USER_AGENT}
    if headers:
        request_headers.update(
            {str(key): str(value) for key, value in headers.items()}
        )
    request = urllib.request.Request(
        url.strip(),
        headers=request_headers,
        method="GET",
    )
    return _read_json_object(request, timeout)


def _validate_request(url: str, timeout: float) -> None:
    if not isinstance(url, str) or not url.strip():
        raise HttpTransportError("model endpoint URL is empty")
    if isinstance(timeout, bool) or not isinstance(timeout, (int, float)):
        raise HttpTransportError("model endpoint timeout is invalid")
    if timeout <= 0:
        raise HttpTransportError("model endpoint timeout must be positive")


def _read_json_object(
    request: urllib.request.Request, timeout: float
) -> dict[str, Any]:
    try:
        with urllib.request.urlopen(request, timeout=float(timeout)) as response:
            raw = response.read(8 * 1024 * 1024 + 1)
    except urllib.error.HTTPError as exc:
        detail = ""
        try:
            detail = exc.read(_SAFE_ERROR_BODY_CHARS).decode(
                "utf-8", errors="replace"
            )
        except Exception:  # noqa: BLE001 - diagnostics are best effort
            detail = ""
        raise HttpTransportError(
            f"model endpoint returned HTTP {exc.code}"
            + (f": {detail}" if detail else ""),
            details={"status": exc.code},
        ) from None
    except urllib.error.URLError as exc:
        raise HttpTransportError(
            "model endpoint is unreachable",
            details={"reason": type(exc.reason).__name__},
        ) from None
    except TimeoutError:
        raise HttpTransportError("model endpoint timed out") from None
    except OSError:
        raise HttpTransportError("model endpoint request failed") from None
    if len(raw) > 8 * 1024 * 1024:
        raise HttpTransportError("model endpoint response is too large")
    try:
        decoded = json.loads(raw.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError):
        raise HttpTransportError(
            "model endpoint returned invalid JSON"
        ) from None
    if not isinstance(decoded, dict):
        raise HttpTransportError("model endpoint returned unexpected JSON")
    return decoded
