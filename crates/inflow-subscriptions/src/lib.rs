//! External subscription connectors, HTML sanitization, backlog-safe filtering,
//! OPML import/export, and HTTP transport contracts for `inflow`.

pub mod connector;
pub mod digest;
pub mod email;
pub mod feed;
pub mod filter;
pub mod maildir;
pub mod sanitize;
pub mod transport;
pub mod url;
pub mod webpage;

pub use connector::{
    ConnectionProbeResult, DiscoveredEntryPreview, DiscoveredFeed, FeedContentMode, FeedCursor,
    FeedSubscriptionConfig, FetchBatchOutcome, FetchedAttachment, FetchedEntry,
    SubscriptionConnector, SubscriptionCredential, SubscriptionFilterRules, SyncCursor,
    SyncFetchOptions,
};
pub use digest::{
    build_digest_messages, build_local_extractive_digest, compute_digest_window,
    compute_next_digest_run_at, finalize_digest_markdown, format_digest_item_title,
    DigestCitationRecord, DigestSourceCandidate, FinalizedDigestContent,
};
pub use email::{
    decode_mailbox_name, decode_rfc2047_text, encode_mailbox_name, find_email_preset,
    fold_email_quotes, is_loopback_host, parse_raw_email, parse_raw_email_with_options,
    EmailAttachmentPolicy, EmailAttachmentRecord, EmailCursor, EmailImapConfig, EmailImapConnector,
    EmailImapPreset, EmailMailboxCursor, EmailParseOptions, FetchedRawMessage, ImapConnectOutcome,
    ImapConnectRequest, ImapSecurity, ImapSession, ImapStream, ImapTransport, ParsedEmail,
    EMAIL_IMAP_PRESETS, MAX_ATTACHMENTS_PER_EMAIL, MAX_ATTACHMENT_BYTES, MAX_EMAIL_BATCH_BYTES,
    MAX_EMAIL_RAW_BYTES, UID_SEARCH_WINDOW,
};
pub use feed::discover::{discover_feeds, extract_html_feed_links};
pub use feed::opml::{parse_opml, render_opml, OpmlExportEntry, OpmlOutlineEntry};
pub use feed::rss_atom::{decode_feed_bytes, parse_feed_datetime, ParsedFeed};
pub use feed::{parse_feed_payload, FeedConnector};
pub use filter::{
    partition_pending_entries, partition_pending_entries_with_updates, PendingPartition,
    SeenEntryState,
};
pub use maildir::{LocalMaildirConfig, LocalMaildirConnector, LocalMaildirCursor};
pub use sanitize::{
    clean_plain_text, html_elements_to_safe_markdown, html_to_safe_email_markdown,
    html_to_safe_markdown, html_to_safe_markdown_with_options, MarkdownSanitizeOptions,
};
pub use transport::{
    FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest, SubscriptionHttpTransport,
};
pub use url::{
    content_hash_sha256, normalize_canonical_url, normalize_external_key,
    normalize_http_url_trimmed, resolve_relative_url, url_origin_key,
};
pub use webpage::{
    compute_line_diff, extract_monitored_page, ExtractedMonitoredPage, WebPageChangeMode,
    WebPageConnector, WebPageCursor, WebPageDiff, WebPageSubscriptionConfig,
};
