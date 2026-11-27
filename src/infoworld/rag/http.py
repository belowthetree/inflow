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
from typing import Any, Callable, Iterator, Mapping

from ..domain.errors import InfoWorldError

__all__ = [
    "HttpStreamCancelled",
    "HttpTransportError",
    "get_json",
    "post_json",
    "post_stream",
]

_SAFE_ERROR_BODY_CHARS = 300
#: Upper bound for one streamed response body (SSE/NDJSON).  A runaway model
#: stream must never exhaust core memory, so the reader stops with a scrubbed
#: transport error once this many *bytes* have been read.
MAX_STREAM_BYTES = 8 * 1024 * 1024
#: Upper bound for one physical line; providers send one event per line.
MAX_STREAM_LINE_BYTES = 1 * 1024 * 1024
# Some providers (OpenCode in particular) sit behind a WAF that rejects generic
# HTTP-library user agents.  Identify this client honestly instead of either
# pretending to be a browser or sending Python-urllib's default signature.
USER_AGENT = "InfoWorld/0.1 (desktop agent)"


class HttpTransportError(InfoWorldError):
    """A model provider endpoint could not be reached or returned junk."""

    default_code = "model_http_error"


class HttpStreamCancelled(Exception):
    """The caller's ``cancel`` flag was set while a response stream was open.

    Deliberately *not* an :class:`~infoworld.domain.errors.InfoWorldError`: a
    cancellation is a caller action rather than a provider failure, so provider
    adapters convert it into their own partial-reply signal instead of mapping
    it to ``llm_unavailable``.
    """


class _StreamLines:
    """Line iterator over one open streaming HTTP response.

    Returned by :func:`post_stream`; also a context manager so callers can
    close the socket deterministically.  Iteration enforces the byte caps,
    checks the cancellation callback before every read, and normalises every
    line to text without its trailing ``\\r\\n``.
    """

    def __init__(
        self,
        response: Any,
        cancel: Callable[[], bool] | None = None,
    ) -> None:
        self._response = response
        self._cancel = cancel
        self._total_bytes = 0
        self._closed = False

    def __enter__(self) -> "_StreamLines":
        return self

    def __exit__(self, *exc_info: Any) -> None:
        self.close()

    def close(self) -> None:
        if self._closed:
            return
        self._closed = True
        try:
            self._response.close()
        except Exception:  # noqa: BLE001 - closing is best effort
            pass

    def __iter__(self) -> Iterator[str]:
        try:
            while True:
                if _cancel_requested(self._cancel):
                    raise HttpStreamCancelled()
                try:
                    line = self._response.readline(MAX_STREAM_LINE_BYTES + 1)
                except (TimeoutError, OSError):
                    raise HttpTransportError(
                        "model endpoint stream failed"
                    ) from None
                if not line:
                    return
                if len(line) > MAX_STREAM_LINE_BYTES:
                    raise HttpTransportError(
                        "model endpoint response line is too large"
                    )
                self._total_bytes += len(line)
                if self._total_bytes > MAX_STREAM_BYTES:
                    raise HttpTransportError(
                        "model endpoint response is too large"
                    )
                yield line.decode("utf-8", errors="replace").rstrip("\r\n")
        finally:
            self.close()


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
    request = urllib.request.Request(
        url.strip(),
        data=body,
        headers=_post_headers(headers),
        method="POST",
    )
    return _read_json_object(request, timeout)


def post_stream(
    url: str,
    payload: Mapping[str, Any],
    *,
    headers: Mapping[str, str] | None = None,
    timeout: float = 30.0,
    cancel: Callable[[], bool] | None = None,
) -> _StreamLines:
    """POST a JSON object and stream the response body line by line.

    The returned object is an iterator of decoded lines *and* a context
    manager.  Opening failures (connection, non-2xx status) raise
    :class:`HttpTransportError` before any line is read, with the same
    scrubbed messages as :func:`post_json`.  While iterating, the cancellation
    callback is checked before every read; a set flag raises
    :class:`HttpStreamCancelled` and closes the socket.
    """

    _validate_request(url, timeout)
    if cancel is not None and not callable(cancel):
        raise HttpTransportError("model endpoint cancel flag is invalid")
    body = json.dumps(dict(payload), ensure_ascii=False).encode("utf-8")
    request = urllib.request.Request(
        url.strip(),
        data=body,
        headers=_post_headers(headers),
        method="POST",
    )
    return _StreamLines(_open_request(request, timeout), cancel)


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


def _post_headers(
    headers: Mapping[str, str] | None,
) -> dict[str, str]:
    request_headers = {
        "Content-Type": "application/json",
        "User-Agent": USER_AGENT,
    }
    if headers:
        request_headers.update(
            {str(key): str(value) for key, value in headers.items()}
        )
    return request_headers


def _validate_request(url: str, timeout: float) -> None:
    if not isinstance(url, str) or not url.strip():
        raise HttpTransportError("model endpoint URL is empty")
    if isinstance(timeout, bool) or not isinstance(timeout, (int, float)):
        raise HttpTransportError("model endpoint timeout is invalid")
    if timeout <= 0:
        raise HttpTransportError("model endpoint timeout must be positive")


def _open_request(
    request: urllib.request.Request, timeout: float
) -> Any:
    """Open a request, converting every open failure to a scrubbed error."""

    try:
        return urllib.request.urlopen(request, timeout=float(timeout))
    except urllib.error.HTTPError as exc:
        raise _http_transport_error(exc) from None
    except urllib.error.URLError as exc:
        raise HttpTransportError(
            "model endpoint is unreachable",
            details={"reason": type(exc.reason).__name__},
        ) from None
    except TimeoutError:
        raise HttpTransportError("model endpoint timed out") from None
    except OSError:
        raise HttpTransportError("model endpoint request failed") from None


def _http_transport_error(
    exc: urllib.error.HTTPError,
) -> HttpTransportError:
    detail = ""
    try:
        detail = exc.read(_SAFE_ERROR_BODY_CHARS).decode(
            "utf-8", errors="replace"
        )
    except Exception:  # noqa: BLE001 - diagnostics are best effort
        detail = ""
    return HttpTransportError(
        f"model endpoint returned HTTP {exc.code}"
        + (f": {detail}" if detail else ""),
        details={"status": exc.code},
    )


def _cancel_requested(cancel: Callable[[], bool] | None) -> bool:
    if cancel is None:
        return False
    try:
        return bool(cancel())
    except Exception:  # noqa: BLE001 - a broken flag must not break reading
        return False


def _read_json_object(
    request: urllib.request.Request, timeout: float
) -> dict[str, Any]:
    with _open_request(request, timeout) as response:
        try:
            raw = response.read(8 * 1024 * 1024 + 1)
        except urllib.error.URLError as exc:
            raise HttpTransportError(
                "model endpoint is unreachable",
                details={"reason": type(exc.reason).__name__},
            ) from None
        except (TimeoutError, OSError):
            raise HttpTransportError(
                "model endpoint request failed"
            ) from None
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
