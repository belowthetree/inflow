//! Managed raster-image capture from raw bytes or direct image URLs.
//!
//! Used by the browser extension (cookie/Referer/blob/data images) and macOS
//! Services without touching `watch_targets`: bytes are hashed in memory first,
//! deduplicated logically by `(sha256, source_url, security_level)` among active
//! managed image items before persisting into the content-addressed `ObjectStore`,
//! validated strictly by magic header (`PNG`, `JPEG`, `WebP`, `GIF`, `BMP`) and
//! decompression-bomb bounds, and indexed through `ParseDocument` (OCR -> embed
//! -> pipeline).

use chrono::Local;
use inflow_domain::enums::{ActorKind, ItemType, JobType, SecurityLevel, SourceKind, StorageMode};
use inflow_domain::ids::{AssetId, ItemId, RevisionId, SourceId};
use inflow_domain::limits;
use inflow_domain::models::{Asset, Item, ItemDetail, Revision, Source};
use inflow_domain::validate::{normalize_http_url, normalize_title, utc_now};
use inflow_domain::{ErrorCode, IwError, Locale, Result};
use inflow_jobs::queue::JobQueue;
use inflow_parsing::classification::classify_item;
use inflow_storage::repositories;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::asset_preview::{captured_image_decode_limits, inspect_captured_raster_image};
use crate::core::{
    capture_file_patch, clean_optional, default_cloud_policy, ensure_private_stays_local,
    project_library_item, IwCore,
};
use crate::dto::{
    CaptureImageInput, CaptureImageMeta, CaptureImageResult, CaptureImageUrlInput, LibraryItem,
};
use crate::webpage::{derive_url_filename, IMAGE_ACCEPT, IMAGE_REQUEST_TIMEOUT};

impl IwCore {
    /// Persist in-memory raster image bytes into the managed object store and
    /// enqueue `parse_document` without registering a `watch_targets` row.
    ///
    /// # Errors
    ///
    /// Returns `validation_error` for empty bytes, unsupported formats (SVG/HTML),
    /// decompression-bomb dimensions, or `private + cloud_allowed`;
    /// `input_too_large` above `MAX_IMAGE_INPUT_BYTES`; `secret_not_supported`
    /// when `security_level == Secret`; plus object-store/storage errors.
    pub fn capture_image_bytes(&self, input: CaptureImageInput) -> Result<CaptureImageResult> {
        let CaptureImageInput { bytes, meta } = input;
        if bytes.is_empty() {
            return Err(IwError::validation("bytes", "图片数据不能为空")
                .with_detail("reason", "image_empty"));
        }
        if bytes.len() > limits::MAX_IMAGE_INPUT_BYTES {
            return Err(
                IwError::new(ErrorCode::InputTooLarge, "图片大小超过允许上限（20 MiB）")
                    .with_detail("reason", "image_too_large")
                    .with_detail("size_bytes", bytes.len())
                    .with_detail("max_input_bytes", limits::MAX_IMAGE_INPUT_BYTES),
            );
        }

        let security_level = meta.security_level.unwrap_or(SecurityLevel::Normal);
        if security_level == SecurityLevel::Secret {
            return Err(IwError::secret_not_supported(
                "secret content must not be stored in the local library",
            )
            .with_detail("field", "security_level"));
        }
        let cloud_policy = meta
            .cloud_policy
            .unwrap_or_else(|| default_cloud_policy(security_level));
        ensure_private_stays_local(security_level, cloud_policy)?;

        let (canonical_mime, ext, width, height) = inspect_captured_raster_image(&bytes)?;

        let source_app = clean_optional(meta.source_app, "source_app")?;
        let explicit_title = clean_optional(meta.title, "title")?;
        let alt_text = clean_optional(meta.alt_text, "alt_text")?;
        let raw_file_name = clean_optional(meta.file_name, "file_name")?;
        let raw_source_url = clean_optional(meta.source_url, "source_url")?;
        let raw_image_url = clean_optional(meta.image_url, "image_url")?;

        let normalized_page_url = raw_source_url
            .as_deref()
            .and_then(|value| normalize_http_url(value).ok());
        let normalized_image_http_url = raw_image_url
            .as_deref()
            .and_then(|value| normalize_http_url(value).ok());
        let effective_source_url = normalized_page_url
            .clone()
            .or_else(|| normalized_image_http_url.clone());

        let mut metadata = meta.metadata.unwrap_or_default();
        if let Some(page_url) = normalized_page_url.as_deref() {
            metadata
                .entry("pageUrl".to_owned())
                .or_insert_with(|| Value::String(page_url.to_owned()));
        }
        if let Some(image_http_url) = normalized_image_http_url.as_deref() {
            metadata
                .entry("imageUrl".to_owned())
                .or_insert_with(|| Value::String(image_http_url.to_owned()));
        } else if let Some(raw_img) = raw_image_url.as_deref() {
            let trimmed = raw_img.trim();
            if trimmed.starts_with("blob:") {
                metadata
                    .entry("imageUrl".to_owned())
                    .or_insert_with(|| Value::String(trimmed.chars().take(512).collect()));
            } else if trimmed.starts_with("data:") {
                metadata
                    .entry("imageUrl".to_owned())
                    .or_insert_with(|| Value::String("[data-url]".to_owned()));
            }
        }
        if let Some(alt) = alt_text.as_deref() {
            metadata
                .entry("altText".to_owned())
                .or_insert_with(|| Value::String(alt.to_owned()));
        }
        metadata.insert("imageWidth".to_owned(), Value::from(width));
        metadata.insert("imageHeight".to_owned(), Value::from(height));

        let original_name = derive_original_image_name(
            raw_file_name.as_deref(),
            normalized_image_http_url.as_deref(),
            ext,
        );
        let page_title = metadata
            .get("pageTitle")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let resolved_title = derive_captured_image_title(
            explicit_title.as_deref(),
            alt_text.as_deref(),
            raw_file_name.as_deref().map(|_| original_name.as_str()),
            normalized_image_http_url
                .as_deref()
                .map(|_| original_name.as_str()),
            page_title,
            ext,
            self.runtime_locale(),
        )?;

        // Fast in-memory SHA-256 + read-snapshot check avoids writing duplicate
        // blobs to disk on the common repeat-capture path.
        let digest = Sha256::digest(&bytes);
        let sha256_hex = format!("{digest:x}");

        if let Some(existing_id) = self.db().snapshot(|conn| {
            repositories::find_active_managed_image_by_sha256(
                conn,
                &sha256_hex,
                effective_source_url.as_deref(),
                security_level,
            )
        })? {
            if let Some(item) = self.get_item(&existing_id.to_string())? {
                return Ok(CaptureImageResult {
                    item,
                    job_id: None,
                    deduplicated: true,
                });
            }
        }

        let classification = classify_item(
            Some(&resolved_title),
            ItemType::Image,
            canonical_mime,
            Some(&original_name),
            None,
            Some(SourceKind::File),
        );

        let now = utc_now();
        let item_id = ItemId::new_v7();
        let item = Item::from_parts(
            item_id,
            &resolved_title,
            ItemType::Image,
            security_level,
            cloud_policy,
            1,
            now,
            now,
            None,
            None,
            Some(classification.category),
            &classification.tags,
            Some("image"),
        )?;

        let (source_kind, source_uri) = match effective_source_url.as_deref() {
            Some(url) => (SourceKind::Url, url.to_owned()),
            None => (SourceKind::File, format!("inline-image:{item_id}")),
        };
        let source = Source::from_parts(
            SourceId::new_v7(),
            item_id,
            source_kind,
            &source_uri,
            now,
            source_app.as_deref(),
            metadata,
        )?;

        enum WriteOutcome {
            Duplicate(ItemId),
            Inserted {
                job_id: Option<String>,
                asset: Box<Asset>,
                revision: Box<Revision>,
            },
        }

        let outcome = self.db().write(|transaction| {
            if let Some(existing_id) = repositories::find_active_managed_image_by_sha256(
                transaction,
                &sha256_hex,
                effective_source_url.as_deref(),
                security_level,
            )? {
                return Ok(WriteOutcome::Duplicate(existing_id));
            }

            let stored = self.objects().put_bytes(&bytes)?;
            let asset = Asset::from_parts(
                AssetId::new_v7(),
                item_id,
                StorageMode::Managed,
                &original_name,
                canonical_mime,
                stored.size_bytes(),
                stored.sha256(),
                now,
                Some(stored.key()),
            )?;
            let revision = Revision::from_parts(
                RevisionId::new_v7(),
                item_id,
                1,
                capture_file_patch(
                    StorageMode::Managed,
                    stored.sha256(),
                    Some(stored.key()),
                    &original_name,
                ),
                ActorKind::User,
                now,
            )?;

            repositories::insert_item(transaction, &item)?;
            repositories::add_source(transaction, &source)?;
            repositories::add_asset(transaction, &asset)?;
            repositories::add_revision(transaction, &revision)?;
            let job_id = if meta.enqueue_parse {
                let enqueued = JobQueue::enqueue_in(
                    transaction,
                    item_id,
                    JobType::ParseDocument,
                    0,
                    limits::DEFAULT_MAX_ATTEMPTS,
                    None,
                    now,
                )?;
                Some(enqueued.job.id().to_string())
            } else {
                None
            };
            Ok(WriteOutcome::Inserted {
                job_id,
                asset: Box::new(asset),
                revision: Box::new(revision),
            })
        })?;

        match outcome {
            WriteOutcome::Duplicate(existing_id) => {
                if let Some(item) = self.get_item(&existing_id.to_string())? {
                    return Ok(CaptureImageResult {
                        item,
                        job_id: None,
                        deduplicated: true,
                    });
                }
                Err(IwError::internal("duplicate image vanished after lookup"))
            }
            WriteOutcome::Inserted {
                job_id,
                asset,
                revision,
            } => {
                self.notify_worker();
                self.record_capture_event(&item_id.to_string());

                let detail = ItemDetail::new(
                    item,
                    vec![source],
                    vec![*asset],
                    Vec::new(),
                    vec![*revision],
                );
                let projected: LibraryItem = self
                    .get_item(&item_id.to_string())?
                    .unwrap_or_else(|| project_library_item(&detail));

                Ok(CaptureImageResult {
                    item: projected,
                    job_id,
                    deduplicated: false,
                })
            }
        }
    }

    /// Fetch an HTTP(S) image directly through `WebpageTransport` (with full SSRF
    /// checks) and capture it as a managed raster image item.
    ///
    /// Used as a fallback when a browser extension cannot read raw pixels due
    /// to cross-origin restrictions.
    pub fn capture_image_url(&self, input: CaptureImageUrlInput) -> Result<CaptureImageResult> {
        let normalized_image_url = normalize_http_url(&input.image_url)?;
        let fetched = self.webpage_transport().fetch(
            &normalized_image_url,
            IMAGE_ACCEPT,
            limits::MAX_IMAGE_INPUT_BYTES,
            IMAGE_REQUEST_TIMEOUT,
        )?;
        let meta = CaptureImageMeta {
            file_name: input.file_name,
            title: input.title,
            source_url: input.source_url,
            image_url: Some(fetched.final_url),
            alt_text: input.alt_text,
            security_level: input.security_level,
            cloud_policy: input.cloud_policy,
            source_app: input.source_app,
            metadata: input.metadata,
            enqueue_parse: input.enqueue_parse,
        };
        self.capture_image_bytes(CaptureImageInput {
            bytes: fetched.body,
            meta,
        })
    }
}

/// Transcodes raw TIFF bytes (for example macOS `NSServices` `public.tiff`
/// pasteboard data) into bounded PNG bytes before passing them into
/// `capture_image_bytes`.
pub fn transcode_tiff_to_png(bytes: &[u8]) -> Result<Vec<u8>> {
    if bytes.is_empty() {
        return Err(
            IwError::validation("bytes", "图片数据不能为空").with_detail("reason", "image_empty")
        );
    }
    if bytes.len() > limits::MAX_IMAGE_INPUT_BYTES {
        return Err(
            IwError::new(ErrorCode::InputTooLarge, "图片大小超过允许上限（20 MiB）")
                .with_detail("reason", "image_too_large")
                .with_detail("size_bytes", bytes.len())
                .with_detail("max_input_bytes", limits::MAX_IMAGE_INPUT_BYTES),
        );
    }

    let (width, height) =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Tiff)
            .into_dimensions()
            .map_err(|_| {
                IwError::validation("bytes", "无法识别 TIFF 图片格式")
                    .with_detail("reason", "tiff_invalid_format")
            })?;
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if width == 0
        || height == 0
        || width > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || height > limits::MAX_CAPTURED_IMAGE_DIMENSION
        || pixels > limits::MAX_CAPTURED_IMAGE_PIXELS
    {
        return Err(IwError::validation("bytes", "图片分辨率超出允许上限")
            .with_detail("reason", "image_dimensions_exceeded"));
    }

    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Tiff);
    reader.limits(captured_image_decode_limits());

    let dynamic = reader.decode().map_err(|_| {
        IwError::validation("bytes", "无法解码 TIFF 图片数据")
            .with_detail("reason", "tiff_decode_failed")
    })?;

    let mut out = std::io::Cursor::new(Vec::new());
    dynamic
        .write_to(&mut out, image::ImageFormat::Png)
        .map_err(|_| {
            IwError::internal("无法将 TIFF 图片转换为 PNG")
                .with_detail("reason", "tiff_encode_failed")
        })?;
    let png = out.into_inner();
    if png.len() > limits::MAX_IMAGE_INPUT_BYTES {
        return Err(
            IwError::new(ErrorCode::InputTooLarge, "图片大小超过允许上限（20 MiB）")
                .with_detail("reason", "image_too_large")
                .with_detail("size_bytes", png.len())
                .with_detail("max_input_bytes", limits::MAX_IMAGE_INPUT_BYTES),
        );
    }
    Ok(png)
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    matches!(
        stem.trim().to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn normalize_captured_image_filename(raw_name: &str, canonical_ext: &str) -> Option<String> {
    let leaf = raw_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(raw_name)
        .trim();
    let stem_raw = match leaf.rsplit_once('.') {
        Some((stem, ext))
            if !stem.is_empty()
                && !ext.is_empty()
                && ext.len() <= 10
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            stem
        }
        _ => leaf,
    };

    let mut clean = String::new();
    let mut pending_space = false;
    let mut count = 0usize;
    for ch in stem_raw.chars() {
        if count >= 80 {
            break;
        }
        let mapped = if ch.is_alphanumeric() || matches!(ch, '-' | '_' | '(' | ')' | '.') {
            Some(ch)
        } else if ch == ' ' {
            if !clean.is_empty() {
                pending_space = true;
            }
            None
        } else {
            None
        };
        if let Some(valid) = mapped {
            if pending_space {
                clean.push(' ');
                pending_space = false;
                count += 1;
                if count >= 80 {
                    break;
                }
            }
            clean.push(valid);
            count += 1;
        }
    }

    let trimmed = clean.trim_matches(|c: char| c == ' ' || c == '.');
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("image")
        || trimmed.eq_ignore_ascii_case("image-1")
        || is_windows_reserved_stem(trimmed)
    {
        return None;
    }
    Some(format!("{trimmed}.{canonical_ext}"))
}

fn derive_original_image_name(
    raw_file_name: Option<&str>,
    normalized_image_http_url: Option<&str>,
    canonical_ext: &str,
) -> String {
    if let Some(raw_name) = raw_file_name {
        if let Some(cleaned) = normalize_captured_image_filename(raw_name, canonical_ext) {
            return cleaned;
        }
    }
    if let Some(url) = normalized_image_http_url {
        return derive_url_filename(url, "image", canonical_ext);
    }
    format!("image.{canonical_ext}")
}

fn is_generic_image_name(name: &str, ext: &str) -> bool {
    name == format!("image.{ext}") || name == format!("image-1.{ext}")
}

fn derive_captured_image_title(
    explicit_title: Option<&str>,
    alt_text: Option<&str>,
    named_from_file: Option<&str>,
    named_from_url: Option<&str>,
    page_title: Option<&str>,
    ext: &str,
    locale: Locale,
) -> Result<String> {
    if let Some(title) = explicit_title {
        return normalize_title(title);
    }
    if let Some(alt) = alt_text {
        let trimmed: String = alt.trim().chars().take(limits::MAX_TITLE_LENGTH).collect();
        if !trimmed.is_empty() {
            return normalize_title(&trimmed);
        }
    }
    if let Some(name) = named_from_file.or(named_from_url) {
        if !is_generic_image_name(name, ext) {
            let trimmed: String = name.chars().take(limits::MAX_TITLE_LENGTH).collect();
            return normalize_title(&trimmed);
        }
    }
    if let Some(page) = page_title {
        let trimmed: String = page.chars().take(limits::MAX_TITLE_LENGTH).collect();
        if !trimmed.is_empty() {
            return normalize_title(&trimmed);
        }
    }
    let timestamp = Local::now().format("%Y-%m-%d %H-%M");
    let prefix = match locale {
        Locale::ZhCn => "网页图片",
        Locale::En => "Web image",
    };
    normalize_title(&format!("{prefix} {timestamp}.{ext}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn transcode_tiff_to_png_converts_valid_tiff_and_rejects_invalid_inputs() {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(2, 2, |x, y| {
            Rgba([
                u8::try_from(x * 80).unwrap_or(0),
                u8::try_from(y * 80).unwrap_or(0),
                200,
                255,
            ])
        });
        let dynamic = image::DynamicImage::ImageRgba8(img);
        let mut tiff_buf = std::io::Cursor::new(Vec::new());
        dynamic
            .write_to(&mut tiff_buf, image::ImageFormat::Tiff)
            .expect("encode test tiff");

        let png_bytes = transcode_tiff_to_png(&tiff_buf.into_inner()).expect("transcode to png");
        assert!(png_bytes.starts_with(&[137, 80, 78, 71, 13, 10, 26, 10]));
        let decoded = image::ImageReader::with_format(
            std::io::Cursor::new(&png_bytes),
            image::ImageFormat::Png,
        )
        .into_dimensions()
        .expect("read transcoded png dimensions");
        assert_eq!(decoded, (2, 2));

        let empty_err = transcode_tiff_to_png(&[]).expect_err("empty must fail");
        assert_eq!(empty_err.code(), ErrorCode::ValidationError);
        assert_eq!(empty_err.details()["reason"], "image_empty");

        let corrupt_err = transcode_tiff_to_png(b"not-a-tiff").expect_err("corrupt must fail");
        assert_eq!(corrupt_err.code(), ErrorCode::ValidationError);
        assert_eq!(corrupt_err.details()["reason"], "tiff_invalid_format");
    }

    #[test]
    fn derive_captured_image_title_localizes_fallback_by_locale() {
        let zh = derive_captured_image_title(None, None, None, None, None, "png", Locale::ZhCn)
            .expect("zh fallback");
        assert!(zh.starts_with("网页图片 "));
        assert!(zh.ends_with(".png"));

        let en = derive_captured_image_title(None, None, None, None, None, "png", Locale::En)
            .expect("en fallback");
        assert!(en.starts_with("Web image "));
        assert!(en.ends_with(".png"));

        let explicit = derive_captured_image_title(
            Some("Architecture Diagram"),
            None,
            None,
            None,
            None,
            "png",
            Locale::ZhCn,
        )
        .expect("explicit title");
        assert_eq!(explicit, "Architecture Diagram");
    }
}
