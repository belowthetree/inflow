"""InfoWorld local-first information butler core.

The M1 package provides a persistent domain core (SQLite + content-addressed
object store) and the :class:`~infoworld.services.info_service.InfoService`
application interface.  Desktop, CLI, API, and MCP layers must call that
service rather than writing to storage directly.
"""

from .domain import (
    Asset,
    Document,
    InfoWorldError,
    Item,
    ItemDetail,
    ItemType,
    Revision,
    SearchResult,
    SecurityLevel,
    Source,
    StorageMode,
    ValidationError,
)
from .services import InfoService

__version__ = "0.1.0"

__all__ = [
    "Asset",
    "Document",
    "InfoService",
    "InfoWorldError",
    "Item",
    "ItemDetail",
    "ItemType",
    "Revision",
    "SearchResult",
    "SecurityLevel",
    "Source",
    "StorageMode",
    "ValidationError",
    "__version__",
]
