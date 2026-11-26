"""Tests for FTS5 query construction and repository-level search."""

from __future__ import annotations

import hashlib

import pytest

from infoworld.domain import Document, Item, ItemType, SecurityLevel
from infoworld.domain.errors import InvalidQueryError
from infoworld.domain.validation import utc_now
from infoworld.storage import (
    Database,
    DocumentRepository,
    ItemRepository,
    SearchRepository,
    build_fts_match,
    contains_cjk,
    escape_like,
    like_pattern,
    make_snippet,
    should_use_fts,
    tokenize_search_query,
)

ITEM_ONE = "123e4567-e89b-42d3-a456-426614174010"
ITEM_TWO = "123e4567-e89b-42d3-a456-426614174011"
DOC_ONE = "123e4567-e89b-42d3-a456-426614174012"
DOC_TWO = "123e4567-e89b-42d3-a456-426614174013"


def test_query_tokenization_treats_operators_literally() -> None:
    tokens = tokenize_search_query('python OR sqlite -- "x"')
    assert tokens == ("python", "OR", "sqlite", "x")
    assert build_fts_match(tokens) == '"python" AND "OR" AND "sqlite" AND "x"'


@pytest.mark.parametrize("query", ["", "   ", "\"'*()-:^", "!!!", None, 42])
def test_invalid_queries_are_rejected(query) -> None:
    with pytest.raises(InvalidQueryError):
        tokenize_search_query(query)


def test_query_limits_prevent_unbounded_input() -> None:
    too_many = " ".join(f"term{index}" for index in range(33))
    with pytest.raises(InvalidQueryError):
        tokenize_search_query(too_many)
    with pytest.raises(InvalidQueryError):
        tokenize_search_query("x" * 129)


def test_tokenizer_selection_and_cjk_detection() -> None:
    assert contains_cjk("数据库")
    assert not contains_cjk("sqlite")
    assert should_use_fts("trigram", ("数据库",)) is True
    assert should_use_fts("trigram", ("数据",)) is False
    assert should_use_fts("unicode61", ("sqlite",)) is True
    assert should_use_fts("unicode61", ("数据库",)) is False


def test_like_helpers_escape_wildcards_and_build_snippets() -> None:
    assert escape_like(r"50%_off\path") == r"50\%\_off\\path"
    assert like_pattern("abc") == "%abc%"
    snippet = make_snippet("prefix " + "x" * 200 + " needle suffix", ("needle",))
    assert "[needle]" in snippet
    assert snippet.startswith("…")


def _seed(db: Database) -> None:
    now = utc_now()
    items = ItemRepository()
    documents = DocumentRepository()
    item_one = Item(
        id=ITEM_ONE,
        title="Search Notes",
        primary_type=ItemType.NOTE,
        created_at=now,
        updated_at=now,
    )
    item_two = Item(
        id=ITEM_TWO,
        title="Database Manual",
        primary_type=ItemType.DOCUMENT,
        security_level=SecurityLevel.PRIVATE,
        created_at=now,
        updated_at=now,
    )
    doc_one = Document(
        id=DOC_ONE,
        item_id=ITEM_ONE,
        revision=1,
        canonical_text="alpha beta sqlite 数据库设计",
        parser_id="core.text",
        parser_version="1",
        content_hash=hashlib.sha256(b"one").hexdigest(),
        created_at=now,
    )
    doc_two = Document(
        id=DOC_TWO,
        item_id=ITEM_TWO,
        revision=1,
        canonical_text="alpha database backup",
        parser_id="core.text",
        parser_version="1",
        content_hash=hashlib.sha256(b"two").hexdigest(),
        created_at=now,
    )
    with db.transaction() as conn:
        items.insert(conn, item_one)
        items.insert(conn, item_two)
        documents.add(conn, doc_one, item_title=item_one.title)
        documents.add(conn, doc_two, item_title=item_two.title)


def test_repository_search_uses_fts_and_like_fallback(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    _seed(db)
    search = SearchRepository()
    try:
        with db.read() as conn:
            fts_results = search.search(
                conn,
                tokenize_search_query("sqlite"),
                tokenizer=db.fts_tokenizer,
                limit=10,
            )
            assert [result.item_id for result in fts_results] == [ITEM_ONE]

            chinese_fts = search.search(
                conn,
                tokenize_search_query("数据库"),
                tokenizer=db.fts_tokenizer,
                limit=10,
            )
            assert [result.item_id for result in chinese_fts] == [ITEM_ONE]

            chinese_like = search.search(
                conn,
                tokenize_search_query("数据"),
                tokenizer=db.fts_tokenizer,
                limit=10,
            )
            assert [result.item_id for result in chinese_like] == [ITEM_ONE]
            assert chinese_like[0].score == 0.0
            assert "[数据]" in chinese_like[0].snippet

            title_match = search.search(
                conn,
                tokenize_search_query("Search"),
                tokenizer=db.fts_tokenizer,
                limit=10,
            )
            assert [result.item_id for result in title_match] == [ITEM_ONE]
    finally:
        db.close()


def test_repository_search_filters_and_secret_guard(tmp_path) -> None:
    db = Database(tmp_path / "db.sqlite")
    _seed(db)
    search = SearchRepository()
    try:
        with db.read() as conn:
            notes = search.search(
                conn,
                tokenize_search_query("alpha"),
                tokenizer=db.fts_tokenizer,
                limit=10,
                item_type=ItemType.NOTE,
            )
            assert [result.item_id for result in notes] == [ITEM_ONE]

            private = search.search(
                conn,
                tokenize_search_query("alpha"),
                tokenizer=db.fts_tokenizer,
                limit=10,
                security_level=SecurityLevel.PRIVATE,
            )
            assert [result.item_id for result in private] == [ITEM_TWO]

            limited = search.search(
                conn,
                tokenize_search_query("alpha"),
                tokenizer=db.fts_tokenizer,
                limit=1,
            )
            assert len(limited) == 1

            with pytest.raises(InvalidQueryError):
                search.search(
                    conn,
                    tokenize_search_query("alpha"),
                    tokenizer=db.fts_tokenizer,
                    limit=10,
                    security_level=SecurityLevel.SECRET,
                )
    finally:
        db.close()


@pytest.mark.parametrize(
    "query",
    [
        "NEAR(",
        "sqlite*",
        "sqlite OR 1=1 --",
        "sqlite'; DROP TABLE items; --",
        '"" OR ""',
        "column:value",
        "^sqlite",
    ],
)
def test_fts_special_characters_are_literal_and_safe(tmp_path, query: str) -> None:
    db = Database(tmp_path / "db.sqlite")
    _seed(db)
    search = SearchRepository()
    try:
        tokens = tokenize_search_query(query)
        with db.read() as conn:
            results = search.search(
                conn, tokens, tokenizer=db.fts_tokenizer, limit=10
            )
            assert isinstance(results, list)
            # The database is still intact and queryable afterwards.
            assert conn.execute("SELECT COUNT(*) FROM items").fetchone()[0] == 2
    finally:
        db.close()
