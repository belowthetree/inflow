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

/// Maximum bytes of one audio/video parse input (200 MiB).
///
/// Media was accidentally subject to the 5 MiB document limit in Python. The
/// Rust rewrite deliberately gives it a separate budget (plan §2.3 and §9.11).
pub const MAX_MEDIA_INPUT_BYTES: usize = 200 * 1024 * 1024;

/// Maximum bytes of one captured or parsed raster image (20 MiB).
pub const MAX_IMAGE_INPUT_BYTES: usize = 20 * 1024 * 1024;

/// Maximum pixel width or height accepted for captured raster images.
pub const MAX_CAPTURED_IMAGE_DIMENSION: u32 = 16_384;

/// Maximum total pixel count (width * height) accepted for captured raster images.
pub const MAX_CAPTURED_IMAGE_PIXELS: u64 = 64_000_000;

/// Maximum framed payload accepted by the local authenticated desktop ingress (24 MiB).
pub const MAX_INGRESS_FRAME_BYTES: usize = 24 * 1024 * 1024;

/// Maximum paths processed in one aggregated OS context-menu capture batch.
pub const MAX_CONTEXT_MENU_BATCH: usize = 64;

// ---------------------------------------------------------------------------
// 3D model parsing and derived snapshots
// ---------------------------------------------------------------------------

/// Maximum bytes of one 3D model parse input (200 MiB).
pub const MAX_MODEL_INPUT_BYTES: usize = 200 * 1024 * 1024;

/// Maximum heap bytes a 3D model decoder (e.g. `ufbx`) may allocate per file (256 MiB).
pub const MAX_MODEL_DECODE_MEMORY_BYTES: usize = 256 * 1024 * 1024;

/// Maximum number of individual allocations a 3D model decoder may perform per file.
pub const MAX_MODEL_ALLOCATIONS: usize = 2_000_000;

/// Maximum vertices accepted in one parsed 3D model before rejecting as too complex.
pub const MAX_MODEL_VERTICES: usize = 5_000_000;

/// Maximum triangles rasterized in one snapshot pass; larger meshes are
/// deterministically stride-sampled so rendering stays bounded.
pub const MAX_MODEL_RENDER_TRIANGLES: usize = 500_000;

/// Maximum embedded textures decoded per 3D model for snapshot rendering.
pub const MAX_MODEL_TEXTURES_DECODED: usize = 32;

/// Maximum width or height (pixels) kept for a decoded embedded 3D texture.
pub const MAX_MODEL_TEXTURE_DIMENSION: u32 = 2_048;

/// Default width/height (pixels) of a primary 3D model snapshot.
pub const DEFAULT_MODEL_SNAPSHOT_EDGE: u32 = 640;

/// Minimum snapshot edge dimension accepted by parser contracts (pixels).
pub const MIN_SNAPSHOT_DIMENSION: u32 = 64;

/// Maximum snapshot edge dimension accepted by parser contracts (pixels).
pub const MAX_SNAPSHOT_DIMENSION: u32 = 2_048;

/// Maximum encoded bytes for one derived snapshot image (4 MiB).
pub const MAX_SNAPSHOT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum derived snapshots one parser run may attach to a `ParsedDocument`.
pub const MAX_SNAPSHOTS_PER_DOCUMENT: usize = 4;

/// Default wall-clock budget for rendering snapshots of one 3D model (seconds).
pub const DEFAULT_MODEL_RENDER_TIMEOUT_SECONDS: u64 = 30;

/// Maximum scene node entries listed in the canonical Markdown summary.
pub const MAX_MODEL_NODES_IN_TEXT: usize = 200;

/// Maximum material entries listed in the canonical Markdown summary.
pub const MAX_MODEL_MATERIALS_IN_TEXT: usize = 100;

/// Maximum animation clips listed in the canonical Markdown summary.
pub const MAX_MODEL_ANIMATIONS_IN_TEXT: usize = 100;

/// Default whisper-cli transcription wall-clock budget (1800 seconds).
// src/infoworld/parsing/asr.py:39; plan appendix A-S4
pub const DEFAULT_ASR_TIMEOUT_SECONDS: u64 = 1800;

/// Default ffmpeg pre-transcode wall-clock budget (600 seconds).
pub const DEFAULT_FFMPEG_TIMEOUT_SECONDS: u64 = 600;

/// Maximum Unicode scalars retained from an external ASR diagnostic.
// plan appendix A-S4: at most 1 KiB after redaction
pub const ASR_DIAGNOSTIC_MAX_CHARS: usize = 1024;

/// Maximum encoded bytes retained before redaction while draining each stream.
pub const ASR_STREAM_EXCERPT_BYTES: usize = 16 * 1024;

/// Maximum characters in a persisted executable/data path setting.
// src/infoworld/parsing/settings.py:31
pub const MAX_SETTING_PATH_CHARS: usize = 1024;

/// Maximum characters in a persisted OCR/ASR language setting.
// src/infoworld/parsing/settings.py:32
pub const MAX_SETTING_LANGUAGE_CHARS: usize = 100;

/// Maximum characters in a persisted model path/name setting.
// src/infoworld/parsing/settings.py:33
pub const MAX_SETTING_MODEL_CHARS: usize = 260;

/// Default vector width of the local hashing provider.
// src/infoworld/rag/embeddings.py:44
pub const LOCAL_HASHING_DIMENSIONS: u32 = 384;

/// Minimum accepted embedding vector width.
pub const MIN_EMBEDDING_DIMENSIONS: u32 = 16;

/// Maximum accepted embedding vector width.
pub const MAX_EMBEDDING_DIMENSIONS: u32 = 8_192;

/// Maximum number of texts in one embedding call.
pub const MAX_EMBEDDING_TEXTS: usize = 1_024;

/// Maximum Unicode scalars in one embedding text.
pub const MAX_EMBEDDING_TEXT_CHARS: usize = 32_000;

/// Maximum number of vectors in one remote-provider HTTP request.
// src/infoworld/rag/embeddings.py:42
pub const MAX_EMBED_BATCH: usize = 64;

/// Default number of vectors in one remote-provider HTTP request.
pub const DEFAULT_EMBED_BATCH_SIZE: usize = 32;

/// Maximum bytes accepted for one JSON HTTP response body.
// src/infoworld/rag/http.py
pub const MAX_HTTP_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Maximum bytes accepted for one streaming HTTP response.
pub const MAX_STREAM_BYTES: usize = 8 * 1024 * 1024;

/// Maximum Unicode scalars accepted in one stream line/event.
pub const MAX_STREAM_LINE_CHARS: usize = 1_000_000;

/// Maximum model names returned by model discovery.
pub const MAX_DISCOVERED_MODELS: usize = 500;

/// Default RRF fusion constant.
pub const DEFAULT_RRF_K: u32 = 60;

/// Default candidate window for each retrieval channel.
pub const DEFAULT_CANDIDATE_LIMIT: u32 = 60;

/// Default character budget for answer context.
pub const DEFAULT_CONTEXT_MAX_CHARS: usize = 6_000;

/// Default maximum chunks from one item in answer context.
pub const DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM: usize = 2;

/// Maximum Unicode scalars in one RAG question.
pub const MAX_QUESTION_CHARS: usize = 2_000;

/// Retrieval limits used by answer requests.
pub const MIN_ANSWER_LIMIT: u32 = 1;
pub const MAX_ANSWER_LIMIT: u32 = 20;
pub const DEFAULT_ANSWER_LIMIT: u32 = 8;

/// Extractive answer sentence and character budgets.
pub const MAX_EXTRACTIVE_SENTENCES: usize = 5;
pub const MAX_EXTRACTIVE_SENTENCES_PER_CHUNK: usize = 2;
pub const MAX_EXTRACTIVE_CHARS: usize = 900;

/// Maximum generated-answer characters before the ellipsis is appended.
pub const MAX_ANSWER_CHARS: usize = 4_000;

/// Maximum fallback source snippets in one extractive answer.
pub const MAX_FALLBACK_QUOTES: usize = 3;

/// Minimum LLM context budget even when loading a legacy smaller value.
pub const MIN_ANSWER_CONTEXT_CHARS: usize = 256;

/// Maximum characters of canonical parsed text.
// src/infoworld/parsing/registry.py:31
pub const MAX_TEXT_CHARS: usize = 1_000_000;

/// Maximum PDF pages read per parse.
// src/infoworld/parsing/pdf_parser.py:21
pub const MAX_PDF_PAGES: usize = 500;

/// Maximum PDF pages rendered/OCR'd per run.
// src/infoworld/parsing/pdf_parser.py:22
pub const MAX_OCR_PAGES: usize = 20;

/// Maximum width or height of one rendered PDF page (pixels).
///
/// Windows OCR accepts at most 10000 px per edge; 5000 bounds native bitmap
/// allocation while retaining ample OCR resolution (S2/S1).
pub const MAX_PDF_RENDER_DIMENSION: i32 = 5_000;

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
// Folder scanning and sampling
// ---------------------------------------------------------------------------

/// Maximum directory recursion depth when scanning a captured folder.
pub const MAX_FOLDER_DEPTH: usize = 12;

/// Maximum directory and file entries persisted in `folder_entries` per snapshot.
pub const MAX_FOLDER_INDEXED_ENTRIES: usize = 5_000;

/// Maximum filesystem entries walked during one folder scan before truncating.
pub const MAX_FOLDER_WALK_ENTRIES: usize = 50_000;

/// Maximum wall-clock seconds allowed for a single folder scan.
pub const MAX_FOLDER_SCAN_SECONDS: u64 = 60;

/// Maximum representative files sampled via parsers in one folder scan.
pub const MAX_FOLDER_SAMPLED_FILES: usize = 15;

/// Maximum aggregate bytes read across all sampled files in one folder scan (10 MiB).
pub const MAX_FOLDER_SAMPLE_TOTAL_BYTES: u64 = 10 * 1024 * 1024;

/// Maximum Unicode scalars retained per sampled file excerpt.
pub const MAX_FOLDER_SAMPLE_CHARS_PER_FILE: usize = 3_000;

/// Maximum representative preview images surfaced in the folder preview strip.
pub const MAX_FOLDER_PREVIEW_IMAGES: usize = 6;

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
/// Derived embedding work yields to source parsing at equal readiness.
pub const DERIVED_JOB_PRIORITY: i32 = -1;
/// Semantic classification/relations/narratives run after parsing and embedding.
pub const PIPELINE_JOB_PRIORITY: i32 = DERIVED_JOB_PRIORITY - 1;
/// Background external watch refreshes yield to explicit user captures and derived work.
pub const WATCH_JOB_PRIORITY: i32 = -5;

// ---------------------------------------------------------------------------
// External file & folder watch (performance & power efficiency)
// ---------------------------------------------------------------------------

/// Hard ceiling on simultaneously registered OS directory watch handles.
pub const MAX_WATCH_OS_HANDLES: usize = 64;

/// Hard ceiling on simultaneously monitored items.
pub const MAX_WATCHED_ITEMS: usize = 500;

/// Default quiet debounce window for external file changes (seconds).
pub const DEFAULT_WATCH_DEBOUNCE_SECONDS: u32 = 5;

/// Smallest configurable watch debounce window (seconds).
pub const MIN_WATCH_DEBOUNCE_SECONDS: u32 = 1;

/// Largest configurable watch debounce window (seconds).
pub const MAX_WATCH_DEBOUNCE_SECONDS: u32 = 300;

/// Default battery percentage at or below which automatic re-analysis pauses.
pub const DEFAULT_BATTERY_PAUSE_THRESHOLD: u8 = 20;

/// Smallest configurable battery pause threshold (percent).
pub const MIN_BATTERY_PAUSE_THRESHOLD: u8 = 5;

/// Largest configurable battery pause threshold (percent).
pub const MAX_BATTERY_PAUSE_THRESHOLD: u8 = 80;

/// Maximum user-configured extra ignore patterns for the external watcher.
pub const MAX_WATCH_EXTRA_IGNORE_PATTERNS: usize = 64;

/// Maximum Unicode scalars in one extra ignore pattern.
pub const MAX_WATCH_IGNORE_PATTERN_CHARS: usize = 128;

/// File size threshold above which write-quiescence probing and longer debounce apply (10 MiB).
pub const WATCH_HEAVY_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// File size threshold deferred on battery when `defer_heavy_on_battery` is enabled (20 MiB).
pub const WATCH_BATTERY_HEAVY_BYTES: u64 = 20 * 1024 * 1024;

/// Maximum filesystem `stat` calls per second during startup or wake-from-suspend reconciliation.
pub const WATCH_RECONCILE_STAT_PER_SECOND: u32 = 50;

/// Yield window after foreground interactive search/agent activity (milliseconds).
pub const WATCH_INTERACTIVE_YIELD_MILLIS: u64 = 3_000;

/// Sliding window for detecting hot rapidly-changing items (seconds).
pub const WATCH_HOT_ITEM_WINDOW_SECONDS: i64 = 300;

/// Triggers within `WATCH_HOT_ITEM_WINDOW_SECONDS` before exponential cooldown kicks in.
pub const WATCH_HOT_ITEM_THRESHOLD: u32 = 3;

/// Maximum exponential cooldown applied to a hot item (30 minutes, seconds).
pub const WATCH_MAX_COOLDOWN_SECONDS: i64 = 1_800;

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
// Subscriptions (Phase 1+ external feeds & email)
// ---------------------------------------------------------------------------

/// Minimum polling interval accepted for any subscription (seconds, 5 minutes).
pub const MIN_SUBSCRIPTION_POLL_SEC: u32 = 300;

/// Default polling interval for RSS/Atom/JSON Feed subscriptions (seconds, 30 minutes).
pub const DEFAULT_FEED_POLL_SEC: u32 = 1800;

/// Default polling interval for IMAP email subscriptions (seconds, 10 minutes).
pub const DEFAULT_EMAIL_POLL_SEC: u32 = 600;

/// Maximum feed response payload size in bytes (5 MiB).
pub const MAX_FEED_BYTES: usize = 5 * 1024 * 1024;

/// Maximum raw RFC 5322 email message download size in bytes (25 MiB).
pub const MAX_EMAIL_MESSAGE_BYTES: usize = 25 * 1024 * 1024;

/// Maximum saved attachments extracted from a single email message.
pub const MAX_EMAIL_ATTACHMENTS_PER_MESSAGE: usize = 10;

/// Upper bound for the initial item window imported when adding a new subscription.
pub const MAX_SUBSCRIPTION_INITIAL_ITEMS: u32 = 50;

/// Default number of newest items imported when adding a new feed subscription.
pub const DEFAULT_SUBSCRIPTION_INITIAL_ITEMS: u32 = 20;

/// Default number of newest messages imported when adding a new email subscription.
pub const DEFAULT_EMAIL_INITIAL_ITEMS: u32 = 30;

/// Default lookback window in days when initializing an email subscription.
pub const DEFAULT_EMAIL_LOOKBACK_DAYS: u32 = 7;

/// Maximum number of run history rows retained per subscription.
pub const MAX_SUBSCRIPTION_RUN_HISTORY: usize = 50;

/// Maximum Unicode scalars in a subscription display name.
pub const MAX_SUBSCRIPTION_NAME_LENGTH: usize = 200;

/// Maximum number of pending entries processed in one incremental sync pass.
pub const MAX_SUBSCRIPTION_ITEMS_PER_SYNC: u32 = 200;

/// Maximum length of the persisted `external_key` column (longer keys are hashed).
pub const MAX_SUBSCRIPTION_EXTERNAL_KEY_LENGTH: usize = 512;

/// Maximum number of include or exclude keywords per subscription filter rule.
pub const MAX_SUBSCRIPTION_FILTER_KEYWORDS: usize = 32;

/// Maximum length of one keyword in subscription filter rules.
pub const MAX_SUBSCRIPTION_FILTER_KEYWORD_LENGTH: usize = 128;

/// Maximum raw OPML XML file size accepted by OPML import (2 MiB).
pub const MAX_OPML_BYTES: usize = 2 * 1024 * 1024;

/// Maximum number of feed outlines imported from one OPML document.
pub const MAX_OPML_FEEDS: usize = 200;

/// Maximum Unicode scalars in a scheduled subscription digest display name.
pub const MAX_DIGEST_NAME_LENGTH: usize = 120;

/// Maximum number of subscription IDs explicitly listed in one digest scope.
pub const MAX_DIGEST_SCOPE_SUBSCRIPTIONS: usize = 50;

/// Default maximum source items inspected when generating a subscription digest.
pub const DEFAULT_DIGEST_MAX_SOURCE_ITEMS: u32 = 30;

/// Hard upper bound on source items inspected per subscription digest run.
pub const MAX_DIGEST_SOURCE_ITEMS: u32 = 100;

/// Maximum Unicode scalars accepted for a user-provided custom digest focus prompt.
pub const MAX_DIGEST_CUSTOM_PROMPT_CHARS: usize = 500;

/// Maximum per-item excerpt length passed to the digest summarization prompt.
pub const MAX_DIGEST_ITEM_SNIPPET_CHARS: usize = 1_200;

/// Total character budget for the untrusted items JSON payload inside one digest prompt.
pub const MAX_DIGEST_TOTAL_PROMPT_CHARS: usize = 24_000;

/// Maximum number of run history rows retained per digest schedule.
pub const MAX_DIGEST_RUNS_PER_DIGEST: u32 = 50;

// ---------------------------------------------------------------------------
// Subscriptions (Phase 4: WebPage Monitor & Local Maildir/.eml)
// ---------------------------------------------------------------------------

/// Default polling interval for monitored webpages (seconds, 1 hour).
pub const DEFAULT_WEBPAGE_POLL_SEC: u32 = 3600;

/// Maximum downloaded HTML/text size accepted when monitoring one webpage (5 MiB).
pub const MAX_WEBPAGE_MONITOR_BYTES: usize = 5 * 1024 * 1024;

/// Maximum Unicode scalars permitted in a CSS include or exclude selector.
pub const MAX_WEBPAGE_SELECTOR_LENGTH: usize = 256;

/// Maximum number of excluded CSS selectors configured on one monitored webpage.
pub const MAX_WEBPAGE_EXCLUDE_SELECTORS: usize = 16;

/// Maximum characters of normalized page text stored in `cursor_json` for diff computation.
pub const MAX_WEBPAGE_SNAPSHOT_CHARS: usize = 64_000;

/// Maximum diff lines included in a generated webpage change summary block.
pub const MAX_WEBPAGE_DIFF_LINES: usize = 120;

/// Default minimum changed non-whitespace characters required before recording a webpage update.
pub const DEFAULT_WEBPAGE_MIN_CHANGE_CHARS: u32 = 20;

/// Upper bound on `min_change_chars` noise threshold for webpage change detection.
pub const MAX_WEBPAGE_MIN_CHANGE_CHARS: u32 = 10_000;

/// Maximum Unicode scalars permitted in a local Maildir/.eml root path.
pub const MAX_MAILDIR_PATH_LENGTH: usize = 1024;

/// Default initial lookback window in days when adding a local Maildir/.eml subscription.
pub const DEFAULT_MAILDIR_LOOKBACK_DAYS: u32 = 30;

/// Upper bound for `lookback_days` on local Maildir/.eml subscriptions (0 = unlimited).
pub const MAX_MAILDIR_LOOKBACK_DAYS: u32 = 3650;

/// Hard upper bound on candidate files scanned in one read-only Maildir pass.
pub const MAX_MAILDIR_SCAN_FILES: usize = 50_000;

/// Maximum seen file hashes retained inside `LocalMaildirCursor`.
pub const MAX_MAILDIR_CURSOR_SEEN_KEYS: usize = 50_000;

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
const _: () = assert!(MAX_FOLDER_INDEXED_ENTRIES <= MAX_FOLDER_WALK_ENTRIES);
const _: () = assert!(MAX_FOLDER_SAMPLED_FILES <= MAX_FOLDER_INDEXED_ENTRIES);
const _: () = assert!(MAX_FOLDER_SAMPLE_CHARS_PER_FILE <= MAX_TEXT_CHARS);
const _: () = assert!(MIN_SNAPSHOT_DIMENSION <= DEFAULT_MODEL_SNAPSHOT_EDGE);
const _: () = assert!(DEFAULT_MODEL_SNAPSHOT_EDGE <= MAX_SNAPSHOT_DIMENSION);
const _: () = assert!(MAX_MODEL_RENDER_TRIANGLES <= MAX_MODEL_VERTICES);
const _: () = assert!(MAX_SNAPSHOTS_PER_DOCUMENT >= 2);
const _: () = assert!(MAX_IMAGE_INPUT_BYTES >= MAX_INPUT_BYTES);
const _: () = assert!(MAX_INGRESS_FRAME_BYTES > MAX_IMAGE_INPUT_BYTES);
const _: () = assert!(MAX_CONTEXT_MENU_BATCH >= 1);
const _: () = assert!(MIN_SUBSCRIPTION_POLL_SEC >= 60);
const _: () = assert!(DEFAULT_FEED_POLL_SEC >= MIN_SUBSCRIPTION_POLL_SEC);
const _: () = assert!(DEFAULT_EMAIL_POLL_SEC >= MIN_SUBSCRIPTION_POLL_SEC);
const _: () = assert!(DEFAULT_WEBPAGE_POLL_SEC >= MIN_SUBSCRIPTION_POLL_SEC);
const _: () = assert!(DEFAULT_WEBPAGE_MIN_CHANGE_CHARS <= MAX_WEBPAGE_MIN_CHANGE_CHARS);
const _: () = assert!(DEFAULT_SUBSCRIPTION_INITIAL_ITEMS <= MAX_SUBSCRIPTION_INITIAL_ITEMS);
const _: () = assert!(DEFAULT_EMAIL_INITIAL_ITEMS <= MAX_SUBSCRIPTION_INITIAL_ITEMS);
const _: () = assert!(MAX_SUBSCRIPTION_INITIAL_ITEMS <= MAX_SUBSCRIPTION_ITEMS_PER_SYNC);
const _: () = assert!(DEFAULT_DIGEST_MAX_SOURCE_ITEMS <= MAX_DIGEST_SOURCE_ITEMS);
const _: () = assert!(MAX_DIGEST_ITEM_SNIPPET_CHARS <= MAX_DIGEST_TOTAL_PROMPT_CHARS);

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
        assert_eq!(MAX_MEDIA_INPUT_BYTES, 200 * 1024 * 1024);
        assert_eq!(MAX_MEDIA_INPUT_BYTES, 209_715_200);
        assert_eq!(DEFAULT_ASR_TIMEOUT_SECONDS, 1800);
        assert_eq!(DEFAULT_FFMPEG_TIMEOUT_SECONDS, 600);
        assert_eq!(ASR_DIAGNOSTIC_MAX_CHARS, 1024);
        assert_eq!(ASR_STREAM_EXCERPT_BYTES, 16 * 1024);
        assert_eq!(MAX_SETTING_PATH_CHARS, 1024);
        assert_eq!(MAX_SETTING_LANGUAGE_CHARS, 100);
        assert_eq!(MAX_SETTING_MODEL_CHARS, 260);
        assert_eq!(LOCAL_HASHING_DIMENSIONS, 384);
        assert_eq!(MIN_EMBEDDING_DIMENSIONS, 16);
        assert_eq!(MAX_EMBEDDING_DIMENSIONS, 8_192);
        assert_eq!(MAX_EMBEDDING_TEXTS, 1_024);
        assert_eq!(MAX_EMBEDDING_TEXT_CHARS, 32_000);
        assert_eq!(MAX_EMBED_BATCH, 64);
        assert_eq!(DEFAULT_EMBED_BATCH_SIZE, 32);
        assert_eq!(MAX_HTTP_BODY_BYTES, 8 * 1024 * 1024);
        assert_eq!(MAX_STREAM_BYTES, 8 * 1024 * 1024);
        assert_eq!(MAX_STREAM_LINE_CHARS, 1_000_000);
        assert_eq!(MAX_DISCOVERED_MODELS, 500);
        assert_eq!(DEFAULT_RRF_K, 60);
        assert_eq!(DEFAULT_CANDIDATE_LIMIT, 60);
        assert_eq!(DEFAULT_CONTEXT_MAX_CHARS, 6_000);
        assert_eq!(DEFAULT_MAX_CONTEXT_CHUNKS_PER_ITEM, 2);
        assert_eq!(MAX_QUESTION_CHARS, 2_000);
        assert_eq!(MIN_ANSWER_LIMIT, 1);
        assert_eq!(MAX_ANSWER_LIMIT, 20);
        assert_eq!(DEFAULT_ANSWER_LIMIT, 8);
        assert_eq!(MAX_EXTRACTIVE_SENTENCES, 5);
        assert_eq!(MAX_EXTRACTIVE_SENTENCES_PER_CHUNK, 2);
        assert_eq!(MAX_EXTRACTIVE_CHARS, 900);
        assert_eq!(MAX_ANSWER_CHARS, 4_000);
        assert_eq!(MAX_FALLBACK_QUOTES, 3);
        assert_eq!(MIN_ANSWER_CONTEXT_CHARS, 256);
        assert_eq!(MAX_TEXT_CHARS, 1_000_000);
        assert_eq!(MAX_PDF_PAGES, 500);
        assert_eq!(MAX_OCR_PAGES, 20);
        assert_eq!(MAX_PDF_RENDER_DIMENSION, 5_000);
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
    fn folder_limits_are_consistent() {
        assert_eq!(MAX_FOLDER_DEPTH, 12);
        assert_eq!(MAX_FOLDER_INDEXED_ENTRIES, 5_000);
        assert_eq!(MAX_FOLDER_WALK_ENTRIES, 50_000);
        assert_eq!(MAX_FOLDER_SCAN_SECONDS, 60);
        assert_eq!(MAX_FOLDER_SAMPLED_FILES, 15);
        assert_eq!(MAX_FOLDER_SAMPLE_TOTAL_BYTES, 10 * 1024 * 1024);
        assert_eq!(MAX_FOLDER_SAMPLE_CHARS_PER_FILE, 3_000);
        assert_eq!(MAX_FOLDER_PREVIEW_IMAGES, 6);
    }

    #[test]
    fn model_3d_limits_are_consistent() {
        assert_eq!(MAX_MODEL_INPUT_BYTES, 200 * 1024 * 1024);
        assert_eq!(MAX_MODEL_DECODE_MEMORY_BYTES, 256 * 1024 * 1024);
        assert_eq!(MAX_MODEL_ALLOCATIONS, 2_000_000);
        assert_eq!(MAX_MODEL_VERTICES, 5_000_000);
        assert_eq!(MAX_MODEL_RENDER_TRIANGLES, 500_000);
        assert_eq!(MAX_MODEL_TEXTURES_DECODED, 32);
        assert_eq!(MAX_MODEL_TEXTURE_DIMENSION, 2_048);
        assert_eq!(DEFAULT_MODEL_SNAPSHOT_EDGE, 640);
        assert_eq!(MIN_SNAPSHOT_DIMENSION, 64);
        assert_eq!(MAX_SNAPSHOT_DIMENSION, 2_048);
        assert_eq!(MAX_SNAPSHOT_BYTES, 4 * 1024 * 1024);
        assert_eq!(MAX_SNAPSHOTS_PER_DOCUMENT, 4);
        assert_eq!(DEFAULT_MODEL_RENDER_TIMEOUT_SECONDS, 30);
        assert_eq!(MAX_MODEL_NODES_IN_TEXT, 200);
        assert_eq!(MAX_MODEL_MATERIALS_IN_TEXT, 100);
        assert_eq!(MAX_MODEL_ANIMATIONS_IN_TEXT, 100);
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
        assert_eq!(DERIVED_JOB_PRIORITY, -1);
        assert_eq!(PIPELINE_JOB_PRIORITY, -2);
        assert_eq!(WATCH_JOB_PRIORITY, -5);
        assert_eq!(MAX_PRIORITY, 1000);
        assert_eq!(MAX_IDEMPOTENCY_KEY_LENGTH, 300);
        assert_eq!(MAX_ERROR_MESSAGE_LENGTH, 1000);
        assert_eq!(MAX_ERROR_CODE_LENGTH, 100);
        assert_eq!(MAX_SUBJECT_ID_LENGTH, 300);
    }

    #[test]
    fn watch_limits_are_consistent() {
        assert_eq!(MAX_WATCH_OS_HANDLES, 64);
        assert_eq!(MAX_WATCHED_ITEMS, 500);
        assert_eq!(DEFAULT_WATCH_DEBOUNCE_SECONDS, 5);
        const {
            assert!(MIN_WATCH_DEBOUNCE_SECONDS <= DEFAULT_WATCH_DEBOUNCE_SECONDS);
            assert!(DEFAULT_WATCH_DEBOUNCE_SECONDS <= MAX_WATCH_DEBOUNCE_SECONDS);
            assert!(MIN_BATTERY_PAUSE_THRESHOLD <= DEFAULT_BATTERY_PAUSE_THRESHOLD);
            assert!(DEFAULT_BATTERY_PAUSE_THRESHOLD <= MAX_BATTERY_PAUSE_THRESHOLD);
        }
        assert_eq!(DEFAULT_BATTERY_PAUSE_THRESHOLD, 20);
        assert_eq!(MAX_WATCH_EXTRA_IGNORE_PATTERNS, 64);
        assert_eq!(MAX_WATCH_IGNORE_PATTERN_CHARS, 128);
        assert_eq!(WATCH_HEAVY_FILE_BYTES, 10 * 1024 * 1024);
        assert_eq!(WATCH_BATTERY_HEAVY_BYTES, 20 * 1024 * 1024);
        assert_eq!(WATCH_RECONCILE_STAT_PER_SECOND, 50);
        assert_eq!(WATCH_INTERACTIVE_YIELD_MILLIS, 3_000);
        assert_eq!(WATCH_HOT_ITEM_WINDOW_SECONDS, 300);
        assert_eq!(WATCH_HOT_ITEM_THRESHOLD, 3);
        assert_eq!(WATCH_MAX_COOLDOWN_SECONDS, 1_800);
    }

    #[test]
    fn memory_ref_prefix_is_stable() {
        // §9 invariant 20: CLI, Agent and MCP all depend on this exact prefix.
        assert_eq!(MEMORY_REF_PREFIX, "iwmem1.");
        assert!(MEMORY_REF_PREFIX.ends_with('.'));
    }

    #[test]
    fn quick_capture_limits_are_consistent() {
        assert_eq!(MAX_IMAGE_INPUT_BYTES, 20 * 1024 * 1024);
        assert_eq!(MAX_CAPTURED_IMAGE_DIMENSION, 16_384);
        assert_eq!(MAX_CAPTURED_IMAGE_PIXELS, 64_000_000);
        assert_eq!(MAX_INGRESS_FRAME_BYTES, 24 * 1024 * 1024);
        assert_eq!(MAX_CONTEXT_MENU_BATCH, 64);
    }

    #[test]
    fn subscription_limits_are_consistent() {
        assert_eq!(MIN_SUBSCRIPTION_POLL_SEC, 300);
        assert_eq!(DEFAULT_FEED_POLL_SEC, 1800);
        assert_eq!(DEFAULT_EMAIL_POLL_SEC, 600);
        assert_eq!(MAX_FEED_BYTES, 5 * 1024 * 1024);
        assert_eq!(MAX_EMAIL_MESSAGE_BYTES, 25 * 1024 * 1024);
        assert_eq!(MAX_EMAIL_ATTACHMENTS_PER_MESSAGE, 10);
        assert_eq!(MAX_SUBSCRIPTION_INITIAL_ITEMS, 50);
        assert_eq!(DEFAULT_SUBSCRIPTION_INITIAL_ITEMS, 20);
        assert_eq!(DEFAULT_EMAIL_INITIAL_ITEMS, 30);
        assert_eq!(DEFAULT_EMAIL_LOOKBACK_DAYS, 7);
        assert_eq!(MAX_SUBSCRIPTION_RUN_HISTORY, 50);
        assert_eq!(MAX_SUBSCRIPTION_NAME_LENGTH, 200);
        assert_eq!(MAX_SUBSCRIPTION_ITEMS_PER_SYNC, 200);
        assert_eq!(MAX_SUBSCRIPTION_EXTERNAL_KEY_LENGTH, 512);
        assert_eq!(MAX_SUBSCRIPTION_FILTER_KEYWORDS, 32);
        assert_eq!(MAX_SUBSCRIPTION_FILTER_KEYWORD_LENGTH, 128);
        assert_eq!(MAX_OPML_BYTES, 2 * 1024 * 1024);
        assert_eq!(MAX_OPML_FEEDS, 200);
    }
}
