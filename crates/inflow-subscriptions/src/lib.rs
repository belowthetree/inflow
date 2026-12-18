//! External subscription connectors, HTML sanitization, backlog-safe filtering,
//! OPML import/export, and HTTP transport contracts for `inflow`.

pub mod connector;
pub mod feed;
pub mod filter;
pub mod sanitize;
pub mod transport;
pub mod url;

pub use connector::{
    ConnectionProbeResult, DiscoveredEntryPreview, DiscoveredFeed, FeedContentMode, FeedCursor,
    FeedSubscriptionConfig, FetchBatchOutcome, FetchedEntry, SubscriptionConnector,
    SubscriptionCredential, SubscriptionFilterRules, SyncCursor,
};
pub use feed::discover::{discover_feeds, extract_html_feed_links};
pub use feed::opml::{parse_opml, render_opml, OpmlExportEntry, OpmlOutlineEntry};
pub use feed::rss_atom::{decode_feed_bytes, parse_feed_datetime, ParsedFeed};
pub use feed::{parse_feed_payload, FeedConnector};
pub use filter::{
    partition_pending_entries, partition_pending_entries_with_updates, PendingPartition,
    SeenEntryState,
};
pub use sanitize::{clean_plain_text, html_to_safe_markdown};
pub use transport::{
    FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest, SubscriptionHttpTransport,
};
pub use url::{
    content_hash_sha256, normalize_canonical_url, normalize_external_key,
    normalize_http_url_trimmed, resolve_relative_url, url_origin_key,
};
