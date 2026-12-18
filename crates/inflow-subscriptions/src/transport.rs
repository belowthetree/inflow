//! HTTP transport port and network safety policies injected into `inflow-subscriptions`
//! by the orchestration layer (`inflow-core`).

use std::fmt;
use std::time::Duration;

use inflow_domain::Result;
use serde::{Deserialize, Serialize};

/// Network target policy enforced on every HTTP(S) hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FetchNetworkPolicy {
    /// Default strict mode: reject localhost, loopback, RFC 1918 private,
    /// link-local, metadata, and reserved ranges on every hop with DNS pinning.
    #[default]
    PublicOnly,
    /// Opt-in mode exclusively for self-hosted private-network feed sources:
    /// allows loopback, RFC 1918 private, and non-metadata ULA ranges while still
    /// resolving & pinning DNS on EVERY redirect hop and unconditionally blocking
    /// link-local, cloud metadata, and reserved ranges.
    AllowPrivateNoMetadata,
}

/// Outbound HTTP(S) fetch request passed to [`SubscriptionHttpTransport`].
#[derive(Clone)]
pub struct HttpFetchRequest {
    pub url: String,
    pub accept: String,
    pub if_none_match: Option<String>,
    pub if_modified_since: Option<String>,
    /// Optional `(header_name, header_value)` sent only to the origin of `url`;
    /// stripped automatically before following any cross-origin redirect.
    pub auth_header: Option<(String, String)>,
    pub network_policy: FetchNetworkPolicy,
    pub max_bytes: usize,
    pub timeout: Duration,
}

impl fmt::Debug for HttpFetchRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HttpFetchRequest")
            .field("url", &self.url)
            .field("accept", &self.accept)
            .field("if_none_match", &self.if_none_match)
            .field("if_modified_since", &self.if_modified_since)
            .field("auth_header_present", &self.auth_header.is_some())
            .field("network_policy", &self.network_policy)
            .field("max_bytes", &self.max_bytes)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// Structured HTTP response outcomes preserved for Feed conditional caching and error states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HttpFetchOutcome {
    Ok {
        final_url: String,
        /// Non-`None` when the chain encountered HTTP 301 or 308 and resolved to a validated URL.
        permanent_redirect_url: Option<String>,
        content_type: String,
        etag: Option<String>,
        last_modified: Option<String>,
        body: Vec<u8>,
    },
    NotModified,
    Gone,
    RateLimited {
        retry_after_sec: Option<u64>,
    },
    AuthFailed {
        status: u16,
    },
}

/// Replaceable HTTP(S) transport implemented by `inflow-core` atop the unified SSRF core.
pub trait SubscriptionHttpTransport: Send + Sync {
    fn fetch(&self, req: HttpFetchRequest) -> Result<HttpFetchOutcome>;
}
