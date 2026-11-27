"""Service-level tests for URL capture (metadata only, no network)."""

from __future__ import annotations

import socket

import pytest

from infoworld import InfoService
from infoworld.domain import ItemType, SecurityLevel, SourceKind
from infoworld.domain.errors import (
    InvalidUrlError,
    SecurityViolationError,
)


@pytest.fixture
def service(tmp_path):
    instance = InfoService(tmp_path / "data")
    try:
        yield instance
    finally:
        instance.close()


def test_capture_url_persists_url_without_fetching(tmp_path, service, monkeypatch) -> None:
    def refuse_network(*args, **kwargs):
        raise AssertionError("URL capture must not open a network socket")

    monkeypatch.setattr(socket, "socket", refuse_network)
    url = "https://example.com/docs/page?q=1#section"
    item = service.capture_url(url, metadata={"note": "manual"})

    assert item.primary_type is ItemType.WEBPAGE
    assert item.title == "example.com/docs/page"
    assert item.format is None
    detail = service.get_item(item.id)
    assert len(detail.sources) == 1
    assert detail.sources[0].kind is SourceKind.URL
    assert detail.sources[0].uri == url
    assert detail.sources[0].metadata["note"] == "manual"
    assert detail.assets == ()
    assert detail.documents == ()
    assert len(detail.revisions) == 1
    assert detail.revisions[0].patch["operation"] == "capture_url"

    service.close()
    reopened = InfoService(tmp_path / "data")
    try:
        assert reopened.get_item(item.id).sources[0].uri == url
    finally:
        reopened.close()


def test_capture_url_title_and_policy_options(service) -> None:
    item = service.capture_url(
        "http://localhost:8080/path",
        title="Local service",
        security_level=SecurityLevel.PRIVATE,
        source_app="test-suite",
    )
    detail = service.get_item(item.id)
    assert item.title == "Local service"
    assert item.security_level is SecurityLevel.PRIVATE
    assert detail.sources[0].source_app == "test-suite"


@pytest.mark.parametrize(
    "url",
    [
        "",
        "example.com",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "file:///C:/secret.txt",
        "https://",
        "https://user:password@example.com",
        "https://exa mple.com/a",
        "https://example.com:99999",
        "https://example.com/\nnext",
        "https://example.com/" + "a" * 5000,
        None,
        42,
    ],
)
def test_capture_url_rejects_invalid_urls(service, url) -> None:
    with pytest.raises(InvalidUrlError):
        service.capture_url(url)  # type: ignore[arg-type]
    assert service.list_items() == []


def test_capture_url_rejects_secret_items(service) -> None:
    with pytest.raises(SecurityViolationError):
        service.capture_url(
            "https://example.com/private", security_level=SecurityLevel.SECRET
        )
    assert service.list_items() == []
