//! URL normalization, relative reference resolution, canonical URL deduplication
//! keys, bounded `external_key` encoding, and SHA-256 hashing.

use inflow_domain::limits;
use inflow_domain::validate::normalize_http_url;
use inflow_domain::Result;
use sha2::{Digest, Sha256};

const TRACKING_QUERY_PARAMS: &[&str] = &[
    "fbclid", "gclid", "dclid", "msclkid", "mc_cid", "mc_eid", "spm", "ref_src", "igshid",
];

/// Validate and trim an HTTP(S) URL using the domain validator.
pub fn normalize_http_url_trimmed(raw: &str) -> Result<String> {
    normalize_http_url(raw)
}

/// Produce a deterministic lowercase SHA-256 hex digest of UTF-8 text.
#[must_use]
pub fn content_hash_sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    hex_lower(&digest)
}

/// Bound an upstream entry identifier (`guid`, Atom `<id>`, URL) to the database
/// `CHECK (length(external_key) BETWEEN 1 AND 512)` constraint.
#[must_use]
pub fn normalize_external_key(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| *ch != '\0' && !ch.is_control())
        .collect();
    if cleaned.is_empty() {
        return format!("sha256:{}", content_hash_sha256("empty"));
    }
    if cleaned.len() <= limits::MAX_SUBSCRIPTION_EXTERNAL_KEY_LENGTH {
        return cleaned;
    }
    format!("sha256:{}", content_hash_sha256(&cleaned))
}

/// Normalize an HTTP(S) URL for L2 cross-subscription deduplication:
/// lowercase scheme/host, omit default port (`80`/`443`), strip `#fragment`,
/// remove common analytics/tracking query parameters (`utm_*`, `fbclid`, etc.),
/// sort remaining query parameters deterministically, and trim trailing `/` on
/// non-root paths.
pub fn normalize_canonical_url(raw: &str) -> Result<String> {
    let valid = normalize_http_url(raw)?;
    let without_frag = valid.split('#').next().unwrap_or(&valid);
    let (scheme, after_scheme) = without_frag
        .split_once("://")
        .ok_or_else(|| inflow_domain::IwError::invalid_url("url", "missing scheme"))?;
    let scheme_lower = scheme.to_ascii_lowercase();

    let (before_query, query_opt) = match after_scheme.split_once('?') {
        Some((prefix, q)) => (prefix, Some(q)),
        None => (after_scheme, None),
    };
    let (authority, path_raw) = match before_query.find('/') {
        Some(idx) => (&before_query[..idx], &before_query[idx..]),
        None => (before_query, ""),
    };

    let authority_norm = normalize_authority(&scheme_lower, authority);
    let path_norm = normalize_path(path_raw);

    let mut out = format!("{scheme_lower}://{authority_norm}{path_norm}");
    if let Some(q) = query_opt {
        let mut kept: Vec<&str> = q
            .split('&')
            .filter(|pair| !pair.is_empty())
            .filter(|pair| {
                let key = pair.split('=').next().unwrap_or("").to_ascii_lowercase();
                !key.starts_with("utm_")
                    && !TRACKING_QUERY_PARAMS.iter().any(|blocked| *blocked == key)
            })
            .collect();
        kept.sort_unstable();
        if !kept.is_empty() {
            out.push('?');
            out.push_str(&kept.join("&"));
        }
    }
    Ok(out)
}

/// Resolve an absolute or relative link reference against `base_url`, accepting
/// only `http://` and `https://` results.
#[must_use]
pub fn resolve_relative_url(base_url: &str, reference: &str) -> Option<String> {
    let trimmed = reference.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.chars().any(|c| (c as u32) < 0x20 || c == '\x7f')
    {
        return None;
    }
    if let Some(colon) = trimmed.find(':') {
        let prefix = &trimmed[..colon];
        if !prefix.is_empty()
            && !prefix.contains('/')
            && !prefix.contains('?')
            && !prefix.contains('#')
        {
            if prefix.eq_ignore_ascii_case("http") || prefix.eq_ignore_ascii_case("https") {
                return normalize_http_url(trimmed).ok();
            }
            return None;
        }
    }

    let (base_scheme, base_after_scheme) = base_url.trim().split_once("://")?;
    let base_scheme_lower = base_scheme.to_ascii_lowercase();
    if base_scheme_lower != "http" && base_scheme_lower != "https" {
        return None;
    }

    if let Some(after_slashes) = trimmed.strip_prefix("//") {
        let candidate = format!("{base_scheme_lower}://{after_slashes}");
        return normalize_http_url(&candidate).ok();
    }

    let base_before_q = base_after_scheme
        .split(['?', '#'])
        .next()
        .unwrap_or(base_after_scheme);
    let (base_auth, base_path) = match base_before_q.find('/') {
        Some(idx) => (&base_before_q[..idx], &base_before_q[idx..]),
        None => (base_before_q, "/"),
    };

    let candidate = if trimmed.starts_with('?') {
        format!("{base_scheme_lower}://{base_auth}{base_path}{trimmed}")
    } else if trimmed.starts_with('/') {
        let (path_part, rest) = split_path_suffix(trimmed);
        let collapsed = collapse_dot_segments(path_part);
        format!("{base_scheme_lower}://{base_auth}{collapsed}{rest}")
    } else {
        let (path_part, rest) = split_path_suffix(trimmed);
        let dir = match base_path.rfind('/') {
            Some(idx) => &base_path[..=idx],
            None => "/",
        };
        let joined = format!("{dir}{path_part}");
        let collapsed = collapse_dot_segments(&joined);
        format!("{base_scheme_lower}://{base_auth}{collapsed}{rest}")
    };

    normalize_http_url(&candidate).ok()
}

fn split_path_suffix(value: &str) -> (&str, &str) {
    match value.find(['?', '#']) {
        Some(idx) => (&value[..idx], &value[idx..]),
        None => (value, ""),
    }
}

fn collapse_dot_segments(raw_path: &str) -> String {
    let trailing_slash =
        raw_path.ends_with('/') || raw_path.ends_with("/.") || raw_path.ends_with("/..");
    let mut stack: Vec<&str> = Vec::new();
    for seg in raw_path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            other => stack.push(other),
        }
    }
    if stack.is_empty() {
        return "/".to_owned();
    }
    let mut out = format!("/{}", stack.join("/"));
    if trailing_slash && out != "/" {
        out.push('/');
    }
    out
}

fn normalize_authority(scheme: &str, authority: &str) -> String {
    if let Some(close) = authority.rfind(']') {
        let host = &authority[..=close];
        let port = &authority[close + 1..];
        let port_clean = strip_default_port(scheme, port);
        return format!("{}{}", host.to_ascii_lowercase(), port_clean);
    }
    match authority.split_once(':') {
        Some((host, port)) => {
            let clean_port = if (scheme == "http" && port == "80")
                || (scheme == "https" && port == "443")
                || port.is_empty()
            {
                String::new()
            } else {
                format!(":{port}")
            };
            format!("{}{clean_port}", host.to_ascii_lowercase())
        }
        None => authority.to_ascii_lowercase(),
    }
}

fn strip_default_port<'a>(scheme: &str, port: &'a str) -> &'a str {
    if (scheme == "http" && port == ":80") || (scheme == "https" && port == ":443") || port == ":" {
        ""
    } else {
        port
    }
}

fn normalize_path(path: &str) -> String {
    if path.is_empty() || path == "/" {
        return "/".to_owned();
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        "/".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Extract the `(scheme, lowercase_host, port)` origin tuple of an HTTP(S) URL.
#[must_use]
pub fn url_origin_key(raw: &str) -> Option<(String, String, u16)> {
    let (scheme, after) = raw.trim().split_once("://")?;
    let scheme_lower = scheme.to_ascii_lowercase();
    let default_port = match scheme_lower.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    let authority = after.split(['/', '?', '#']).next()?;
    let host_port = authority.rsplit('@').next()?;
    if let Some(after_open) = host_port.strip_prefix('[') {
        let (host, rest) = after_open.split_once(']')?;
        let port = rest
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        Some((scheme_lower, host.to_ascii_lowercase(), port))
    } else if let Some((host, port_str)) = host_port.split_once(':') {
        let port = port_str.parse::<u16>().ok().unwrap_or(default_port);
        Some((scheme_lower, host.to_ascii_lowercase(), port))
    } else {
        Some((scheme_lower, host_port.to_ascii_lowercase(), default_port))
    }
}
