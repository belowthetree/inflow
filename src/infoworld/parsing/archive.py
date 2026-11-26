"""Safety helpers shared by Office Open XML parsers.

DOCX/XLSX/PPTX are zip containers.  The registry already limits the compressed
input size, but a small archive can expand enormously, so the uncompressed
budget is checked before any document library opens the bytes.
"""

from __future__ import annotations

import io
import zipfile

from .errors import ParserInputError

MAX_ARCHIVE_UNCOMPRESSED_BYTES = 128 * 1024 * 1024
MAX_ARCHIVE_ENTRIES = 4096


def ensure_zip_budget(
    data: bytes,
    *,
    format_name: str,
    max_uncompressed: int = MAX_ARCHIVE_UNCOMPRESSED_BYTES,
    max_entries: int = MAX_ARCHIVE_ENTRIES,
) -> None:
    """Reject archives that could expand beyond the parser budget."""

    try:
        with zipfile.ZipFile(io.BytesIO(data)) as archive:
            entries = archive.infolist()
            if len(entries) > max_entries:
                raise ParserInputError(
                    f"{format_name} package contains too many entries",
                    code="office_archive_too_complex",
                    details={"entries": len(entries), "max_entries": max_entries},
                )
            total = 0
            for entry in entries:
                total += max(0, entry.file_size)
                if total > max_uncompressed:
                    raise ParserInputError(
                        f"{format_name} package expands beyond the size limit",
                        code="office_archive_too_large",
                        details={
                            "uncompressed_bytes": total,
                            "max_uncompressed_bytes": max_uncompressed,
                        },
                    )
    except zipfile.BadZipFile as exc:
        raise ParserInputError(
            f"file is not a valid {format_name} package",
            code="invalid_office_package",
        ) from exc
    except OSError as exc:
        raise ParserInputError(
            f"{format_name} package cannot be inspected",
            code="invalid_office_package",
        ) from exc
