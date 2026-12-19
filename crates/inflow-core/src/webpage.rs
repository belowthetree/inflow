//! Safe HTTP(S) webpage fetching, image archiving, SSRF checks, and `fetch_webpage` job handler.
//!
//! URL captures stay fast and network-free at capture time; when `enqueue_fetch`
//! is enabled (desktop UI), [`FetchWebpageHandler`] runs asynchronously in the
//! background worker pool:
//!
//! 1. Validates every target and every redirect hop against SSRF rules (HTTP(S)
//!    only, no embedded credentials, no localhost / loopback / private / link-local
//!    / CGNAT / multicast / IPv4-mapped internal addresses in production).
//! 2. Reads up to `MAX_HTML_BYTES` (5 MiB) HTML/text/image with explicit timeouts
//!    and `Accept-Encoding: identity`.
//! 3. Extracts clean Markdown, page title, meta description and candidate images
//!    through [`inflow_parsing::webpage`], downloads up to 12 real raster images
//!    (`png`/`jpeg`/`webp`/`gif`/`bmp`, >= 32x32, 5 MiB each / 20 MiB total / 25s
//!    budget), and persists bytes in [`ObjectStore`] before committing SQLite rows.
//! 4. Commits assets, canonical `Document`, `documents_fts`, active-generation
//!    chunks/FTS, updated title/summary/classification, and enqueues
//!    `embed_document` + `process_pipeline` in one `Db::write` transaction.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs};
use std::sync::{Arc, Once};
use std::time::{Duration, Instant};

use chrono::Duration as ChronoDuration;
use sha2::{Digest, Sha256};

use inflow_domain::enums::{
    ActorKind, CloudPolicy, ItemFormat, JobStatus, JobType, SecurityLevel, SourceKind, StorageMode,
    SubscriptionAutoPipelineMode,
};
use inflow_domain::ids::{AssetId, DocumentId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Document, Item, JsonMap, Revision, Source};
use inflow_domain::validate::{normalize_http_url, normalize_title, utc_now};
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::models::{Job, JobListQuery};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::repository;
use inflow_jobs::worker::{JobFailure, JobHandler, JobResult};
use inflow_parsing::classification::classify_item;
use inflow_parsing::text::{clamp_text, decode_utf8_text};
use inflow_parsing::webpage::{
    extract_text_links, extract_webpage, resolve_http_url, ExtractedWebpageImage,
    MAX_WEBPAGE_IMAGE_CANDIDATES, WEBPAGE_PARSER_ID, WEBPAGE_PARSER_VERSION,
};
use inflow_parsing::TextChunker;
use inflow_storage::db::{self as storage_db, Connection, Db};
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::secrets::{validate_api_key, SecretFile};
use inflow_storage::{repositories, vault};
use inflow_subscriptions::{
    url_origin_key, FetchNetworkPolicy, HttpFetchOutcome, HttpFetchRequest,
    SubscriptionHttpTransport,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::asset_preview::{best_asset_preview_for_item, inspect_raster_image};
use crate::core::{capture_url_patch, url_title, IwCore};
use crate::dto::{
    LibraryItem, LinkedWebpageSummary, TestWebToolsInput, TestWebToolsResult,
    UpdateWebToolsSettingsInput, WebToolsSettings,
};

/// Maximum HTML/text/direct-image payload fetched for the primary URL (5 MiB).
pub const MAX_HTML_BYTES: usize = 5 * 1024 * 1024;
/// Maximum size of a single archived webpage image (5 MiB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Maximum aggregate image bytes archived per webpage fetch (20 MiB).
pub const MAX_TOTAL_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Maximum number of images archived per webpage fetch.
pub const MAX_SAVED_IMAGES: usize = 12;
/// Minimum width and height (pixels) required for archived webpage images.
pub const MIN_IMAGE_DIMENSION: u32 = 32;
/// Maximum HTTP redirect hops followed manually per request.
pub const MAX_REDIRECTS: usize = 5;

const PAGE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const PAGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
pub(crate) const IMAGE_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const IMAGE_TOTAL_BUDGET: Duration = Duration::from_secs(25);
const READ_CHUNK_BYTES: usize = 64 * 1024;

const PAGE_ACCEPT: &str =
    "text/html,application/xhtml+xml,text/plain,text/markdown,image/*;q=0.8,*/*;q=0.5";
pub(crate) const IMAGE_ACCEPT: &str =
    "image/png,image/jpeg,image/webp,image/gif,image/bmp;q=0.9,*/*;q=0.1";
const WEBPAGE_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) InfoWorld/0.1.17 Safari/537.36";

/// Idempotency-key prefix for explicit manual re-fetch jobs triggered via `reanalyze_item`.
pub const REANALYZE_WEBPAGE_KEY_PREFIX: &str = "fetch_webpage:reanalyze:";

/// Idempotency-key prefix for full-article background upgrades triggered by RSS/Atom/JSON
/// subscriptions (`fetch_webpage:subscription:<auto_pipeline_mode>:<item_id>:r<revision>`).
pub const SUBSCRIPTION_FULL_FETCH_KEY_PREFIX: &str = "fetch_webpage:subscription:";

pub(crate) fn subscription_full_fetch_key(
    item_id: ItemId,
    revision: u32,
    mode: SubscriptionAutoPipelineMode,
) -> String {
    format!(
        "{SUBSCRIPTION_FULL_FETCH_KEY_PREFIX}{}:{item_id}:r{revision}",
        mode.as_str()
    )
}

fn parse_subscription_fetch_mode(idempotency_key: &str) -> Option<SubscriptionAutoPipelineMode> {
    let rest = idempotency_key.strip_prefix(SUBSCRIPTION_FULL_FETCH_KEY_PREFIX)?;
    let mode_str = rest.split(':').next()?;
    SubscriptionAutoPipelineMode::parse(mode_str, "auto_pipeline_mode").ok()
}

/// `app_metadata` key storing DeepSeek Web Tools (`fetch`) settings JSON.
pub const WEB_TOOLS_SETTINGS_KEY: &str = "web_tools_settings";
const WEB_TOOLS_SETTINGS_VERSION: u32 = 1;
/// Default DeepSeek API base URL.
pub const DEFAULT_DEEPSEEK_BASE_URL: &str = "https://api.deepseek.com";
/// Default target URL used when testing DeepSeek Web Tools connectivity.
pub const DEFAULT_DEEPSEEK_TEST_URL: &str = "https://example.com";
const DEEPSEEK_FETCH_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_DEEPSEEK_RESPONSE_BYTES: usize = 6 * 1024 * 1024;
const MAX_DEEPSEEK_URL_CHARS: usize = 8192;
const MAX_DEEPSEEK_BASE_URL_CHARS: usize = 512;

/// Response payload returned by [`WebpageTransport::fetch`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedResource {
    pub final_url: String,
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
}

/// Extracted webpage title + Markdown returned by DeepSeek `POST /v1/tools/fetch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeepSeekFetchedPage {
    pub title: Option<String>,
    pub content: String,
}

/// Replaceable HTTP boundary for webpage and image fetching.
pub trait WebpageTransport: Send + Sync {
    /// Whether loopback and private-network targets are permitted (test transport only).
    fn allows_private_ips(&self) -> bool {
        false
    }

    /// Fetch `url` with explicit `Accept`, byte budget and request timeout.
    fn fetch(
        &self,
        url: &str,
        accept: &str,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<FetchedResource>;

    /// Fetch `target_url` via DeepSeek Web Tools (`POST <base_url>/v1/tools/fetch`).
    fn fetch_deepseek(
        &self,
        _base_url: &str,
        _api_key: &str,
        _target_url: &str,
    ) -> Result<DeepSeekFetchedPage> {
        Err(IwError::unsupported_operation(
            "DeepSeek Web Tools fetch is not supported by this transport",
        ))
    }
}

/// Production HTTP(S) transport backed by `reqwest::blocking` with SSRF checks.
#[derive(Debug, Clone)]
pub struct ReqwestWebpageTransport {
    policy: FetchNetworkPolicy,
}

impl Default for ReqwestWebpageTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestWebpageTransport {
    /// Standard production transport: blocks localhost, loopback and all private/internal IPs.
    #[must_use]
    pub fn new() -> Self {
        Self {
            policy: FetchNetworkPolicy::PublicOnly,
        }
    }

    /// Loopback/private-network opt-in exclusively for local `TcpListener` integration tests
    /// (still resolves & pins DNS and blocks link-local, metadata, and reserved ranges).
    #[must_use]
    pub fn allowing_private_ips() -> Self {
        Self {
            policy: FetchNetworkPolicy::AllowPrivateNoMetadata,
        }
    }
}

impl WebpageTransport for ReqwestWebpageTransport {
    fn allows_private_ips(&self) -> bool {
        self.policy == FetchNetworkPolicy::AllowPrivateNoMetadata
    }

    fn fetch(
        &self,
        url: &str,
        accept: &str,
        max_bytes: usize,
        timeout: Duration,
    ) -> Result<FetchedResource> {
        install_crypto_provider();
        let mut current_url = url.to_owned();
        for hop in 0..=MAX_REDIRECTS {
            let pinned = resolve_and_validate_fetch_target(&current_url, self.policy)?;
            let mut builder = reqwest::blocking::Client::builder()
                .user_agent(WEBPAGE_USER_AGENT)
                .connect_timeout(PAGE_CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none());
            if let Some((host, addrs)) = pinned.as_ref() {
                builder = builder.resolve_to_addrs(host, addrs);
            }
            let client = builder.build().map_err(|_| {
                http_transient("client", "cannot initialize HTTP client for webpage fetch")
            })?;

            let mut response = client
                .get(&current_url)
                .timeout(timeout)
                .header(reqwest::header::ACCEPT, accept)
                .header(reqwest::header::ACCEPT_ENCODING, "identity")
                .send()
                .map_err(|error| map_reqwest_error(&error))?;

            let status = response.status();
            let status_code = status.as_u16();
            if status.is_redirection() {
                if hop == MAX_REDIRECTS {
                    return Err(IwError::new(
                        ErrorCode::ModelHttpError,
                        "webpage redirected too many times",
                    )
                    .with_detail("reason", "too_many_redirects")
                    .with_detail("status", status_code));
                }
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|val| val.to_str().ok())
                else {
                    return Err(IwError::new(
                        ErrorCode::ModelHttpError,
                        "webpage redirect omitted Location header",
                    )
                    .with_detail("status", status_code));
                };
                let next_url = resolve_http_url(&current_url, location).ok_or_else(|| {
                    IwError::security_violation("webpage redirect target uses an unsafe URL")
                })?;
                current_url = next_url;
                continue;
            }

            if !status.is_success() {
                return Err(IwError::new(
                    ErrorCode::ModelHttpError,
                    format!("webpage fetch returned HTTP {status_code}"),
                )
                .with_detail("status", status_code));
            }

            if let Some(len) = response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|val| val.to_str().ok())
                .and_then(|raw| raw.trim().parse::<u64>().ok())
            {
                if len > max_bytes as u64 {
                    return Err(IwError::new(
                        ErrorCode::InputTooLarge,
                        "remote response exceeds maximum allowed bytes",
                    )
                    .with_detail("max_input_bytes", max_bytes));
                }
            }

            let content_type = response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|val| val.to_str().ok())
                .unwrap_or("")
                .trim()
                .to_owned();

            let mut body = Vec::new();
            let mut chunk = [0u8; READ_CHUNK_BYTES];
            loop {
                let n = response.read(&mut chunk).map_err(|error| {
                    IwError::new(
                        ErrorCode::ModelHttpError,
                        format!("failed reading webpage response: {error}"),
                    )
                    .with_detail("reason", "network_or_timeout")
                })?;
                if n == 0 {
                    break;
                }
                if body.len().saturating_add(n) > max_bytes {
                    return Err(IwError::new(
                        ErrorCode::InputTooLarge,
                        "remote response exceeds maximum allowed bytes",
                    )
                    .with_detail("max_input_bytes", max_bytes));
                }
                body.extend_from_slice(&chunk[..n]);
            }

            return Ok(FetchedResource {
                final_url: current_url,
                status: status_code,
                content_type,
                body,
            });
        }

        Err(IwError::new(
            ErrorCode::ModelHttpError,
            "webpage redirected too many times",
        )
        .with_detail("reason", "too_many_redirects"))
    }

    fn fetch_deepseek(
        &self,
        base_url: &str,
        api_key: &str,
        target_url: &str,
    ) -> Result<DeepSeekFetchedPage> {
        let allow_private = self.allows_private_ips();
        let endpoint = deepseek_fetch_endpoint(base_url, allow_private)?;
        let pinned_endpoint = resolve_and_validate_fetch_target(&endpoint, self.policy)?;

        let normalized_target = normalize_http_url(target_url)?;
        if normalized_target.chars().count() > MAX_DEEPSEEK_URL_CHARS {
            return Err(IwError::validation(
                "url",
                format!("target URL must be at most {MAX_DEEPSEEK_URL_CHARS} characters"),
            ));
        }
        validate_fetch_target_with_policy(&normalized_target, self.policy)?;
        validate_api_key(api_key)?;

        install_crypto_provider();
        let mut builder = reqwest::blocking::Client::builder()
            .user_agent(WEBPAGE_USER_AGENT)
            .connect_timeout(PAGE_CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if let Some((host, addrs)) = pinned_endpoint.as_ref() {
            builder = builder.resolve_to_addrs(host, addrs);
        }
        let client = builder.build().map_err(|_| {
            http_transient(
                "client",
                "cannot initialize HTTP client for DeepSeek Web Tools",
            )
        })?;

        #[derive(Serialize)]
        struct DeepSeekFetchRequest<'a> {
            url: &'a str,
        }

        let mut response = client
            .post(&endpoint)
            .timeout(DEEPSEEK_FETCH_TIMEOUT)
            .bearer_auth(api_key)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(reqwest::header::ACCEPT, "application/json")
            .header(reqwest::header::ACCEPT_ENCODING, "identity")
            .json(&DeepSeekFetchRequest {
                url: &normalized_target,
            })
            .send()
            .map_err(|_| {
                http_transient(
                    "network_or_timeout",
                    "network request failed while calling DeepSeek Web Tools",
                )
            })?;

        let status = response.status();
        let status_code = status.as_u16();
        if status.is_redirection() {
            return Err(IwError::new(
                ErrorCode::ModelHttpError,
                format!("DeepSeek Web Tools endpoint redirected unexpectedly (HTTP {status_code})"),
            )
            .with_detail("status", status_code)
            .with_detail("reason", "deepseek_unexpected_redirect"));
        }
        if !status.is_success() {
            let (reason, message) = match status_code {
                401 => (
                    "deepseek_unauthorized",
                    "DeepSeek Web Tools API key is invalid or unauthorized (HTTP 401)".to_owned(),
                ),
                402 => (
                    "deepseek_insufficient_balance",
                    "DeepSeek account has insufficient balance (HTTP 402)".to_owned(),
                ),
                403 => (
                    "deepseek_forbidden",
                    "DeepSeek Web Tools rejected the URL under its security policy (HTTP 403)"
                        .to_owned(),
                ),
                404 => (
                    "deepseek_fetch_failed",
                    "DeepSeek Web Tools failed to fetch or extract readable Markdown (HTTP 404)"
                        .to_owned(),
                ),
                400 | 422 => (
                    "deepseek_invalid_request",
                    format!(
                        "DeepSeek Web Tools rejected the fetch parameters (HTTP {status_code})"
                    ),
                ),
                429 => (
                    "deepseek_rate_limited",
                    "DeepSeek Web Tools rate limit reached (HTTP 429)".to_owned(),
                ),
                500..=599 => (
                    "deepseek_upstream_error",
                    format!("DeepSeek Web Tools service returned HTTP {status_code}"),
                ),
                _ => (
                    "deepseek_http_error",
                    format!("DeepSeek Web Tools returned HTTP {status_code}"),
                ),
            };
            return Err(IwError::new(ErrorCode::ModelHttpError, message)
                .with_detail("status", status_code)
                .with_detail("reason", reason));
        }

        if let Some(len) = response
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|val| val.to_str().ok())
            .and_then(|raw| raw.trim().parse::<u64>().ok())
        {
            if len > MAX_DEEPSEEK_RESPONSE_BYTES as u64 {
                return Err(IwError::new(
                    ErrorCode::InputTooLarge,
                    "DeepSeek Web Tools response exceeds maximum allowed bytes",
                )
                .with_detail("max_input_bytes", MAX_DEEPSEEK_RESPONSE_BYTES));
            }
        }

        let mut body = Vec::new();
        let mut chunk = [0u8; READ_CHUNK_BYTES];
        loop {
            let n = response.read(&mut chunk).map_err(|_| {
                http_transient(
                    "network_or_timeout",
                    "failed reading DeepSeek Web Tools response",
                )
            })?;
            if n == 0 {
                break;
            }
            if body.len().saturating_add(n) > MAX_DEEPSEEK_RESPONSE_BYTES {
                return Err(IwError::new(
                    ErrorCode::InputTooLarge,
                    "DeepSeek Web Tools response exceeds maximum allowed bytes",
                )
                .with_detail("max_input_bytes", MAX_DEEPSEEK_RESPONSE_BYTES));
            }
            body.extend_from_slice(&chunk[..n]);
        }

        #[derive(Deserialize)]
        struct DeepSeekFetchResponse {
            #[serde(default)]
            title: Option<String>,
            #[serde(default)]
            content: Option<String>,
        }

        let parsed: DeepSeekFetchResponse = serde_json::from_slice(&body).map_err(|_| {
            IwError::new(
                ErrorCode::ModelHttpError,
                "DeepSeek Web Tools returned invalid JSON",
            )
            .with_detail("reason", "deepseek_invalid_json")
        })?;

        let content = parsed.content.unwrap_or_default();
        if content.trim().is_empty() {
            return Err(IwError::new(
                ErrorCode::HtmlNoText,
                "DeepSeek Web Tools returned empty content for URL",
            ));
        }
        let title = parsed
            .title
            .as_deref()
            .and_then(|value| normalize_title(value).ok());

        Ok(DeepSeekFetchedPage { title, content })
    }
}

/// Production HTTP(S) transport for external subscriptions built atop the unified SSRF layer.
#[derive(Debug, Clone, Default)]
pub struct ReqwestSubscriptionTransport;

impl ReqwestSubscriptionTransport {
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl SubscriptionHttpTransport for ReqwestSubscriptionTransport {
    fn fetch(&self, req: HttpFetchRequest) -> Result<HttpFetchOutcome> {
        install_crypto_provider();
        let initial_url = normalize_http_url(&req.url)?;
        let initial_origin = url_origin_key(&initial_url);
        let mut current_url = initial_url;
        let mut permanent_chain_open = true;
        let mut permanent_redirect_url: Option<String> = None;

        for hop in 0..=MAX_REDIRECTS {
            let pinned = resolve_and_validate_fetch_target(&current_url, req.network_policy)?;
            let mut builder = reqwest::blocking::Client::builder()
                .user_agent(WEBPAGE_USER_AGENT)
                .connect_timeout(PAGE_CONNECT_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none());
            if let Some((host, addrs)) = pinned.as_ref() {
                builder = builder.resolve_to_addrs(host, addrs);
            }
            let client = builder.build().map_err(|_| {
                http_transient(
                    "client",
                    "cannot initialize HTTP client for subscription fetch",
                )
            })?;

            let same_origin = url_origin_key(&current_url) == initial_origin;
            let mut request_builder = client
                .get(&current_url)
                .timeout(req.timeout)
                .header(reqwest::header::ACCEPT, &req.accept)
                .header(reqwest::header::ACCEPT_ENCODING, "identity");

            if same_origin {
                if let Some((ref header_name, ref header_val)) = req.auth_header {
                    let name = reqwest::header::HeaderName::from_bytes(header_name.as_bytes())
                        .map_err(|_| {
                            IwError::validation("credential", "invalid HTTP header name")
                        })?;
                    let value =
                        reqwest::header::HeaderValue::from_str(header_val).map_err(|_| {
                            IwError::validation("credential", "invalid HTTP header value")
                        })?;
                    request_builder = request_builder.header(name, value);
                }
                if let Some(ref etag) = req.if_none_match {
                    request_builder = request_builder.header(reqwest::header::IF_NONE_MATCH, etag);
                }
                if let Some(ref last_mod) = req.if_modified_since {
                    request_builder =
                        request_builder.header(reqwest::header::IF_MODIFIED_SINCE, last_mod);
                }
            }

            let mut response = request_builder
                .send()
                .map_err(|error| map_reqwest_error(&error))?;

            let status = response.status();
            let status_code = status.as_u16();
            if status_code == 304 {
                return Ok(HttpFetchOutcome::NotModified);
            }
            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                if hop == MAX_REDIRECTS {
                    return Err(IwError::new(
                        ErrorCode::ModelHttpError,
                        "subscription feed redirected too many times",
                    )
                    .with_detail("reason", "too_many_redirects")
                    .with_detail("status", status_code));
                }
                let Some(location) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|val| val.to_str().ok())
                else {
                    return Err(IwError::new(
                        ErrorCode::ModelHttpError,
                        "subscription redirect omitted Location header",
                    )
                    .with_detail("status", status_code));
                };
                let next_url = resolve_http_url(&current_url, location).ok_or_else(|| {
                    IwError::security_violation("subscription redirect target uses an unsafe URL")
                })?;
                if matches!(status_code, 301 | 308) {
                    if permanent_chain_open && url_origin_key(&next_url) == initial_origin {
                        permanent_redirect_url = Some(next_url.clone());
                    } else {
                        // Never auto-persist cross-origin permanent redirects: doing so would
                        // promote the new origin to the initial origin on the next sync and
                        // replay stored HTTP credentials to the third-party host.
                        permanent_chain_open = false;
                        permanent_redirect_url = None;
                    }
                } else {
                    permanent_chain_open = false;
                }
                current_url = next_url;
                continue;
            }

            if status_code == 304 {
                return Ok(HttpFetchOutcome::NotModified);
            }
            if status_code == 410 {
                return Ok(HttpFetchOutcome::Gone);
            }
            if matches!(status_code, 401 | 403) {
                return Ok(HttpFetchOutcome::AuthFailed {
                    status: status_code,
                });
            }
            if status_code == 429 {
                let retry_after_sec =
                    parse_retry_after_header(response.headers().get(reqwest::header::RETRY_AFTER));
                return Ok(HttpFetchOutcome::RateLimited { retry_after_sec });
            }
            if !status.is_success() {
                return Err(IwError::new(
                    ErrorCode::ModelHttpError,
                    format!("subscription feed returned HTTP {status_code}"),
                )
                .with_detail("status", status_code));
            }

            if let Some(len) = response
                .headers()
                .get(reqwest::header::CONTENT_LENGTH)
                .and_then(|val| val.to_str().ok())
                .and_then(|raw| raw.trim().parse::<u64>().ok())
            {
                if len > req.max_bytes as u64 {
                    return Err(IwError::new(
                        ErrorCode::InputTooLarge,
                        "remote feed exceeds maximum allowed bytes",
                    )
                    .with_detail("max_input_bytes", req.max_bytes));
                }
            }

            let content_type =
                header_str(response.headers(), reqwest::header::CONTENT_TYPE).unwrap_or_default();
            let etag = header_str(response.headers(), reqwest::header::ETAG);
            let last_modified = header_str(response.headers(), reqwest::header::LAST_MODIFIED);

            let mut body = Vec::new();
            let mut chunk = [0u8; READ_CHUNK_BYTES];
            loop {
                let n = response.read(&mut chunk).map_err(|error| {
                    IwError::new(
                        ErrorCode::ModelHttpError,
                        format!("failed reading subscription response: {error}"),
                    )
                    .with_detail("reason", "network_or_timeout")
                })?;
                if n == 0 {
                    break;
                }
                if body.len().saturating_add(n) > req.max_bytes {
                    return Err(IwError::new(
                        ErrorCode::InputTooLarge,
                        "remote feed exceeds maximum allowed bytes",
                    )
                    .with_detail("max_input_bytes", req.max_bytes));
                }
                body.extend_from_slice(&chunk[..n]);
            }

            let safe_permanent_redirect = permanent_redirect_url
                .filter(|redirect_url| url_origin_key(redirect_url) == initial_origin);
            return Ok(HttpFetchOutcome::Ok {
                final_url: current_url,
                permanent_redirect_url: safe_permanent_redirect,
                content_type,
                etag,
                last_modified,
                body,
            });
        }

        Err(IwError::new(
            ErrorCode::ModelHttpError,
            "subscription feed redirected too many times",
        )
        .with_detail("reason", "too_many_redirects"))
    }
}

fn header_str(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<String> {
    headers
        .get(name)
        .and_then(|val| val.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn parse_retry_after_header(value: Option<&reqwest::header::HeaderValue>) -> Option<u64> {
    let raw = value?.to_str().ok()?.trim();
    if let Ok(seconds) = raw.parse::<u64>() {
        return Some(seconds.clamp(1, 86_400));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc2822(raw) {
        let delta = dt
            .with_timezone(&chrono::Utc)
            .signed_duration_since(utc_now())
            .num_seconds();
        return Some(u64::try_from(delta.clamp(1, 86_400)).unwrap_or(60));
    }
    None
}

pub(crate) fn install_crypto_provider() {
    static INSTALL: Once = Once::new();
    INSTALL.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

fn http_transient(reason: &str, message: &str) -> IwError {
    IwError::new(ErrorCode::ModelHttpError, message).with_detail("reason", reason)
}

fn map_reqwest_error(_error: &reqwest::Error) -> IwError {
    http_transient(
        "network_or_timeout",
        "network request failed while fetching webpage",
    )
}

/// Lexical SSRF check (offline-safe: validates scheme, embedded credentials, internal hostnames,
/// and non-public IP literals without performing DNS resolution).
fn validate_fetch_target_lexical(
    url: &str,
    policy: FetchNetworkPolicy,
) -> Result<(reqwest::Url, String, bool)> {
    let normalized = normalize_http_url(url)?;
    let parsed = reqwest::Url::parse(&normalized)
        .map_err(|_| IwError::security_violation("URL cannot be parsed safely"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(IwError::security_violation(
            "only http and https webpage fetches are permitted",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(IwError::security_violation(
            "embedded credentials in URL are not permitted",
        ));
    }
    let host = parsed
        .host_str()
        .map(str::trim)
        .filter(|h| !h.is_empty())
        .ok_or_else(|| IwError::security_violation("URL must contain a host"))?;

    let unbracketed = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host)
        .to_owned();

    let lowered = host.trim_end_matches('.').to_ascii_lowercase();
    if is_metadata_hostname(&lowered) {
        return Err(IwError::security_violation(
            "fetching cloud metadata hostnames is blocked",
        ));
    }

    match policy {
        FetchNetworkPolicy::AllowPrivateNoMetadata => {
            if let Ok(ip) = unbracketed.parse::<IpAddr>() {
                if !is_allowed_private_no_metadata_ip(&ip) {
                    return Err(IwError::security_violation(
                        "fetching link-local, metadata, or reserved IP addresses is blocked",
                    ));
                }
                return Ok((parsed, unbracketed, true));
            }
            // NEVER skip DNS resolution or pinning for hostnames in AllowPrivateNoMetadata mode
            // so DNS rebinding to 169.254.169.254 / link-local / CGNAT cannot slip past.
            Ok((parsed, unbracketed, false))
        }
        FetchNetworkPolicy::PublicOnly => {
            if lowered == "localhost"
                || lowered.ends_with(".localhost")
                || lowered.ends_with(".local")
                || lowered.ends_with(".internal")
            {
                return Err(IwError::security_violation(
                    "fetching local or internal hostnames is blocked",
                ));
            }

            if let Ok(ip) = unbracketed.parse::<IpAddr>() {
                if !is_public_ip(&ip) {
                    return Err(IwError::security_violation(
                        "fetching loopback, private or link-local IP addresses is blocked",
                    ));
                }
                return Ok((parsed, unbracketed, true));
            }

            Ok((parsed, unbracketed, false))
        }
    }
}

fn is_metadata_hostname(lowered: &str) -> bool {
    lowered == "metadata.google.internal"
        || lowered.ends_with(".metadata.google.internal")
        || lowered == "metadata.goog"
        || lowered == "instance-data"
        || lowered == "metadata.azure.com"
}

fn ip_allowed_for_policy(ip: &IpAddr, policy: FetchNetworkPolicy) -> bool {
    match policy {
        FetchNetworkPolicy::PublicOnly => is_public_ip(ip),
        FetchNetworkPolicy::AllowPrivateNoMetadata => is_allowed_private_no_metadata_ip(ip),
    }
}

/// Resolve and validate `url` against the requested [`FetchNetworkPolicy`],
/// returning the pinned `(host, SocketAddr)` pairs so callers can bind the HTTP
/// client to the validated addresses and close the DNS rebinding window.
fn resolve_and_validate_fetch_target(
    url: &str,
    policy: FetchNetworkPolicy,
) -> Result<Option<(String, Vec<SocketAddr>)>> {
    let (parsed, unbracketed, skip_dns) = validate_fetch_target_lexical(url, policy)?;
    if skip_dns {
        return Ok(None);
    }

    let port = parsed.port_or_known_default().unwrap_or(80);
    let addrs: Vec<_> = (unbracketed.as_str(), port)
        .to_socket_addrs()
        .map_err(|_| http_transient("network_or_timeout", "failed resolving webpage host"))?
        .collect();
    if addrs.is_empty() {
        return Err(http_transient(
            "network_or_timeout",
            "DNS resolved no addresses for webpage host",
        ));
    }
    for addr in &addrs {
        if !ip_allowed_for_policy(&addr.ip(), policy) {
            let msg = match policy {
                FetchNetworkPolicy::PublicOnly => {
                    "webpage host resolved to a non-public IP address"
                }
                FetchNetworkPolicy::AllowPrivateNoMetadata => {
                    "host resolved to a blocked link-local, metadata, or reserved IP address"
                }
            };
            return Err(IwError::security_violation(msg));
        }
    }
    Ok(Some((unbracketed, addrs)))
}

/// Resolve and validate a bare TCP target `(host, port)` (e.g. IMAP server) against
/// the same SSRF / metadata / DNS-rebinding boundaries used by HTTP fetches.
pub(crate) fn resolve_and_validate_tcp_target(
    host: &str,
    port: u16,
    policy: FetchNetworkPolicy,
) -> Result<Vec<SocketAddr>> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err(IwError::security_violation("target host must not be empty"));
    }
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let lowered = unbracketed.trim_end_matches('.').to_ascii_lowercase();

    if is_metadata_hostname(&lowered) {
        return Err(IwError::security_violation(
            "connecting to cloud metadata hostnames is blocked",
        ));
    }

    if policy == FetchNetworkPolicy::PublicOnly
        && (lowered == "localhost"
            || lowered.ends_with(".localhost")
            || lowered.ends_with(".local")
            || lowered.ends_with(".internal"))
    {
        return Err(IwError::security_violation(
            "connecting to local or internal hostnames is blocked",
        ));
    }

    if let Ok(ip) = unbracketed.parse::<IpAddr>() {
        if !ip_allowed_for_policy(&ip, policy) {
            return Err(IwError::security_violation(
                "connecting to blocked link-local, metadata, or private IP addresses is denied",
            ));
        }
        return Ok(vec![SocketAddr::new(ip, port)]);
    }

    let addrs: Vec<_> = (unbracketed, port)
        .to_socket_addrs()
        .map_err(|_| http_transient("network_or_timeout", "failed resolving remote host"))?
        .collect();
    if addrs.is_empty() {
        return Err(http_transient(
            "network_or_timeout",
            "DNS resolved no addresses for target host",
        ));
    }
    for addr in &addrs {
        if !ip_allowed_for_policy(&addr.ip(), policy) {
            return Err(IwError::security_violation(
                "target host resolved to a blocked IP address",
            ));
        }
    }
    Ok(addrs)
}

/// Validate `url` under an explicit [`FetchNetworkPolicy`].
pub(crate) fn validate_fetch_target_with_policy(
    url: &str,
    policy: FetchNetworkPolicy,
) -> Result<()> {
    let _ = resolve_and_validate_fetch_target(url, policy)?;
    Ok(())
}

/// Validate `url` and reject private/loopback/internal hosts when `allow_private_ips` is false.
pub(crate) fn validate_fetch_target(url: &str, allow_private_ips: bool) -> Result<()> {
    let policy = if allow_private_ips {
        FetchNetworkPolicy::AllowPrivateNoMetadata
    } else {
        FetchNetworkPolicy::PublicOnly
    };
    validate_fetch_target_with_policy(url, policy)
}

fn is_allowed_private_no_metadata_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_allowed_private_no_metadata_ipv4(v4),
        IpAddr::V6(v6) => is_allowed_private_no_metadata_ipv6(v6),
    }
}

fn is_allowed_private_no_metadata_ipv4(v4: &Ipv4Addr) -> bool {
    if v4.is_link_local() || v4.is_broadcast() || v4.is_multicast() || v4.is_unspecified() {
        return false;
    }
    let octets = v4.octets();
    // 0.0.0.0/8 ("this network")
    if octets[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 shared CGNAT space (includes Alibaba Cloud metadata 100.100.100.200)
    if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 192.0.0.0/24 IETF protocol assignments
    if octets[0] == 192 && octets[1] == 0 && octets[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 benchmarking
    if octets[0] == 198 && (octets[1] == 18 || octets[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 reserved future use
    if octets[0] >= 240 {
        return false;
    }
    true
}

fn is_allowed_private_no_metadata_ipv6(v6: &Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_allowed_private_no_metadata_ipv4(&mapped);
    }
    if v6.is_unspecified() || v6.is_multicast() {
        return false;
    }
    let segs = v6.segments();
    let seg0 = segs[0];
    // Link-local fe80::/10
    if (seg0 & 0xffc0) == 0xfe80 {
        return false;
    }
    // Deprecated site-local fec0::/10
    if (seg0 & 0xffc0) == 0xfec0 {
        return false;
    }
    // AWS IPv6 Instance Metadata Service fd00:ec2::/32
    if seg0 == 0xfd00 && segs[1] == 0x0ec2 {
        return false;
    }
    true
}

fn is_public_ip(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(v4: &Ipv4Addr) -> bool {
    if v4.is_loopback()
        || v4.is_private()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_multicast()
        || v4.is_unspecified()
    {
        return false;
    }
    let octets = v4.octets();
    // 0.0.0.0/8 ("this network")
    if octets[0] == 0 {
        return false;
    }
    // 100.64.0.0/10 shared CGNAT space
    if octets[0] == 100 && (octets[1] & 0b1100_0000) == 64 {
        return false;
    }
    // 192.0.0.0/24 IETF protocol assignments
    if octets[0] == 192 && octets[1] == 0 && octets[2] == 0 {
        return false;
    }
    // 198.18.0.0/15 benchmarking
    if octets[0] == 198 && (octets[1] == 18 || octets[1] == 19) {
        return false;
    }
    // 240.0.0.0/4 reserved future use
    if octets[0] >= 240 {
        return false;
    }
    true
}

fn is_public_ipv6(v6: &Ipv6Addr) -> bool {
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_public_ipv4(&mapped);
    }
    if v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() {
        return false;
    }
    let seg0 = v6.segments()[0];
    // Unique local fc00::/7
    if (seg0 & 0xfe00) == 0xfc00 {
        return false;
    }
    // Link-local fe80::/10
    if (seg0 & 0xffc0) == 0xfe80 {
        return false;
    }
    // Deprecated site-local fec0::/10
    if (seg0 & 0xffc0) == 0xfec0 {
        return false;
    }
    true
}

/// Real `fetch_webpage` background job handler.
pub struct FetchWebpageHandler {
    db: Arc<Db>,
    objects: ObjectStore,
    secrets: Arc<SecretFile>,
    transport: Arc<dyn WebpageTransport>,
    chunker: TextChunker,
    locale: Locale,
}

impl FetchWebpageHandler {
    /// Build a `fetch_webpage` handler and ensure the structured FTS/chunk generation is ready.
    pub fn try_new(
        db: Arc<Db>,
        objects: ObjectStore,
        secrets: Arc<SecretFile>,
        transport: Arc<dyn WebpageTransport>,
    ) -> Result<Self> {
        let chunker = TextChunker::new();
        index::ensure_current(&db, &chunker)?;
        Ok(Self {
            db,
            objects,
            secrets,
            transport,
            chunker,
            locale: Locale::ZhCn,
        })
    }

    /// Set the locale used for fallback canonical copy and diagnostic fetch hints.
    #[must_use]
    pub fn with_locale(mut self, locale: Locale) -> Self {
        self.locale = locale;
        self
    }

    fn execute_fetch(&self, job: &Job) -> JobResult {
        let Some(item_id) = job.item_id() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "fetch_webpage job does not name an item subject",
                )
                .with_detail("reason", "missing_item_subject"),
            ));
        };
        let Some(expected_revision) = job.item_revision() else {
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidInput,
                    "fetch_webpage job does not pin an item revision",
                )
                .with_detail("reason", "missing_item_revision"),
            ));
        };

        let snapshot = self
            .db
            .snapshot(|conn| {
                Ok((
                    repositories::get_item(conn, item_id, false)?,
                    repositories::sources_for_item(conn, item_id)?,
                    repositories::documents_for_item(conn, item_id)?,
                ))
            })
            .map_err(JobFailure::transient)?;

        let (Some(item), sources, documents) = snapshot else {
            return Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_missing"),
            ));
        };
        if item.security_level() == SecurityLevel::Secret {
            return Err(JobFailure::fatal(
                IwError::secret_not_supported("secret items are not fetched in the background")
                    .with_detail("reason", "secret_item"),
            ));
        }

        let Some(url_source) = sources
            .iter()
            .find(|source| source.kind() == SourceKind::Url)
        else {
            return Err(JobFailure::fatal(
                IwError::new(ErrorCode::InvalidInput, "item has no recorded URL source")
                    .with_detail("reason", "no_source")
                    .with_detail("item_id", item_id.to_string()),
            ));
        };
        let target_url = url_source.uri().to_owned();

        let subscription_mode = parse_subscription_fetch_mode(job.idempotency_key());
        let force_refetch = job
            .idempotency_key()
            .starts_with(REANALYZE_WEBPAGE_KEY_PREFIX)
            || subscription_mode.is_some();
        let has_doc_for_current = documents
            .iter()
            .any(|doc| doc.revision() == item.current_revision());

        if has_doc_for_current {
            if item.current_revision() != expected_revision {
                return Err(JobFailure::fatal(revision_conflict(
                    item_id,
                    expected_revision,
                )));
            }
            if !force_refetch {
                return self.ensure_derived_jobs(job, item_id, expected_revision);
            }
        }

        let target_revision = if force_refetch && has_doc_for_current {
            expected_revision
                .checked_add(1)
                .ok_or_else(|| JobFailure::fatal(IwError::internal("item revision overflow")))?
        } else {
            expected_revision
        };

        let prepared = match self.prepare_for_fetch(&item, &target_url) {
            Ok(prepared) => prepared,
            Err(failure) => {
                // Full-article subscription fetches commit revision 1 (feed summary) upfront.
                // When the full fetch exhausts all attempts (or hits a fatal error), preserve r1
                // and kick off embedding/pipeline so the entry stays searchable in the library.
                let is_terminal = !failure.retryable || job.attempts() >= job.max_attempts();
                if subscription_mode.is_some() && has_doc_for_current && is_terminal {
                    let _ = self.ensure_derived_jobs_for_mode(
                        job,
                        item_id,
                        expected_revision,
                        subscription_mode,
                    );
                }
                return Err(failure);
            }
        };
        self.commit(
            job,
            &target_url,
            expected_revision,
            target_revision,
            force_refetch,
            subscription_mode,
            prepared,
        )
    }

    fn prepare_for_fetch(
        &self,
        item: &Item,
        target_url: &str,
    ) -> std::result::Result<PreparedWebpage, JobFailure> {
        let local_only_hint = match self.locale {
            Locale::ZhCn => "（该条目为仅本地处理，未使用 DeepSeek 联网抓取）",
            Locale::En => " (local-only item; DeepSeek web fetch was not used)",
        };
        let route = if item.security_level() != SecurityLevel::Normal {
            DeepSeekRoute::Skip {
                reason: "private",
                hint: Some(local_only_hint),
            }
        } else if item.cloud_policy() != CloudPolicy::CloudAllowed {
            DeepSeekRoute::Skip {
                reason: "local_only",
                hint: Some(local_only_hint),
            }
        } else {
            let web_tools =
                load_web_tools_settings(&self.db, &self.secrets).map_err(classify_fetch_failure)?;
            let stored_key = self
                .secrets
                .read_deepseek_web_tools_api_key()
                .map_err(classify_fetch_failure)?
                .filter(|key| !key.trim().is_empty());
            match (web_tools.enabled, stored_key) {
                (true, Some(api_key)) => DeepSeekRoute::Use {
                    base_url: web_tools.deepseek_base_url,
                    api_key,
                },
                (true, None) => DeepSeekRoute::Skip {
                    reason: "api_key_not_configured",
                    hint: None,
                },
                (false, Some(_)) => DeepSeekRoute::Skip {
                    reason: "disabled_with_key",
                    hint: Some(match self.locale {
                        Locale::ZhCn => {
                            "（已保存 DeepSeek 密钥但未开启「启用 DeepSeek 网页抓取」开关，当前使用了内置抓取）"
                        }
                        Locale::En => {
                            " (DeepSeek API key is saved, but \"Enable DeepSeek web fetch\" is off; used built-in fetch)"
                        }
                    }),
                },
                (false, None) => DeepSeekRoute::Skip {
                    reason: "disabled_without_key",
                    hint: None,
                },
            }
        };

        match route {
            DeepSeekRoute::Use { base_url, api_key } => {
                let page = self
                    .transport
                    .fetch_deepseek(&base_url, &api_key, target_url)
                    .map_err(classify_fetch_failure)?;
                self.prepare_deepseek_payload(target_url, page)
            }
            DeepSeekRoute::Skip { reason, hint } => {
                let page_res = self
                    .transport
                    .fetch(
                        target_url,
                        PAGE_ACCEPT,
                        MAX_HTML_BYTES,
                        PAGE_REQUEST_TIMEOUT,
                    )
                    .map_err(|err| {
                        classify_fetch_failure(annotate_builtin_fetch_error(err, reason, hint))
                    })?;

                self.prepare_webpage_payload(item, target_url, page_res)
            }
        }
    }

    fn prepare_deepseek_payload(
        &self,
        original_url: &str,
        page: DeepSeekFetchedPage,
    ) -> std::result::Result<PreparedWebpage, JobFailure> {
        let trimmed = page.content.trim();
        if trimmed.is_empty() {
            return Err(JobFailure::fatal(IwError::new(
                ErrorCode::HtmlNoText,
                "DeepSeek Web Tools returned empty content",
            )));
        }
        let (canonical_text, _) = clamp_text(trimmed, Vec::new());
        let snapshot_stored = self
            .objects
            .put_bytes(page.content.as_bytes())
            .map_err(JobFailure::transient)?;

        let image_candidates = extract_markdown_image_candidates(&page.content, original_url);
        let mut staged_assets = self.fetch_webpage_images(&image_candidates);
        staged_assets.push(StagedAsset {
            original_name: "snapshot.md".to_owned(),
            mime_type: "text/markdown".to_owned(),
            size_bytes: snapshot_stored.size_bytes(),
            sha256: snapshot_stored.sha256().to_owned(),
            object_key: snapshot_stored.key().to_owned(),
        });

        Ok(PreparedWebpage {
            final_url: original_url.to_owned(),
            fetched_title: page.title,
            meta_description: None,
            canonical_text,
            staged_assets,
        })
    }

    fn prepare_webpage_payload(
        &self,
        item: &Item,
        original_url: &str,
        page_res: FetchedResource,
    ) -> std::result::Result<PreparedWebpage, JobFailure> {
        let mime = page_res
            .content_type
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();

        if is_direct_raster_mime(&mime) {
            let Some((canonical_mime, ext, _w, _h)) = inspect_raster_image(&page_res.body, 1)
            else {
                return Err(JobFailure::fatal(IwError::new(
                    ErrorCode::InvalidHtml,
                    "direct image URL did not decode as a supported raster image",
                )));
            };
            let stored = self
                .objects
                .put_bytes(&page_res.body)
                .map_err(JobFailure::transient)?;
            let name = derive_url_filename(&page_res.final_url, "image", ext);
            let default_url_title = url_title(original_url);
            let canonical_text = match self.locale {
                Locale::ZhCn => format!(
                    "# {}\n\n来自网页链接的图像资源：{}",
                    if item.title() == default_url_title {
                        name.as_str()
                    } else {
                        item.title()
                    },
                    page_res.final_url
                ),
                Locale::En => format!(
                    "# {}\n\nImage resource from webpage link: {}",
                    if item.title() == default_url_title {
                        name.as_str()
                    } else {
                        item.title()
                    },
                    page_res.final_url
                ),
            };
            return Ok(PreparedWebpage {
                final_url: page_res.final_url,
                fetched_title: None,
                meta_description: None,
                canonical_text,
                staged_assets: vec![StagedAsset {
                    original_name: name,
                    mime_type: canonical_mime.to_owned(),
                    size_bytes: stored.size_bytes(),
                    sha256: stored.sha256().to_owned(),
                    object_key: stored.key().to_owned(),
                }],
            });
        }

        if mime == "text/plain" || mime == "text/markdown" || mime == "text/x-markdown" {
            let text = match decode_utf8_text(&page_res.body) {
                Ok((text, _)) => text,
                Err(_) => String::from_utf8_lossy(&page_res.body).into_owned(),
            };
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return Err(JobFailure::fatal(IwError::new(
                    ErrorCode::HtmlNoText,
                    "webpage text response is empty",
                )));
            }
            let (clamped, _) = clamp_text(trimmed, Vec::new());
            let stored = self
                .objects
                .put_bytes(&page_res.body)
                .map_err(JobFailure::transient)?;
            let ext = if mime.contains("markdown") {
                "md"
            } else {
                "txt"
            };
            let name = derive_url_filename(&page_res.final_url, "page", ext);
            return Ok(PreparedWebpage {
                final_url: page_res.final_url,
                fetched_title: None,
                meta_description: None,
                canonical_text: clamped,
                staged_assets: vec![StagedAsset {
                    original_name: name,
                    mime_type: mime,
                    size_bytes: stored.size_bytes(),
                    sha256: stored.sha256().to_owned(),
                    object_key: stored.key().to_owned(),
                }],
            });
        }

        if !mime.is_empty() && mime != "text/html" && mime != "application/xhtml+xml" {
            if mime.starts_with("text/") {
                let (decoded, _) = decode_utf8_text(&page_res.body).unwrap_or_else(|_| {
                    (String::from_utf8_lossy(&page_res.body).into_owned(), false)
                });
                let trimmed = decoded.trim();
                if trimmed.is_empty() {
                    return Err(JobFailure::fatal(IwError::new(
                        ErrorCode::HtmlNoText,
                        "webpage contains no readable text",
                    )));
                }
                let (clamped, _) = clamp_text(trimmed, Vec::new());
                let stored = self
                    .objects
                    .put_bytes(&page_res.body)
                    .map_err(JobFailure::transient)?;
                return Ok(PreparedWebpage {
                    final_url: page_res.final_url,
                    fetched_title: None,
                    meta_description: None,
                    canonical_text: clamped,
                    staged_assets: vec![StagedAsset {
                        original_name: "page.txt".to_owned(),
                        mime_type: mime,
                        size_bytes: stored.size_bytes(),
                        sha256: stored.sha256().to_owned(),
                        object_key: stored.key().to_owned(),
                    }],
                });
            }
            return Err(JobFailure::fatal(
                IwError::new(
                    ErrorCode::InvalidHtml,
                    "URL response MIME type is not supported as a webpage",
                )
                .with_detail("mime_type", mime),
            ));
        }

        let extracted =
            extract_webpage(&page_res.body, &page_res.final_url).map_err(JobFailure::fatal)?;
        let snapshot_stored = self
            .objects
            .put_bytes(&page_res.body)
            .map_err(JobFailure::transient)?;

        let mut staged_assets = self.fetch_webpage_images(&extracted.images);
        staged_assets.push(StagedAsset {
            original_name: "snapshot.html".to_owned(),
            mime_type: "text/html".to_owned(),
            size_bytes: snapshot_stored.size_bytes(),
            sha256: snapshot_stored.sha256().to_owned(),
            object_key: snapshot_stored.key().to_owned(),
        });

        Ok(PreparedWebpage {
            final_url: page_res.final_url,
            fetched_title: extracted.title,
            meta_description: extracted.description,
            canonical_text: extracted.markdown,
            staged_assets,
        })
    }

    /// Best-effort download and object-store archival of extracted candidate images.
    fn fetch_webpage_images(
        &self,
        candidates: &[inflow_parsing::webpage::ExtractedWebpageImage],
    ) -> Vec<StagedAsset> {
        let mut archived = Vec::new();
        let mut seen_sha256 = HashSet::new();
        let mut total_bytes = 0usize;
        let started = Instant::now();

        for (idx, candidate) in candidates.iter().enumerate() {
            if archived.len() >= MAX_SAVED_IMAGES || total_bytes >= MAX_TOTAL_IMAGE_BYTES {
                break;
            }
            let elapsed = started.elapsed();
            if elapsed >= IMAGE_TOTAL_BUDGET {
                break;
            }
            let remaining = IMAGE_TOTAL_BUDGET.saturating_sub(elapsed);
            let timeout = IMAGE_REQUEST_TIMEOUT.min(remaining);
            if timeout.is_zero() {
                break;
            }

            let Ok(res) =
                self.transport
                    .fetch(&candidate.url, IMAGE_ACCEPT, MAX_IMAGE_BYTES, timeout)
            else {
                continue;
            };
            if res.body.is_empty()
                || total_bytes.saturating_add(res.body.len()) > MAX_TOTAL_IMAGE_BYTES
            {
                continue;
            }
            let Some((mime_type, ext, _w, _h)) =
                inspect_raster_image(&res.body, MIN_IMAGE_DIMENSION)
            else {
                continue;
            };
            let Ok(stored) = self.objects.put_bytes(&res.body) else {
                continue;
            };
            if !seen_sha256.insert(stored.sha256().to_owned()) {
                continue;
            }
            total_bytes = total_bytes.saturating_add(res.body.len());
            let original_name = normalize_image_filename(&candidate.filename, idx + 1, ext);
            archived.push(StagedAsset {
                original_name,
                mime_type: mime_type.to_owned(),
                size_bytes: stored.size_bytes(),
                sha256: stored.sha256().to_owned(),
                object_key: stored.key().to_owned(),
            });
        }
        archived
    }

    #[allow(clippy::too_many_arguments)]
    fn commit(
        &self,
        job: &Job,
        original_url: &str,
        expected_revision: u32,
        target_revision: u32,
        force_refetch: bool,
        subscription_mode: Option<SubscriptionAutoPipelineMode>,
        prepared: PreparedWebpage,
    ) -> JobResult {
        let enqueue_pipeline = subscription_mode != Some(SubscriptionAutoPipelineMode::LocalOnly);
        let item_id = job.item_id().expect("validated item_id");
        let content_hash = hex_digest(&Sha256::digest(prepared.canonical_text.as_bytes()));
        let created_at = utc_now();
        let default_url_title = url_title(original_url);

        let outcome = self
            .db
            .write(|transaction| {
                let Some(current) = repository::get(transaction, job.id())? else {
                    return Ok(CommitOutcome::JobNotRunning);
                };
                if current.status() != JobStatus::Running {
                    return Ok(CommitOutcome::JobNotRunning);
                }
                let Some(stored_item) = repositories::get_item(transaction, item_id, false)? else {
                    return Ok(CommitOutcome::ItemMissing);
                };
                if stored_item.current_revision() != expected_revision {
                    return Ok(CommitOutcome::RevisionChanged);
                }
                let existing = repositories::documents_for_item(transaction, item_id)?;
                let has_doc_for_expected = existing
                    .iter()
                    .any(|doc| doc.revision() == expected_revision);
                if has_doc_for_expected && target_revision == expected_revision {
                    enqueue_derived_for_webpage_in(
                        transaction,
                        item_id,
                        target_revision,
                        force_refetch,
                        enqueue_pipeline,
                        created_at,
                    )?;
                    return Ok(CommitOutcome::AlreadyPresent);
                }
                if !has_doc_for_expected && target_revision > expected_revision {
                    return Ok(CommitOutcome::RevisionChanged);
                }

                let is_resync = has_doc_for_expected || !existing.is_empty();
                let next_title = if stored_item.title() == default_url_title {
                    prepared
                        .fetched_title
                        .as_deref()
                        .and_then(|title| normalize_title(title).ok())
                        .unwrap_or_else(|| stored_item.title().to_owned())
                } else {
                    stored_item.title().to_owned()
                };
                let next_summary = stored_item
                    .summary()
                    .map(str::to_owned)
                    .or_else(|| prepared.meta_description.clone());

                let classification = classify_item(
                    Some(&next_title),
                    stored_item.primary_type(),
                    "text/html",
                    None,
                    Some(&prepared.canonical_text),
                    Some(SourceKind::Url),
                );
                let next_category = if is_resync && stored_item.category().is_some() {
                    stored_item.category()
                } else {
                    Some(classification.category)
                };
                let next_tags: Vec<String> = if is_resync && !stored_item.tags().is_empty() {
                    stored_item.tags().to_vec()
                } else {
                    classification.tags
                };

                let updated_item = Item::from_parts(
                    stored_item.id(),
                    &next_title,
                    stored_item.primary_type(),
                    stored_item.security_level(),
                    stored_item.cloud_policy(),
                    target_revision,
                    stored_item.created_at(),
                    created_at,
                    next_summary.as_deref(),
                    stored_item.deleted_at(),
                    next_category,
                    &next_tags,
                    Some(ItemFormat::Html.as_str()),
                )?;
                repositories::update_item(transaction, &updated_item)?;
                repositories::update_item_classification(
                    transaction,
                    item_id,
                    next_category,
                    &next_tags,
                    Some(ItemFormat::Html.as_str()),
                )?;

                if target_revision > expected_revision {
                    let mut details = JsonMap::new();
                    details.insert(
                        "parser_id".to_owned(),
                        Value::String(WEBPAGE_PARSER_ID.to_owned()),
                    );
                    details.insert(
                        "parser_version".to_owned(),
                        Value::String(WEBPAGE_PARSER_VERSION.to_owned()),
                    );
                    details.insert(
                        "content_hash".to_owned(),
                        Value::String(content_hash.clone()),
                    );
                    let mut patch = JsonMap::new();
                    let (operation, actor) = if subscription_mode.is_some() {
                        ("subscription_full_fetch", ActorKind::System)
                    } else {
                        ("reanalyze_fetch_webpage", ActorKind::User)
                    };
                    patch.insert("operation".to_owned(), Value::String(operation.to_owned()));
                    patch.insert("details".to_owned(), Value::Object(details));
                    let rev = Revision::from_parts(
                        RevisionId::new_v7(),
                        item_id,
                        target_revision,
                        patch,
                        actor,
                        created_at,
                    )?;
                    repositories::add_revision(transaction, &rev)?;
                }

                if is_resync || !repositories::assets_for_item(transaction, item_id)?.is_empty() {
                    repositories::delete_assets_for_item(transaction, item_id)?;
                }
                for (idx, staged) in prepared.staged_assets.iter().enumerate() {
                    // Stagger microsecond timestamps monotonically so `ORDER BY created_at ASC`
                    // preserves exact capture order (cover image first, snapshot.html last).
                    let offset = i64::try_from(idx).unwrap_or(0);
                    let asset_ts = created_at + ChronoDuration::microseconds(offset);
                    let asset = Asset::from_parts(
                        AssetId::new_v7(),
                        item_id,
                        StorageMode::Managed,
                        &staged.original_name,
                        &staged.mime_type,
                        staged.size_bytes,
                        &staged.sha256,
                        asset_ts,
                        Some(&staged.object_key),
                    )?;
                    repositories::add_asset(transaction, &asset)?;
                }

                let document = Document::from_parts(
                    DocumentId::new_v7(),
                    item_id,
                    target_revision,
                    &prepared.canonical_text,
                    WEBPAGE_PARSER_ID,
                    WEBPAGE_PARSER_VERSION,
                    &content_hash,
                    created_at,
                    Some(&prepared.final_url),
                )?;
                repositories::add_document(transaction, &document, &next_title)?;
                let generation = index::active_generation(transaction)?;
                if generation < 1 {
                    return Err(IwError::internal(
                        "no ready index generation is available for webpage chunks",
                    ));
                }
                index::index_document_in_transaction(
                    transaction,
                    &self.chunker,
                    &document,
                    generation,
                )?;

                let force_reanalyze_same_rev =
                    force_refetch && target_revision == expected_revision;
                enqueue_derived_for_webpage_in(
                    transaction,
                    item_id,
                    target_revision,
                    force_reanalyze_same_rev,
                    enqueue_pipeline,
                    created_at,
                )?;
                Ok(CommitOutcome::Written)
            })
            .map_err(classify_commit_failure)?;

        match outcome {
            CommitOutcome::Written
            | CommitOutcome::AlreadyPresent
            | CommitOutcome::JobNotRunning => Ok(()),
            CommitOutcome::ItemMissing => Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
            )),
            CommitOutcome::RevisionChanged => Err(JobFailure::fatal(revision_conflict(
                item_id,
                expected_revision,
            ))),
        }
    }

    fn ensure_derived_jobs(&self, job: &Job, item_id: ItemId, expected_revision: u32) -> JobResult {
        self.ensure_derived_jobs_for_mode(job, item_id, expected_revision, None)
    }

    fn ensure_derived_jobs_for_mode(
        &self,
        job: &Job,
        item_id: ItemId,
        expected_revision: u32,
        subscription_mode: Option<SubscriptionAutoPipelineMode>,
    ) -> JobResult {
        let now = utc_now();
        let enqueue_pipeline = subscription_mode != Some(SubscriptionAutoPipelineMode::LocalOnly);
        let outcome = self
            .db
            .write(|transaction| {
                let Some(current) = repository::get(transaction, job.id())? else {
                    return Ok(CommitOutcome::JobNotRunning);
                };
                if current.status() != JobStatus::Running {
                    return Ok(CommitOutcome::JobNotRunning);
                }
                let Some(stored_item) = repositories::get_item(transaction, item_id, false)? else {
                    return Ok(CommitOutcome::ItemMissing);
                };
                if stored_item.current_revision() != expected_revision {
                    return Ok(CommitOutcome::RevisionChanged);
                }
                enqueue_derived_for_webpage_in(
                    transaction,
                    item_id,
                    expected_revision,
                    false,
                    enqueue_pipeline,
                    now,
                )?;
                Ok(CommitOutcome::AlreadyPresent)
            })
            .map_err(classify_commit_failure)?;
        match outcome {
            CommitOutcome::Written
            | CommitOutcome::AlreadyPresent
            | CommitOutcome::JobNotRunning => Ok(()),
            CommitOutcome::ItemMissing => Err(JobFailure::fatal(
                IwError::item_not_found(item_id).with_detail("reason", "item_deleted"),
            )),
            CommitOutcome::RevisionChanged => Err(JobFailure::fatal(revision_conflict(
                item_id,
                expected_revision,
            ))),
        }
    }
}

impl JobHandler for FetchWebpageHandler {
    fn job_type(&self) -> JobType {
        JobType::FetchWebpage
    }

    fn execute(&self, job: &Job, _queue: &JobQueue) -> JobResult {
        if job.job_type() != JobType::FetchWebpage {
            return Err(JobFailure::fatal(
                IwError::unsupported_operation(format!(
                    "the webpage handler only executes fetch_webpage jobs, not '{}'",
                    job.job_type()
                ))
                .with_detail("job_type", job.job_type().as_str()),
            ));
        }
        self.execute_fetch(job)
    }
}

impl IwCore {
    /// Resolve and re-validate the canonical HTTP(S) URL of a captured item.
    ///
    /// Rejects non-UUID IDs, missing/soft-deleted items, items without a
    /// `SourceKind::Url` source, and malformed or non-HTTP(S) URLs.
    pub fn resolve_item_url(&self, raw_item_id: &str) -> Result<String> {
        let item_id = ItemId::parse(raw_item_id, "item_id")?;
        let url = self.db_handle().snapshot(|conn| {
            let Some(_item) = repositories::get_item(conn, item_id, false)? else {
                return Err(IwError::item_not_found(item_id));
            };
            let sources = repositories::sources_for_item(conn, item_id)?;
            let Some(url_source) = sources.into_iter().find(|s| s.kind() == SourceKind::Url) else {
                return Err(
                    IwError::new(ErrorCode::InvalidUrl, "item has no web URL source")
                        .with_detail("item_id", item_id.to_string()),
                );
            };
            Ok(url_source.uri().to_owned())
        })?;
        normalize_http_url(&url)
    }
}

struct StagedAsset {
    original_name: String,
    mime_type: String,
    size_bytes: u64,
    sha256: String,
    object_key: String,
}

struct PreparedWebpage {
    final_url: String,
    fetched_title: Option<String>,
    meta_description: Option<String>,
    canonical_text: String,
    staged_assets: Vec<StagedAsset>,
}

enum CommitOutcome {
    Written,
    AlreadyPresent,
    JobNotRunning,
    ItemMissing,
    RevisionChanged,
}

fn enqueue_derived_for_webpage_in(
    tx: &inflow_storage::vectors::WriteTransaction<'_>,
    item_id: ItemId,
    revision: u32,
    force_unique_keys: bool,
    enqueue_pipeline: bool,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    if !force_unique_keys {
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::EmbedDocument,
            limits::DERIVED_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            None,
            now,
        )?;
        if enqueue_pipeline {
            JobQueue::enqueue_in(
                tx,
                item_id,
                JobType::ProcessPipeline,
                limits::PIPELINE_JOB_PRIORITY,
                limits::DEFAULT_MAX_ATTEMPTS,
                None,
                now,
            )?;
        }
        return Ok(());
    }

    let has_active = |job_type: JobType| -> Result<bool> {
        let jobs = repository::list(
            tx,
            &JobListQuery {
                status: None,
                item_id: Some(item_id),
                job_type: Some(job_type),
                subject_type: None,
                limit: 20,
                offset: 0,
            },
        )?;
        Ok(jobs.into_iter().any(|job| {
            matches!(
                job.status(),
                JobStatus::Queued | JobStatus::Running | JobStatus::RetryWait
            )
        }))
    };

    if !has_active(JobType::EmbedDocument)? {
        let embed_key = format!(
            "embed_document:reanalyze:{item_id}:r{revision}:{}",
            uuid::Uuid::now_v7()
        );
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::EmbedDocument,
            limits::DERIVED_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&embed_key),
            now,
        )?;
    }
    if enqueue_pipeline && !has_active(JobType::ProcessPipeline)? {
        let pipeline_key = format!(
            "process_pipeline:reanalyze:{item_id}:r{revision}:{}",
            uuid::Uuid::now_v7()
        );
        JobQueue::enqueue_in(
            tx,
            item_id,
            JobType::ProcessPipeline,
            limits::PIPELINE_JOB_PRIORITY,
            limits::DEFAULT_MAX_ATTEMPTS,
            Some(&pipeline_key),
            now,
        )?;
    }
    Ok(())
}

fn is_direct_raster_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/jpg" | "image/webp" | "image/gif" | "image/bmp"
    )
}

pub(crate) fn normalize_image_filename(
    raw_name: &str,
    index: usize,
    canonical_ext: &str,
) -> String {
    let base = raw_name
        .rsplit_once('.')
        .map_or(raw_name, |(stem, _)| stem)
        .trim_matches('.');
    let clean: String = base
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_'))
        .take(64)
        .collect();
    if clean.is_empty() {
        format!("image-{index}.{canonical_ext}")
    } else {
        format!("{clean}.{canonical_ext}")
    }
}

pub(crate) fn derive_url_filename(url: &str, fallback_stem: &str, canonical_ext: &str) -> String {
    let path = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let segment = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("");
    normalize_image_filename(segment, 1, canonical_ext)
        .strip_prefix("image-1.")
        .map_or_else(
            || normalize_image_filename(segment, 1, canonical_ext),
            |_| format!("{fallback_stem}.{canonical_ext}"),
        )
}

fn classify_fetch_failure(error: IwError) -> JobFailure {
    match error.code() {
        ErrorCode::StorageError | ErrorCode::InternalError => JobFailure::transient(error),
        ErrorCode::ModelHttpError => {
            let transient_reason = error.details().get("reason").and_then(Value::as_str);
            if transient_reason == Some("network_or_timeout") {
                return JobFailure::transient(error);
            }
            if let Some(status) = error.details().get("status").and_then(Value::as_u64) {
                if status == 408 || status == 429 || (500..=599).contains(&status) {
                    return JobFailure::transient(error);
                }
            }
            JobFailure::fatal(error)
        }
        _ => JobFailure::fatal(error),
    }
}

fn classify_commit_failure(error: IwError) -> JobFailure {
    match error.code() {
        ErrorCode::StorageError | ErrorCode::InternalError => JobFailure::transient(error),
        _ => JobFailure::fatal(error),
    }
}

fn revision_conflict(item_id: ItemId, expected_revision: u32) -> IwError {
    IwError::new(
        ErrorCode::RevisionConflict,
        "item changed while fetching webpage",
    )
    .with_detail("item_id", item_id.to_string())
    .with_detail("expected_revision", expected_revision)
}

fn hex_digest(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

/// Synchronize extracted HTTP(S) child webpages for one parent note item.
///
/// Secret items are kept strictly offline: existing links are cleared and no
/// child webpages or `fetch_webpage` jobs are ever created for them. Non-secret
/// notes reuse any active non-secret `webpage` item with a matching normalized
/// URL and security level, or create + enqueue `fetch_webpage` for new ones.
/// Returns the hydrated summaries in display order plus whether any new fetch
/// job was enqueued.
pub(crate) fn sync_text_links_for_item(
    db: &Db,
    parent_item_id: ItemId,
    text: &str,
    parent_security_level: SecurityLevel,
    parent_cloud_policy: CloudPolicy,
    parent_has_secret: bool,
) -> Result<(Vec<LinkedWebpageSummary>, bool)> {
    if parent_has_secret || parent_security_level == SecurityLevel::Secret {
        db.write(|tx| repositories::replace_item_links(tx, parent_item_id, &[], utc_now()))?;
        return Ok((Vec::new(), false));
    }

    let extracted = extract_text_links(text);
    if extracted.urls.is_empty() {
        db.write(|tx| repositories::replace_item_links(tx, parent_item_id, &[], utc_now()))?;
        return Ok((Vec::new(), false));
    }

    let effective_policy = if parent_security_level == SecurityLevel::Private {
        inflow_domain::enums::CloudPolicy::LocalOnly
    } else {
        parent_cloud_policy
    };

    let enqueued_fetch = db.write(|tx| {
        let now = utc_now();
        let mut pairs: Vec<(ItemId, String)> = Vec::with_capacity(extracted.urls.len());
        let mut seen_children = HashSet::with_capacity(extracted.urls.len());
        let mut enqueued_any = false;

        for url in &extracted.urls {
            let existing =
                repositories::find_active_webpage_by_url(tx, url, parent_security_level)?;
            let reusable_id = match existing {
                Some(item) if item.id() != parent_item_id => {
                    if vault::items_with_secret(tx, &[item.id()])?.is_empty() {
                        Some(item.id())
                    } else {
                        None
                    }
                }
                _ => None,
            };

            let child_id = if let Some(id) = reusable_id {
                id
            } else {
                let id = ItemId::new_v7();
                let title = url_title(url);
                let classification = classify_item(
                    Some(&title),
                    inflow_domain::enums::ItemType::Webpage,
                    "",
                    None,
                    None,
                    Some(SourceKind::Url),
                );
                let child_item = Item::from_parts(
                    id,
                    &title,
                    inflow_domain::enums::ItemType::Webpage,
                    parent_security_level,
                    effective_policy,
                    1,
                    now,
                    now,
                    None,
                    None,
                    Some(classification.category),
                    &classification.tags,
                    classification.format.map(|format| format.as_str()),
                )?;
                let mut metadata = JsonMap::new();
                metadata.insert(
                    "linkedFromItemId".to_owned(),
                    Value::String(parent_item_id.to_string()),
                );
                let source = Source::from_parts(
                    SourceId::new_v7(),
                    id,
                    SourceKind::Url,
                    url,
                    now,
                    None,
                    metadata,
                )?;
                let revision = Revision::from_parts(
                    RevisionId::new_v7(),
                    id,
                    1,
                    capture_url_patch(url, &title),
                    ActorKind::User,
                    now,
                )?;
                repositories::insert_item(tx, &child_item)?;
                repositories::add_source(tx, &source)?;
                repositories::add_revision(tx, &revision)?;
                JobQueue::enqueue_in(
                    tx,
                    id,
                    JobType::FetchWebpage,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    None,
                    now,
                )?;
                enqueued_any = true;
                id
            };

            if seen_children.insert(child_id) {
                pairs.push((child_id, url.clone()));
            }
        }

        let borrowed: Vec<(ItemId, &str)> = pairs
            .iter()
            .map(|(child_id, url)| (*child_id, url.as_str()))
            .collect();
        repositories::replace_item_links(tx, parent_item_id, &borrowed, now)?;
        Ok(enqueued_any)
    })?;

    let mut map = db.snapshot(|conn| hydrate_linked_webpages_map(conn, &[parent_item_id]))?;
    Ok((
        map.remove(&parent_item_id).unwrap_or_default(),
        enqueued_fetch,
    ))
}

/// Batch hydrate non-deleted, non-secret child webpages keyed by parent `ItemId`.
pub(crate) fn hydrate_linked_webpages_map(
    conn: &Connection,
    parent_ids: &[ItemId],
) -> Result<HashMap<ItemId, Vec<LinkedWebpageSummary>>> {
    if parent_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let links_by_parent = repositories::item_links_for_parents(conn, parent_ids)?;
    if links_by_parent.is_empty() {
        return Ok(HashMap::new());
    }

    let mut child_ids = Vec::new();
    let mut seen_ids = HashSet::new();
    for rows in links_by_parent.values() {
        for row in rows {
            if seen_ids.insert(row.child_item_id) {
                child_ids.push(row.child_item_id);
            }
        }
    }
    if child_ids.is_empty() {
        return Ok(HashMap::new());
    }

    let (items, latest_docs) = repositories::items_with_documents(conn, &child_ids, false)?;
    let active_child_ids: Vec<ItemId> = items.iter().map(Item::id).collect();
    let assets_map = repositories::assets_for_items(conn, &active_child_ids)?;
    let secret_ids = vault::items_with_secret(conn, &active_child_ids)?;
    let item_by_id: HashMap<ItemId, Item> = items
        .into_iter()
        .filter(|item| {
            item.security_level() != SecurityLevel::Secret && !secret_ids.contains(&item.id())
        })
        .map(|item| (item.id(), item))
        .collect();

    let mut hydrated = HashMap::with_capacity(links_by_parent.len());
    for (parent_id, rows) in links_by_parent {
        let mut summaries = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(child) = item_by_id.get(&row.child_item_id) else {
                continue;
            };
            let assets = assets_map
                .get(&row.child_item_id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            summaries.push(LinkedWebpageSummary {
                item_id: row.child_item_id.to_string(),
                url: row.url,
                title: child.title().to_owned(),
                summary: child.summary().map(str::to_owned),
                fetched: latest_docs.contains_key(&row.child_item_id),
                asset_preview: best_asset_preview_for_item(child.primary_type(), assets),
            });
        }
        if !summaries.is_empty() {
            hydrated.insert(parent_id, summaries);
        }
    }
    Ok(hydrated)
}

/// Attach `linked_webpages` onto non-secret `LibraryItem`s from a single snapshot.
pub(crate) fn apply_linked_webpages(conn: &Connection, items: &mut [LibraryItem]) -> Result<()> {
    let eligible_ids: Vec<ItemId> = items
        .iter()
        .filter(|item| !item.has_secret && item.security_level != SecurityLevel::Secret)
        .filter_map(|item| ItemId::parse(&item.id, "item_id").ok())
        .collect();
    if eligible_ids.is_empty() {
        return Ok(());
    }
    let mut linked_map = hydrate_linked_webpages_map(conn, &eligible_ids)?;
    if linked_map.is_empty() {
        return Ok(());
    }
    for item in items.iter_mut() {
        if item.has_secret || item.security_level == SecurityLevel::Secret {
            item.linked_webpages = None;
            continue;
        }
        if let Ok(id) = ItemId::parse(&item.id, "item_id") {
            item.linked_webpages = linked_map.remove(&id).filter(|list| !list.is_empty());
        }
    }
    Ok(())
}

enum DeepSeekRoute {
    Use {
        base_url: String,
        api_key: String,
    },
    Skip {
        reason: &'static str,
        hint: Option<&'static str>,
    },
}

fn annotate_builtin_fetch_error(
    err: IwError,
    reason: &'static str,
    hint: Option<&'static str>,
) -> IwError {
    if err.code() != ErrorCode::ModelHttpError {
        return err;
    }
    let (code, mut message, details) = err.into_parts();
    if let Some(suffix) = hint {
        if !message.contains(suffix) {
            message.push_str(suffix);
        }
    }
    let mut rebuilt = IwError::new(code, message)
        .with_detail("fetch_mode", "builtin")
        .with_detail("deepseek_skip_reason", reason);
    for (key, value) in details {
        rebuilt = rebuilt.with_detail(key, value);
    }
    rebuilt
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredWebToolsSettings {
    version: u32,
    enabled: bool,
    deepseek_base_url: String,
}

impl Default for StoredWebToolsSettings {
    fn default() -> Self {
        Self {
            version: WEB_TOOLS_SETTINGS_VERSION,
            enabled: true,
            deepseek_base_url: DEFAULT_DEEPSEEK_BASE_URL.to_owned(),
        }
    }
}

/// Normalize and validate the DeepSeek Web Tools API base URL.
///
/// Empty input defaults to [`DEFAULT_DEEPSEEK_BASE_URL`]. Embedded credentials,
/// control bytes, query strings and fragments are rejected; `http://` is only
/// permitted when `allow_private_ips` is true (loopback test servers).
pub fn normalize_deepseek_base_url(raw: &str, allow_private_ips: bool) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(DEFAULT_DEEPSEEK_BASE_URL.to_owned());
    }
    if trimmed.contains(['\0', '\r', '\n']) {
        return Err(IwError::validation(
            "deepseek_base_url",
            "deepseek_base_url contains invalid control characters",
        ));
    }
    if trimmed.chars().count() > MAX_DEEPSEEK_BASE_URL_CHARS {
        return Err(IwError::validation(
            "deepseek_base_url",
            format!("deepseek_base_url must be at most {MAX_DEEPSEEK_BASE_URL_CHARS} characters"),
        ));
    }
    let parsed = reqwest::Url::parse(trimmed).map_err(|_| {
        IwError::validation("deepseek_base_url", "deepseek_base_url must be a valid URL")
    })?;
    let scheme = parsed.scheme();
    let scheme_ok = if allow_private_ips {
        matches!(scheme, "https" | "http")
    } else {
        scheme == "https"
    };
    if !scheme_ok {
        return Err(IwError::validation(
            "deepseek_base_url",
            "deepseek_base_url must use https://",
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(IwError::validation(
            "deepseek_base_url",
            "deepseek_base_url must not contain embedded credentials",
        ));
    }
    if parsed.host_str().is_none() {
        return Err(IwError::validation(
            "deepseek_base_url",
            "deepseek_base_url must contain a host",
        ));
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(IwError::validation(
            "deepseek_base_url",
            "deepseek_base_url must not contain query or fragment components",
        ));
    }
    let normalized = parsed.as_str().trim_end_matches('/').to_owned();
    let policy = if allow_private_ips {
        FetchNetworkPolicy::AllowPrivateNoMetadata
    } else {
        FetchNetworkPolicy::PublicOnly
    };
    validate_fetch_target_lexical(&normalized, policy)
        .map_err(|err| IwError::validation("deepseek_base_url", err.message().to_owned()))?;
    Ok(normalized)
}

/// Resolve the full DeepSeek Web Tools `fetch` endpoint URL from `base_url`.
pub fn deepseek_fetch_endpoint(base_url: &str, allow_private_ips: bool) -> Result<String> {
    let base = normalize_deepseek_base_url(base_url, allow_private_ips)?;
    if base.ends_with("/v1/tools/fetch") {
        return Ok(base);
    }
    if base.ends_with("/v1") {
        return Ok(format!("{base}/tools/fetch"));
    }
    Ok(format!("{base}/v1/tools/fetch"))
}

fn load_stored_web_tools_settings(db: &Db) -> Result<StoredWebToolsSettings> {
    db.snapshot(|conn| {
        let Some(raw) = storage_db::read_metadata(conn, WEB_TOOLS_SETTINGS_KEY)? else {
            return Ok(StoredWebToolsSettings::default());
        };
        let Ok(stored) = serde_json::from_str::<StoredWebToolsSettings>(&raw) else {
            return Ok(StoredWebToolsSettings::default());
        };
        if stored.version != WEB_TOOLS_SETTINGS_VERSION {
            return Ok(StoredWebToolsSettings::default());
        }
        Ok(StoredWebToolsSettings {
            version: WEB_TOOLS_SETTINGS_VERSION,
            enabled: stored.enabled,
            deepseek_base_url: normalize_deepseek_base_url(&stored.deepseek_base_url, true)
                .unwrap_or_else(|_| DEFAULT_DEEPSEEK_BASE_URL.to_owned()),
        })
    })
}

/// Load persisted DeepSeek Web Tools settings plus key configuration boolean.
pub(crate) fn load_web_tools_settings(db: &Db, secrets: &SecretFile) -> Result<WebToolsSettings> {
    let stored = load_stored_web_tools_settings(db)?;
    let api_key_configured = secrets.deepseek_web_tools_api_key_configured()?;
    Ok(WebToolsSettings {
        enabled: stored.enabled,
        deepseek_base_url: stored.deepseek_base_url,
        api_key_configured,
    })
}

/// Validate, update and return persisted DeepSeek Web Tools settings.
pub(crate) fn update_web_tools_settings(
    db: &Db,
    secrets: &SecretFile,
    input: &UpdateWebToolsSettingsInput,
    allow_private_ips: bool,
) -> Result<WebToolsSettings> {
    let clear = input.clear_api_key.unwrap_or(false);
    if clear && input.api_key.is_some() {
        return Err(IwError::validation(
            "api_key",
            "api_key and clear_api_key cannot be used together",
        ));
    }
    if let Some(key) = input.api_key.as_deref() {
        validate_api_key(key)?;
    }

    let mut next = load_stored_web_tools_settings(db)?;
    if let Some(enabled) = input.enabled {
        next.enabled = enabled;
    } else if input.api_key.is_some() {
        next.enabled = true;
    }
    if let Some(raw_base) = input.deepseek_base_url.as_deref() {
        next.deepseek_base_url = normalize_deepseek_base_url(raw_base, allow_private_ips)?;
    }

    if clear {
        secrets.clear_deepseek_web_tools_api_key()?;
    } else if let Some(key) = input.api_key.as_deref() {
        secrets.write_deepseek_web_tools_api_key(key)?;
    }

    let serialized = serde_json::to_string(&next)
        .map_err(|_| IwError::internal("failed serializing web tools settings"))?;
    db.write(|tx| storage_db::write_metadata(tx, WEB_TOOLS_SETTINGS_KEY, &serialized))?;

    let api_key_configured = secrets.deepseek_web_tools_api_key_configured()?;
    Ok(WebToolsSettings {
        enabled: next.enabled,
        deepseek_base_url: next.deepseek_base_url,
        api_key_configured,
    })
}

/// Probe `POST <base_url>/v1/tools/fetch` using either a draft or saved API key.
pub(crate) fn test_web_tools_connection(
    db: &Db,
    secrets: &SecretFile,
    transport: &dyn WebpageTransport,
    input: &TestWebToolsInput,
) -> Result<TestWebToolsResult> {
    let allow_private = transport.allows_private_ips();
    let stored = load_stored_web_tools_settings(db)?;
    let base_url = match input.deepseek_base_url.as_deref() {
        Some(raw) => normalize_deepseek_base_url(raw, allow_private)?,
        None => stored.deepseek_base_url,
    };
    let endpoint = deepseek_fetch_endpoint(&base_url, allow_private)?;

    let api_key = match input.api_key.as_deref() {
        Some(draft) => {
            validate_api_key(draft)?;
            draft.to_owned()
        }
        None => secrets
            .read_deepseek_web_tools_api_key()?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                IwError::validation("api_key", "DeepSeek Web Tools API key is not configured")
            })?,
    };

    let raw_target = input
        .test_url
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DEFAULT_DEEPSEEK_TEST_URL);
    let tested_url = inflow_parsing::webpage::normalize_loose_http_url(raw_target)?;
    validate_fetch_target(&tested_url, allow_private)?;

    let started = Instant::now();
    let page = transport.fetch_deepseek(&base_url, &api_key, &tested_url)?;
    let latency_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
    let content_chars = u32::try_from(page.content.chars().count()).unwrap_or(u32::MAX);

    Ok(TestWebToolsResult {
        ok: true,
        endpoint,
        tested_url,
        fetched_title: page.title,
        content_chars,
        latency_ms,
    })
}

/// Extract bounded HTTP(S) raster image candidates from Markdown (`![alt](url)`).
pub(crate) fn extract_markdown_image_candidates(
    markdown: &str,
    page_url: &str,
) -> Vec<ExtractedWebpageImage> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let bytes = markdown.as_bytes();
    let mut i = 0usize;

    while i + 4 < bytes.len() && out.len() < MAX_WEBPAGE_IMAGE_CANDIDATES {
        if bytes[i] == b'!' && bytes[i + 1] == b'[' {
            if let Some(alt_rel_end) = markdown[i + 2..].find(']') {
                let alt_end = i + 2 + alt_rel_end;
                let alt_slice = &markdown[i + 2..alt_end];
                if !alt_slice.contains('\n') && markdown.as_bytes().get(alt_end + 1) == Some(&b'(')
                {
                    let inner_start = alt_end + 2;
                    if let Some(paren_rel_end) = markdown[inner_start..].find(')') {
                        let inner_end = inner_start + paren_rel_end;
                        let inner = &markdown[inner_start..inner_end];
                        if !inner.contains('\n') {
                            let target_token = inner.trim();
                            let raw_url = if let Some(rest) = target_token.strip_prefix('<') {
                                rest.split('>').next().unwrap_or("")
                            } else {
                                target_token.split_whitespace().next().unwrap_or("")
                            };
                            if let Some(resolved) = resolve_http_url(page_url, raw_url) {
                                let clean_path = resolved
                                    .split(['?', '#'])
                                    .next()
                                    .unwrap_or("")
                                    .to_ascii_lowercase();
                                if !clean_path.ends_with(".svg")
                                    && !clean_path.ends_with(".ico")
                                    && seen.insert(resolved.clone())
                                {
                                    let filename = derive_url_filename(&resolved, "image", "jpg");
                                    let is_cover_hint = out.is_empty();
                                    out.push(ExtractedWebpageImage {
                                        url: resolved,
                                        alt: alt_slice.trim().to_owned(),
                                        filename,
                                        is_cover_hint,
                                    });
                                }
                            }
                            i = inner_end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        let ch_len = markdown[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deepseek_base_url_normalization_and_endpoint_building() {
        assert_eq!(
            normalize_deepseek_base_url("", false).expect("empty defaults"),
            DEFAULT_DEEPSEEK_BASE_URL
        );
        assert_eq!(
            deepseek_fetch_endpoint("https://api.deepseek.com/", false).expect("trailing slash"),
            "https://api.deepseek.com/v1/tools/fetch"
        );
        assert_eq!(
            deepseek_fetch_endpoint("https://api.deepseek.com/v1", false).expect("v1 suffix"),
            "https://api.deepseek.com/v1/tools/fetch"
        );
        assert_eq!(
            deepseek_fetch_endpoint("https://proxy.example.com/ds/v1/tools/fetch", false)
                .expect("full endpoint"),
            "https://proxy.example.com/ds/v1/tools/fetch"
        );

        assert!(normalize_deepseek_base_url("http://api.deepseek.com", false).is_err());
        assert!(normalize_deepseek_base_url("https://127.0.0.1:8080", false).is_err());
        assert!(normalize_deepseek_base_url("https://user:pass@api.deepseek.com", false).is_err());
        assert!(normalize_deepseek_base_url("https://api.deepseek.com?x=1", false).is_err());
        assert!(normalize_deepseek_base_url("http://127.0.0.1:8080/", true).is_ok());
    }

    #[test]
    fn markdown_image_candidate_extraction_resolves_dedups_and_skips_svg() {
        let md = "\
# Article\n\
![Hero Image](/assets/hero.png \"cover\")\n\
![Duplicate](https://example.com/assets/hero.png)\n\
![Icon](/favicon.svg)\n\
![Second](<https://cdn.example.com/photo.jpg?size=large>)\n\
";
        let images = extract_markdown_image_candidates(md, "https://example.com/posts/intro");
        assert_eq!(images.len(), 2);
        assert_eq!(images[0].url, "https://example.com/assets/hero.png");
        assert_eq!(images[0].alt, "Hero Image");
        assert!(images[0].is_cover_hint);
        assert_eq!(
            images[1].url,
            "https://cdn.example.com/photo.jpg?size=large"
        );
        assert!(!images[1].is_cover_hint);
    }

    #[test]
    fn production_ssrf_blocks_loopback_private_link_local_and_cgnat() {
        for blocked in [
            "http://localhost/admin",
            "https://sub.localhost/api",
            "http://printer.local/status",
            "http://127.0.0.1:8080/",
            "http://[::1]:9000/",
            "http://[::ffff:127.0.0.1]/",
            "http://10.0.0.5/secret",
            "http://172.16.4.1/secret",
            "http://192.168.1.1/",
            "http://169.254.169.254/latest/meta-data/",
            "http://100.64.0.1/",
        ] {
            let err = validate_fetch_target(blocked, false).expect_err("must block internal host");
            assert_eq!(err.code(), ErrorCode::SecurityViolation, "{blocked}");
        }
    }

    #[test]
    fn allowing_private_ips_permits_loopback_for_tests_only() {
        assert!(validate_fetch_target("http://127.0.0.1:8080/page", true).is_ok());
        assert!(validate_fetch_target("http://localhost:3000/page", true).is_ok());
        assert!(validate_fetch_target("http://192.168.1.10/feed.xml", true).is_ok());

        // AllowPrivateNoMetadata MUST still reject metadata/link-local/CGNAT/reserved ranges.
        for blocked in [
            "http://169.254.169.254/latest/meta-data/",
            "http://100.100.100.200/latest/meta-data/",
            "http://0.0.0.0/feed",
            "http://[fe80::1]/feed",
            "http://[fd00:ec2::254]/latest/meta-data/",
            "http://metadata.google.internal/computeMetadata/v1/",
        ] {
            let err = validate_fetch_target_with_policy(
                blocked,
                FetchNetworkPolicy::AllowPrivateNoMetadata,
            )
            .expect_err("must still reject metadata/reserved targets");
            assert_eq!(err.code(), ErrorCode::SecurityViolation, "{blocked}");
        }
    }
}
