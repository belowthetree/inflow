//! clap command tree, dispatch and human/JSON presentation for `inflow-cli`.
//!
//! The command names, argument shapes, defaults and exit codes follow the
//! legacy Python `infoworld` CLI (minus the removed `core serve|status|stop`
//! group). Every business operation is delegated to [`inflow_core::IwCore`]; this
//! module owns only parsing, wire-envelope presentation and process exit
//! mapping.
//!
//! `--data-dir DIR` and `--json` are global arguments, so both
//! `inflow --data-dir X --json list` and `inflow list --data-dir X
//! --json` are accepted exactly like argparse's root/leaf defaults.
//!
//! Exit codes: `0` success, `1` internal/storage/filesystem failure, `2` usage
//! error, `3` not found, `4` invalid input, `5` policy refusal.

mod agent;
mod args;
mod capture;
mod dispatch;
mod entities;
mod index_rag;
mod jobs;
mod memory;
mod messages;
mod models;
mod native_host;
mod present;
mod retrieval;
mod subscriptions;

pub use dispatch::{run_cli, run_cli_with_io, run_mcp_stdio_if_requested};
pub use native_host::run_native_host_if_requested;

use chrono::{DateTime, Utc};
use inflow_core::{CloudPolicy, ItemType, IwError, SearchFilters, SecurityLevel};

// ----------------------------------------------------------------------
// Shared helpers
// ----------------------------------------------------------------------

fn build_filters(
    item_type: Option<&str>,
    category: Option<&str>,
    tags: &[String],
    updated_after: Option<&str>,
    updated_before: Option<&str>,
    security_level: Option<&str>,
) -> Result<SearchFilters, IwError> {
    let mut builder = SearchFilters::builder();
    if let Some(raw) = item_type {
        builder = builder.item_type(ItemType::parse(raw, "item_type")?);
    }
    builder = builder.category(category)?;
    builder = builder.tags(tags)?;
    if let Some(raw) = updated_after {
        builder = builder.updated_after(parse_timestamp(raw, "updated_after")?);
    }
    if let Some(raw) = updated_before {
        builder = builder.updated_before(parse_timestamp(raw, "updated_before")?);
    }
    if let Some(raw) = security_level {
        builder = builder.security_level(SecurityLevel::parse(raw, "security_level")?)?;
    }
    builder.build()
}

fn parse_timestamp(raw: &str, field: &str) -> Result<DateTime<Utc>, IwError> {
    DateTime::parse_from_rfc3339(raw)
        .map(|value| value.with_timezone(&Utc))
        .map_err(|_| IwError::validation(field, format!("{field} must be an RFC3339 timestamp")))
}

fn parse_item_type(raw: Option<&str>) -> Result<Option<ItemType>, IwError> {
    raw.map(|value| ItemType::parse(value, "item_type"))
        .transpose()
}

fn parse_security_level(raw: Option<&str>) -> Result<Option<SecurityLevel>, IwError> {
    raw.map(|value| SecurityLevel::parse(value, "security_level"))
        .transpose()
}

fn parse_cloud_policy(raw: Option<&str>) -> Result<Option<CloudPolicy>, IwError> {
    raw.map(|value| CloudPolicy::parse(value, "cloud_policy"))
        .transpose()
}

/// Convert a numeric CLI argument to the `u32` range the core facades use.
///
/// Negative values are input errors (exit code 4), not usage errors, matching
/// the legacy service-level validation.
fn u32_arg(value: i64, field: &str) -> Result<u32, IwError> {
    u32::try_from(value)
        .map_err(|_| IwError::validation(field, format!("{field} must be a non-negative integer")))
}
