"""SQLite and content-addressed object storage for InfoWorld."""

from .database import Database, SCHEMA_VERSION
from .index import IndexManager, IndexStatus
from .object_store import ObjectStore, StoredObject, sha256_file
from .repositories import (
    AssetRepository,
    ChunkRepository,
    DocumentRepository,
    ItemRepository,
    RevisionRepository,
    SearchRepository,
    SourceRepository,
)
from .search import (
    build_fts_match,
    contains_cjk,
    escape_like,
    like_pattern,
    make_snippet,
    should_use_fts,
    tokenize_search_query,
)

__all__ = [
    "AssetRepository",
    "ChunkRepository",
    "Database",
    "DocumentRepository",
    "IndexManager",
    "IndexStatus",
    "ItemRepository",
    "ObjectStore",
    "RevisionRepository",
    "SCHEMA_VERSION",
    "SearchRepository",
    "SourceRepository",
    "StoredObject",
    "build_fts_match",
    "contains_cjk",
    "escape_like",
    "like_pattern",
    "make_snippet",
    "sha256_file",
    "should_use_fts",
    "tokenize_search_query",
]
