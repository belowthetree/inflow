"""Local RAG: embeddings, hybrid retrieval, answers, and chat providers.

The package is intentionally independent from SQLite access patterns: storage
objects (:class:`~infoworld.storage.vectors.VectorIndexManager`) are passed in,
so retrieval and answer code can be tested with fakes and the desktop/IPC layer
reuses the same services.
"""

__all__: list[str] = []
