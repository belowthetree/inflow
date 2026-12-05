//! Controlled local media preview protocol (`iw-asset://localhost/<itemId>/<assetId>`).
//!
//! Every request is authenticated against `IwCore` using UUIDs only — never raw
//! filesystem paths — enforces soft-delete visibility and MIME allowlists (no
//! SVG/HTML script execution), supports HTTP Range requests (`206 Partial
//! Content`) for audio/video scrubbing, and serves cached image thumbnails for
//! `?thumb=1`.

use std::sync::Arc;

use iw_core::asset_preview::{parse_byte_range, read_file_range, MAX_RANGE_CHUNK_BYTES};
use iw_core::{ErrorCode, IwCore, IwError};
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{Manager, UriSchemeContext, UriSchemeResponder};

/// Parse `/<item_id>/<asset_id>` and optional `?thumb=1` from the URI path/query.
pub(crate) fn parse_asset_uri(uri: &tauri::http::Uri) -> Option<(String, String, bool)> {
    let path = uri.path().trim_matches('/');
    let mut segments = path.split('/').filter(|part| !part.is_empty());
    let item_id = segments.next()?.to_owned();
    let asset_id = segments.next()?.to_owned();
    if segments.next().is_some() {
        return None;
    }
    let thumb = uri.query().is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair == "thumb=1" || pair == "thumb=true")
    });
    Some((item_id, asset_id, thumb))
}

/// Handle an asynchronous `iw-asset://` request off the main UI thread.
pub(crate) fn handle_asset_protocol<R: tauri::Runtime>(
    ctx: UriSchemeContext<'_, R>,
    request: Request<Vec<u8>>,
    responder: UriSchemeResponder,
) {
    let Some(core) = ctx.app_handle().try_state::<Arc<IwCore>>() else {
        responder.respond(plain_error(StatusCode::SERVICE_UNAVAILABLE, "core unavailable"));
        return;
    };
    let core = Arc::clone(core.inner());
    let uri = request.uri().clone();
    let range_header = request
        .headers()
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);

    tauri::async_runtime::spawn_blocking(move || {
        let response = build_asset_response(&core, &uri, range_header.as_deref());
        responder.respond(response);
    });
}

pub(crate) fn build_asset_response(
    core: &IwCore,
    uri: &tauri::http::Uri,
    range_header: Option<&str>,
) -> Response<Vec<u8>> {
    let Some((item_id, asset_id, thumb)) = parse_asset_uri(uri) else {
        return plain_error(StatusCode::BAD_REQUEST, "invalid asset uri");
    };
    let asset = match core.resolve_local_asset(&item_id, &asset_id) {
        Ok(asset) => asset,
        Err(error) => return map_core_error(&error),
    };

    if thumb && asset.preview_kind == "image" {
        return match core.read_asset_thumbnail(&asset) {
            Ok((bytes, mime)) => Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, mime)
                .header(header::CONTENT_LENGTH, bytes.len())
                .header("X-Content-Type-Options", "nosniff")
                .header(header::CACHE_CONTROL, "private, max-age=3600")
                .body(bytes)
                .unwrap_or_else(|_| plain_error(StatusCode::INTERNAL_SERVER_ERROR, "response error")),
            Err(error) => map_core_error(&error),
        };
    }

    let total = asset.size_bytes;
    if total == 0 {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, &asset.mime_type)
            .header(header::CONTENT_LENGTH, 0)
            .header(header::ACCEPT_RANGES, "bytes")
            .header("X-Content-Type-Options", "nosniff")
            .body(Vec::new())
            .unwrap_or_else(|_| plain_error(StatusCode::INTERNAL_SERVER_ERROR, "response error"));
    }

    if let Some(range) = range_header {
        let Some((start, end)) = parse_byte_range(range, total) else {
            return Response::builder()
                .status(StatusCode::RANGE_NOT_SATISFIABLE)
                .header(header::CONTENT_RANGE, format!("bytes */{total}"))
                .header("X-Content-Type-Options", "nosniff")
                .body(Vec::new())
                .unwrap_or_else(|_| plain_error(StatusCode::INTERNAL_SERVER_ERROR, "response error"));
        };
        return match read_file_range(&asset.path, start, end) {
            Ok(bytes) => {
                let actual_end = start + u64::try_from(bytes.len()).unwrap_or(0).saturating_sub(1);
                Response::builder()
                    .status(StatusCode::PARTIAL_CONTENT)
                    .header(header::CONTENT_TYPE, &asset.mime_type)
                    .header(header::CONTENT_LENGTH, bytes.len())
                    .header(header::ACCEPT_RANGES, "bytes")
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{actual_end}/{total}"),
                    )
                    .header("X-Content-Type-Options", "nosniff")
                    .header(header::CACHE_CONTROL, "private, max-age=3600")
                    .body(bytes)
                    .unwrap_or_else(|_| {
                        plain_error(StatusCode::INTERNAL_SERVER_ERROR, "response error")
                    })
            }
            Err(error) => map_core_error(&error),
        };
    }

    let end = (total - 1).min(MAX_RANGE_CHUNK_BYTES - 1);
    let partial = end + 1 < total;
    match read_file_range(&asset.path, 0, end) {
        Ok(bytes) => {
            let mut builder = Response::builder()
                .status(if partial {
                    StatusCode::PARTIAL_CONTENT
                } else {
                    StatusCode::OK
                })
                .header(header::CONTENT_TYPE, &asset.mime_type)
                .header(header::CONTENT_LENGTH, bytes.len())
                .header(header::ACCEPT_RANGES, "bytes")
                .header("X-Content-Type-Options", "nosniff")
                .header(header::CACHE_CONTROL, "private, max-age=3600");
            if partial {
                let actual_end = u64::try_from(bytes.len()).unwrap_or(1).saturating_sub(1);
                builder = builder.header(
                    header::CONTENT_RANGE,
                    format!("bytes 0-{actual_end}/{total}"),
                );
            }
            builder
                .body(bytes)
                .unwrap_or_else(|_| plain_error(StatusCode::INTERNAL_SERVER_ERROR, "response error"))
        }
        Err(error) => map_core_error(&error),
    }
}

fn map_core_error(error: &IwError) -> Response<Vec<u8>> {
    let status = match error.code() {
        ErrorCode::ValidationError => StatusCode::BAD_REQUEST,
        ErrorCode::SecurityViolation => StatusCode::FORBIDDEN,
        ErrorCode::ItemNotFound => StatusCode::NOT_FOUND,
        ErrorCode::InputTooLarge => StatusCode::PAYLOAD_TOO_LARGE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    plain_error(status, error.code().as_str())
}

fn plain_error(status: StatusCode, message: &str) -> Response<Vec<u8>> {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header("X-Content-Type-Options", "nosniff")
        .body(message.as_bytes().to_vec())
        .expect("build plain error response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_asset_uri_accepts_two_segments_and_thumb_flag() {
        let uri: tauri::http::Uri = "iw-asset://localhost/item-1/asset-2?thumb=1"
            .parse()
            .expect("uri");
        assert_eq!(
            parse_asset_uri(&uri),
            Some(("item-1".to_owned(), "asset-2".to_owned(), true))
        );

        let extra: tauri::http::Uri = "iw-asset://localhost/item-1/asset-2/extra"
            .parse()
            .expect("uri");
        assert_eq!(parse_asset_uri(&extra), None);
    }
}
