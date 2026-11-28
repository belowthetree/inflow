//! Every numeric/boundary limit of the domain, in one place.
//!
//! Splitting these across modules is how the Python core ended up with two
//! different "max title" concepts; downstream crates must take the numbers from
//! here so a limit change is a one-file diff. Each constant cites the legacy
//! definition it replaces.
//!
//! Unless noted, lengths are counted in Unicode scalar values
//! (`str::chars().count()`), matching Python's `len(str)`.

// ---------------------------------------------------------------------------
// Item display metadata
// ---------------------------------------------------------------------------

/// Maximum length of an item title.
// src/infoworld/domain/validation.py:31
pub const MAX_TITLE_LENGTH: usize = 500;

/// Maximum length of a captured URL.
// src/infoworld/domain/validation.py:32
pub const MAX_URL_LENGTH: usize = 4096;

/// Maximum number of display tags on one item.
// src/infoworld/domain/validation.py:33
pub const MAX_TAGS: usize = 12;

/// Maximum length of a single display tag.
// src/infoworld/domain/validation.py:34
pub const MAX_TAG_LENGTH: usize = 32;

/// Maximum length of an item category.
// src/infoworld/domain/validation.py:35
pub const MAX_CATEGORY_LENGTH: usize = 32;

// ---------------------------------------------------------------------------
// Retrieval filters (wider than display metadata on purpose)
// ---------------------------------------------------------------------------

/// Maximum number of tags in a search filter.
// src/infoworld/domain/retrieval.py:28
pub const MAX_FILTER_TAGS: usize = 8;

/// Maximum length of one filter tag.
// src/infoworld/domain/retrieval.py:29
pub const MAX_FILTER_TAG_LENGTH: usize = 64;

/// Maximum length of a filter category (legacy hard-coded literal).
// src/infoworld/domain/retrieval.py:40
pub const MAX_FILTER_CATEGORY_LENGTH: usize = 120;

// ---------------------------------------------------------------------------
// Capture and parsing limits
// ---------------------------------------------------------------------------

/// Maximum bytes of one parse input (5 MiB).
// src/infoworld/parsing/registry.py:30
pub const MAX_INPUT_BYTES: usize = 5 * 1024 * 1024;

/// Maximum characters of canonical parsed text.
// src/infoworld/parsing/registry.py:31
pub const MAX_TEXT_CHARS: usize = 1_000_000;

/// Maximum PDF pages read per parse.
// src/infoworld/parsing/pdf_parser.py:21
pub const MAX_PDF_PAGES: usize = 500;

/// Maximum PDF pages rendered/OCR'd per run.
// src/infoworld/parsing/pdf_parser.py:22
pub const MAX_OCR_PAGES: usize = 20;

/// Maximum slides read from one presentation.
// src/infoworld/parsing/pptx_parser.py:19
pub const MAX_SLIDES: usize = 300;

/// Maximum table rows read from one presentation table.
// src/infoworld/parsing/pptx_parser.py:20
pub const MAX_TABLE_ROWS: usize = 500;

/// Maximum worksheets read from one workbook.
// src/infoworld/parsing/xlsx_parser.py:20
pub const MAX_SHEETS: usize = 50;

/// Maximum rows per worksheet.
// src/infoworld/parsing/xlsx_parser.py:21
pub const MAX_ROWS_PER_SHEET: usize = 5000;

/// Maximum columns per worksheet row.
// src/infoworld/parsing/xlsx_parser.py:22
pub const MAX_COLUMNS: usize = 100;

/// Maximum characters kept from one cell.
// src/infoworld/parsing/xlsx_parser.py:23
pub const MAX_CELL_CHARS: usize = 2000;

/// Maximum total uncompressed bytes of an Office/zip archive (128 MiB).
// src/infoworld/parsing/archive.py:15
pub const MAX_ARCHIVE_UNCOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum entries of an Office/zip archive.
// src/infoworld/parsing/archive.py:16
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;

// ---------------------------------------------------------------------------
// Chunking
// ---------------------------------------------------------------------------

/// Chunking algorithm version; bound to an index generation (plan §9.5).
// src/infoworld/parsing/chunking.py:27
pub const CHUNKER_VERSION: &str = "1";
/// Default target chunk size in characters.
// src/infoworld/parsing/chunking.py:28
pub const DEFAULT_MAX_CHARS: usize = 1200;

/// Smallest accepted target chunk size.
// src/infoworld/parsing/chunking.py:29
pub const MIN_MAX_CHARS: usize = 100;

/// Maximum chunks kept per document; the rest is dropped with a warning.
// src/infoworld/parsing/chunking.py:30
pub const MAX_CHUNKS: usize = 10_000;

// ---------------------------------------------------------------------------
// Jobs
// ---------------------------------------------------------------------------

/// Default `max_attempts` for a new job.
// src/infoworld/jobs/models.py:31
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;

/// Hard ceiling for `max_attempts`.
// src/infoworld/jobs/models.py:32
pub const MAX_ATTEMPTS: u32 = 100;

/// Lowest job priority (higher runs first).
// src/infoworld/jobs/models.py:33
pub const MIN_PRIORITY: i32 = -1000;

/// Highest job priority.
// src/infoworld/jobs/models.py:34
pub const MAX_PRIORITY: i32 = 1000;

/// Maximum length of a job idempotency key.
// src/infoworld/jobs/models.py:35
pub const MAX_IDEMPOTENCY_KEY_LENGTH: usize = 300;

/// Maximum length of a job error message.
// src/infoworld/jobs/models.py:36
pub const MAX_ERROR_MESSAGE_LENGTH: usize = 1000;

/// Maximum length of a job error code.
// src/infoworld/jobs/models.py:37
pub const MAX_ERROR_CODE_LENGTH: usize = 100;

/// Maximum length of a job subject id.
// src/infoworld/jobs/models.py:45
pub const MAX_SUBJECT_ID_LENGTH: usize = 300;

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

/// Prefix of an opaque memory reference; CLI/Agent/MCP all depend on it.
// src/infoworld/domain/memory.py:95
pub const MEMORY_REF_PREFIX: &str = "iwmem1.";

// ---------------------------------------------------------------------------
// Secrets and model providers
// ---------------------------------------------------------------------------

/// Maximum length of one stored API key.
// src/infoworld/storage/secrets.py:54
pub const MAX_API_KEY_CHARS: usize = 8192;

/// Maximum length of a provider id (`^[a-z][a-z0-9_-]{0,63}$`).
// src/infoworld/storage/secrets.py:61
pub const MAX_PROVIDER_ID_LENGTH: usize = 64;

// ---------------------------------------------------------------------------
// Compile-time consistency checks
//
// These invariants are about the constants themselves, so they are asserted at
// compile time instead of at run time.
// ---------------------------------------------------------------------------

const _: () = assert!(MAX_FILTER_TAG_LENGTH > MAX_TAG_LENGTH);
const _: () = assert!(MAX_FILTER_CATEGORY_LENGTH > MAX_CATEGORY_LENGTH);
const _: () = assert!(MIN_MAX_CHARS <= DEFAULT_MAX_CHARS);
const _: () = assert!(DEFAULT_MAX_CHARS <= MAX_TEXT_CHARS);
const _: () = assert!(MAX_CHUNKS <= MAX_TEXT_CHARS);
const _: () = assert!(DEFAULT_MAX_ATTEMPTS <= MAX_ATTEMPTS);
const _: () = assert!(MIN_PRIORITY < MAX_PRIORITY);
const _: () = assert!(MAX_ERROR_CODE_LENGTH < MAX_ERROR_MESSAGE_LENGTH);
const _: () = assert!(MAX_OCR_PAGES <= MAX_PDF_PAGES);
const _: () = assert!(MAX_COLUMNS <= 1024);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_limits_match_python() {
        assert_eq!(MAX_TITLE_LENGTH, 500);
        assert_eq!(MAX_URL_LENGTH, 4096);
        assert_eq!(MAX_TAGS, 12);
        assert_eq!(MAX_TAG_LENGTH, 32);
        assert_eq!(MAX_CATEGORY_LENGTH, 32);
    }

    #[test]
    fn filter_limits_are_wider_than_display_limits() {
        assert_eq!(MAX_FILTER_TAGS, 8);
        assert_eq!(MAX_FILTER_TAG_LENGTH, 64);
        assert_eq!(MAX_FILTER_CATEGORY_LENGTH, 120);
    }

    #[test]
    fn capture_and_parse_byte_limits_match_python() {
        assert_eq!(MAX_INPUT_BYTES, 5 * 1024 * 1024);
        assert_eq!(MAX_INPUT_BYTES, 5_242_880);
        assert_eq!(MAX_TEXT_CHARS, 1_000_000);
        assert_eq!(MAX_PDF_PAGES, 500);
        assert_eq!(MAX_OCR_PAGES, 20);
        assert_eq!(MAX_SLIDES, 300);
        assert_eq!(MAX_TABLE_ROWS, 500);
        assert_eq!(MAX_SHEETS, 50);
        assert_eq!(MAX_ROWS_PER_SHEET, 5000);
        assert_eq!(MAX_COLUMNS, 100);
        assert_eq!(MAX_CELL_CHARS, 2000);
        assert_eq!(MAX_ARCHIVE_UNCOMPRESSED_BYTES, 134_217_728);
        assert_eq!(MAX_ARCHIVE_ENTRIES, 4096);
    }

    #[test]
    fn chunking_limits_are_consistent() {
        assert_eq!(CHUNKER_VERSION, "1");
        assert_eq!(DEFAULT_MAX_CHARS, 1200);
        assert_eq!(MIN_MAX_CHARS, 100);
        assert_eq!(MAX_CHUNKS, 10_000);
    }

    #[test]
    fn job_limits_are_consistent() {
        assert_eq!(DEFAULT_MAX_ATTEMPTS, 3);
        assert_eq!(MAX_ATTEMPTS, 100);
        assert_eq!(MIN_PRIORITY, -1000);
        assert_eq!(MAX_PRIORITY, 1000);
        assert_eq!(MAX_IDEMPOTENCY_KEY_LENGTH, 300);
        assert_eq!(MAX_ERROR_MESSAGE_LENGTH, 1000);
        assert_eq!(MAX_ERROR_CODE_LENGTH, 100);
        assert_eq!(MAX_SUBJECT_ID_LENGTH, 300);
    }

    #[test]
    fn memory_ref_prefix_is_stable() {
        // §9 invariant 20: CLI, Agent and MCP all depend on this exact prefix.
        assert_eq!(MEMORY_REF_PREFIX, "iwmem1.");
        assert!(MEMORY_REF_PREFIX.ends_with('.'));
    }
}
