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
from .vectors import (
    EMBEDDING_ACTIVE_KEY,
    EmbeddingIndexStatus,
    VectorIndexManager,
    VectorRepository,
)
from .sql_filters import item_filter_clauses, visibility_clauses

__all__ = [
    "AssetRepository",
    "ChunkRepository",
    "Database",
    "DocumentRepository",
    "EMBEDDING_ACTIVE_KEY",
    "EmbeddingIndexStatus",
    "IndexManager",
    "IndexStatus",
    "ItemRepository",
    "ObjectStore",
    "RevisionRepository",
    "SCHEMA_VERSION",
    "SearchRepository",
    "SourceRepository",
    "StoredObject",
    "VectorIndexManager",
    "VectorRepository",
    "build_fts_match",
    "contains_cjk",
    "escape_like",
    "item_filter_clauses",
    "like_pattern",
    "make_snippet",
    "sha256_file",
    "should_use_fts",
    "tokenize_search_query",
    "visibility_clauses",
]
