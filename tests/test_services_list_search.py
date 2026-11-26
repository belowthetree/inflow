"""Service-level tests for listing and safe full-text search."""

from __future__ import annotations

from types import SimpleNamespace

import pytest

from infoworld import InfoService
from infoworld.domain import ItemType, SecurityLevel
from infoworld.domain.errors import InvalidQueryError, ValidationError


@pytest.fixture
def corpus(tmp_path):
    service = InfoService(tmp_path / "data")
    source = tmp_path / "attachment.txt"
    source.write_text("plain attachment body", encoding="utf-8")
    try:
        alpha = service.capture_text(
            "项目 Alpha 计划：数据库迁移与备份。\n包含 Python 和 SQLite。",
            title="Alpha 计划",
        )
        search_notes = service.capture_text(
            "Python sqlite FTS5 search notes", title="Search Notes"
        )
        private = service.capture_text(
            "private alpha body", title="Private Memo", security_level=SecurityLevel.PRIVATE
        )
        file_item = service.capture_file(source, title="Attachment")
        url_item = service.capture_url("https://example.com/docs", title="Example Docs")
        yield SimpleNamespace(
            service=service,
            alpha=alpha,
            search_notes=search_notes,
            private=private,
            file_item=file_item,
            url_item=url_item,
        )
    finally:
        service.close()


def test_list_items_orders_and_paginates(corpus) -> None:
    service = corpus.service
    items = service.list_items()
    assert len(items) == 5
    created = [item.created_at for item in items]
    assert created == sorted(created, reverse=True)
    assert {item.id for item in items} == {
        corpus.alpha.id,
        corpus.search_notes.id,
        corpus.private.id,
        corpus.file_item.id,
        corpus.url_item.id,
    }

    first_page = service.list_items(limit=2)
    second_page = service.list_items(limit=2, offset=2)
    assert [item.id for item in first_page] == [item.id for item in items[:2]]
    assert [item.id for item in second_page] == [item.id for item in items[2:4]]
    assert not ({item.id for item in first_page} & {item.id for item in second_page})


def test_list_items_filters_by_type_and_security(corpus) -> None:
    service = corpus.service
    webpages = service.list_items(item_type=ItemType.WEBPAGE)
    assert [item.id for item in webpages] == [corpus.url_item.id]

    documents = service.list_items(item_type="document")
    assert [item.id for item in documents] == [corpus.file_item.id]

    private = service.list_items(security_level=SecurityLevel.PRIVATE)
    assert [item.id for item in private] == [corpus.private.id]

    assert service.list_items(item_type="webpage", security_level="private") == []


@pytest.mark.parametrize(
    ("limit", "offset"),
    [(0, 0), (201, 0), (-1, 0), (10, -1), (True, 0), (10, "0")],
)
def test_list_items_rejects_invalid_pagination(corpus, limit, offset) -> None:
    with pytest.raises(ValidationError):
        corpus.service.list_items(limit=limit, offset=offset)


def test_search_supports_cjk_english_and_snippets(corpus) -> None:
    service = corpus.service

    chinese = service.search("数据库")
    assert [result.item_id for result in chinese] == [corpus.alpha.id]
    assert "[数据库]" in chinese[0].snippet
    assert chinese[0].primary_type is ItemType.NOTE

    short_chinese = service.search("数据")
    assert [result.item_id for result in short_chinese] == [corpus.alpha.id]
    assert short_chinese[0].score == 0.0

    english = service.search("sqlite")
    assert {result.item_id for result in english} == {
        corpus.alpha.id,
        corpus.search_notes.id,
    }

    multi = service.search("Python notes")
    assert [result.item_id for result in multi] == [corpus.search_notes.id]

    title_match = service.search("Search")
    assert [result.item_id for result in title_match] == [corpus.search_notes.id]


def test_search_filters_and_limits(corpus) -> None:
    service = corpus.service
    assert {result.item_id for result in service.search("alpha")} == {
        corpus.alpha.id,
        corpus.private.id,
    }

    private = service.search("alpha", security_level=SecurityLevel.PRIVATE)
    assert [result.item_id for result in private] == [corpus.private.id]

    webpages = service.search("alpha", item_type=ItemType.WEBPAGE)
    assert webpages == []

    limited = service.search("alpha", limit=1)
    assert len(limited) == 1


def test_search_secret_filter_is_rejected(corpus) -> None:
    with pytest.raises(InvalidQueryError):
        corpus.service.search("alpha", security_level=SecurityLevel.SECRET)


@pytest.mark.parametrize("query", ["", "   ", '"', "!!!", None, 42])
def test_search_rejects_empty_or_punctuation_only_queries(corpus, query) -> None:
    with pytest.raises(InvalidQueryError):
        corpus.service.search(query)


@pytest.mark.parametrize("limit", [0, 101, -1, True])
def test_search_rejects_invalid_limits(corpus, limit) -> None:
    with pytest.raises(ValidationError):
        corpus.service.search("alpha", limit=limit)


@pytest.mark.parametrize(
    "query",
    [
        "NEAR(",
        "sqlite*",
        "sqlite-fts",
        "AND",
        "OR",
        "sqlite OR 1=1 --",
        "sqlite'; DROP TABLE items; --",
        '"" OR ""',
        "column:value",
        "^sqlite",
        "sqlite\r\nDROP",
    ],
)
def test_fts_special_characters_cannot_break_search(corpus, query) -> None:
    service = corpus.service
    results = service.search(query)
    assert isinstance(results, list)
    # The malicious-looking input must not remove items or corrupt the database.
    assert len(service.list_items()) == 5
    assert len(service.search("数据库")) == 1


def test_search_after_reopen(corpus, tmp_path) -> None:
    corpus.service.close()
    reopened = InfoService(tmp_path / "data")
    try:
        assert [result.item_id for result in reopened.search("数据库")] == [
            corpus.alpha.id
        ]
        assert len(reopened.list_items()) == 5
    finally:
        reopened.close()


def test_list_details_includes_related_records_in_list_order(corpus) -> None:
    service = corpus.service
    items = service.list_items(limit=5)
    details = service.list_details(limit=5)

    assert [detail.item.id for detail in details] == [item.id for item in items]
    alpha = next(detail for detail in details if detail.item.id == corpus.alpha.id)
    assert [source.kind.value for source in alpha.sources] == ["text"]
    assert [document.canonical_text for document in alpha.documents] == [
        "项目 Alpha 计划：数据库迁移与备份。\n包含 Python 和 SQLite。"
    ]
    assert [revision.revision for revision in alpha.revisions] == [1]


def test_list_details_respects_filters_and_pagination(corpus) -> None:
    service = corpus.service
    webpages = service.list_details(item_type=ItemType.WEBPAGE)
    assert [detail.item.id for detail in webpages] == [corpus.url_item.id]

    first_page = service.list_details(limit=2)
    second_page = service.list_details(limit=2, offset=2)
    assert len(first_page) == len(second_page) == 2
    assert not (
        {detail.item.id for detail in first_page}
        & {detail.item.id for detail in second_page}
    )


def test_search_details_keeps_rank_and_attaches_documents(corpus) -> None:
    service = corpus.service
    results = service.search("Python", limit=10)
    details = service.search_details("Python", limit=10)

    expected_order = []
    for result in results:
        if result.item_id not in expected_order:
            expected_order.append(result.item_id)
    assert [detail.item.id for detail in details] == expected_order
    fetched = next(
        detail for detail in details if detail.item.id == corpus.search_notes.id
    )
    assert [document.canonical_text for document in fetched.documents] == [
        "Python sqlite FTS5 search notes"
    ]
    assert [asset.original_name for asset in fetched.assets] == []


def test_search_details_filters_and_rejects_secret(corpus) -> None:
    service = corpus.service
    assert [
        detail.item.id
        for detail in service.search_details(
            "alpha", security_level=SecurityLevel.PRIVATE
        )
    ] == [corpus.private.id]
    with pytest.raises(InvalidQueryError):
        service.search_details("alpha", security_level=SecurityLevel.SECRET)
