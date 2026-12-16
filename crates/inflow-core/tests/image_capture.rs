use std::io::Cursor;
use std::sync::Arc;
use std::time::Duration;

use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use inflow_core::dto::{
    CaptureFileInput, CaptureImageInput, CaptureImageMeta, CaptureImageUrlInput, CaptureTextInput,
};
use inflow_core::ingress::MAX_IMAGE_INPUT_BYTES;
use inflow_core::{CloudPolicy, ErrorCode, IwCore, Result, SecurityLevel};
use inflow_testkit::TempDataDir;

fn encode_png(width: u32, height: u32) -> Vec<u8> {
    let img = RgbaImage::from_pixel(width, height, Rgba([24, 118, 210, 255]));
    let mut out = Vec::new();
    DynamicImage::ImageRgba8(img)
        .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
        .expect("encode png");
    out
}

fn crafted_png_header(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(33);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    out.extend_from_slice(&13u32.to_be_bytes());
    out.extend_from_slice(b"IHDR");
    out.extend_from_slice(&width.to_be_bytes());
    out.extend_from_slice(&height.to_be_bytes());
    out.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&[0u8; 4]);
    out
}

#[derive(Debug)]
struct FakeImageTransport {
    content_type: String,
    body: Vec<u8>,
}

impl inflow_core::webpage::WebpageTransport for FakeImageTransport {
    fn allows_private_ips(&self) -> bool {
        true
    }

    fn fetch(
        &self,
        url: &str,
        _accept: &str,
        _max_bytes: usize,
        _timeout: Duration,
    ) -> Result<inflow_core::webpage::FetchedResource> {
        Ok(inflow_core::webpage::FetchedResource {
            final_url: url.to_owned(),
            status: 200,
            content_type: self.content_type.clone(),
            body: self.body.clone(),
        })
    }
}

#[test]
fn capture_image_bytes_persists_managed_image_dedups_and_skips_watch_targets() {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open core");
    let png = encode_png(16, 16);

    let first = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                file_name: Some("diagram.png".to_owned()),
                source_url: Some("https://example.com/posts/1".to_owned()),
                image_url: Some("https://cdn.example.com/diagram.png".to_owned()),
                alt_text: Some("系统架构图".to_owned()),
                source_app: Some("browser_extension".to_owned()),
                enqueue_parse: true,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture first image");

    assert!(!first.deduplicated);
    assert!(first.job_id.is_some());
    assert_eq!(first.item.title, "系统架构图");
    assert_eq!(first.item.primary_type.as_str(), "image");
    assert_eq!(first.item.category.as_deref(), Some("图片"));
    assert_eq!(first.item.save_mode.as_str(), "managed");
    assert_eq!(first.item.source.kind.as_str(), "url");
    assert_eq!(
        first.item.source.location.as_deref(),
        Some("https://example.com/posts/1")
    );
    assert!(first.item.watch_status.is_none());
    assert!(first.item.asset_preview.is_some());

    // Repeating identical bytes from the same page folds cleanly.
    let dup = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                source_url: Some("https://example.com/posts/1".to_owned()),
                enqueue_parse: true,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture duplicate image");
    assert!(dup.deduplicated);
    assert!(dup.job_id.is_none());
    assert_eq!(dup.item.id, first.item.id);

    // Same bytes & same page at Private security level must NOT collapse into Normal item.
    let private_copy = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                source_url: Some("https://example.com/posts/1".to_owned()),
                security_level: Some(SecurityLevel::Private),
                cloud_policy: Some(CloudPolicy::LocalOnly),
                enqueue_parse: false,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture private image separately");
    assert!(!private_copy.deduplicated);
    assert_ne!(private_copy.item.id, first.item.id);
    assert_eq!(private_copy.item.category.as_deref(), Some("图片"));

    // Different page does not fold.
    let other_page = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                source_url: Some("https://example.com/posts/2".to_owned()),
                enqueue_parse: true,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture same image on second page");
    assert!(!other_page.deduplicated);
    assert_ne!(other_page.item.id, first.item.id);

    // Capture a local disk file with identical PNG bytes first: an inline image
    // capture must NOT fold into the disk file item, whereas a second inline
    // capture folds into the first inline item.
    let file_dir = TempDataDir::new();
    let disk_path = file_dir.path().join("local-photo.png");
    std::fs::write(&disk_path, &png).expect("write disk png");
    let disk_captured = core
        .capture_file(CaptureFileInput::new(
            disk_path.to_string_lossy().into_owned(),
        ))
        .expect("capture disk file");

    // Inline/data URL falls back cleanly and hides synthetic URI from ItemSource.location.
    let inline_img = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                image_url: Some("data:image/png;base64,AAAA".to_owned()),
                enqueue_parse: false,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture inline image");
    assert!(!inline_img.deduplicated);
    assert_ne!(inline_img.item.id, disk_captured.item.id);
    assert_eq!(inline_img.item.source.kind.as_str(), "file");
    assert!(inline_img.item.source.location.is_none());

    let inline_dup = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png,
            meta: CaptureImageMeta {
                image_url: Some("blob:https://example.com/uuid".to_owned()),
                enqueue_parse: false,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture duplicate inline image");
    assert!(inline_dup.deduplicated);
    assert_eq!(inline_dup.item.id, inline_img.item.id);

    // Reanalyze must enqueue parse_document (not fetch_webpage) even with SourceKind::Url.
    let reanalyzed = core
        .reanalyze_item(&first.item.id)
        .expect("reanalyze image with source url");
    assert_eq!(reanalyzed.job_type, "parse_document");
}

#[test]
fn capture_image_bytes_enforces_format_privacy_and_size_guards() {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open core");

    let svg = b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>".to_vec();
    let err = core
        .capture_image_bytes(CaptureImageInput {
            bytes: svg,
            meta: CaptureImageMeta::default(),
        })
        .expect_err("reject svg");
    assert_eq!(err.code(), ErrorCode::ValidationError);

    let pixel_bomb = crafted_png_header(20_000, 20_000);
    let err = core
        .capture_image_bytes(CaptureImageInput {
            bytes: pixel_bomb,
            meta: CaptureImageMeta::default(),
        })
        .expect_err("reject pixel bomb dimensions");
    assert_eq!(err.code(), ErrorCode::ValidationError);

    let oversized = vec![0u8; MAX_IMAGE_INPUT_BYTES + 1];
    let err = core
        .capture_image_bytes(CaptureImageInput {
            bytes: oversized,
            meta: CaptureImageMeta::default(),
        })
        .expect_err("reject >20 MiB image");
    assert_eq!(err.code(), ErrorCode::InputTooLarge);

    let png = encode_png(8, 8);
    let err = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png.clone(),
            meta: CaptureImageMeta {
                security_level: Some(SecurityLevel::Secret),
                ..CaptureImageMeta::default()
            },
        })
        .expect_err("reject secret");
    assert_eq!(err.code(), ErrorCode::SecretNotSupported);

    let err = core
        .capture_image_bytes(CaptureImageInput {
            bytes: png,
            meta: CaptureImageMeta {
                security_level: Some(SecurityLevel::Private),
                cloud_policy: Some(CloudPolicy::CloudAllowed),
                ..CaptureImageMeta::default()
            },
        })
        .expect_err("reject private + cloud_allowed");
    assert_eq!(err.code(), ErrorCode::ValidationError);
}

#[test]
fn capture_image_url_uses_transport_and_rejects_non_image_bodies() {
    let dir = TempDataDir::new();
    let png = encode_png(12, 12);
    let core = IwCore::open(Some(dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(FakeImageTransport {
            content_type: "image/png".to_owned(),
            body: png,
        }));

    let captured = core
        .capture_image_url(CaptureImageUrlInput {
            image_url: "https://cdn.example.com/photo.png".to_owned(),
            source_url: Some("https://example.com/article".to_owned()),
            enqueue_parse: false,
            ..CaptureImageUrlInput::default()
        })
        .expect("capture image url");
    assert_eq!(captured.item.primary_type.as_str(), "image");
    assert_eq!(captured.item.category.as_deref(), Some("图片"));
    assert_eq!(
        captured.item.source.location.as_deref(),
        Some("https://example.com/article")
    );

    let cjk_dir = TempDataDir::new();
    let cjk_core = IwCore::open(Some(cjk_dir.path())).expect("open core");
    let cjk_img = cjk_core
        .capture_image_bytes(CaptureImageInput {
            bytes: encode_png(10, 10),
            meta: CaptureImageMeta {
                file_name: Some("系统架构图.png".to_owned()),
                enqueue_parse: false,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture cjk filename");
    assert_eq!(cjk_img.item.title, "系统架构图.png");

    let evil_img = cjk_core
        .capture_image_bytes(CaptureImageInput {
            bytes: encode_png(11, 11),
            meta: CaptureImageMeta {
                file_name: Some("../../evil/图:1?.jpg".to_owned()),
                enqueue_parse: false,
                ..CaptureImageMeta::default()
            },
        })
        .expect("capture sanitized filename");
    assert_eq!(evil_img.item.title, "图1.png");

    let bad_dir = TempDataDir::new();
    let bad_core = IwCore::open(Some(bad_dir.path()))
        .expect("open core")
        .with_webpage_transport(Arc::new(FakeImageTransport {
            content_type: "image/png".to_owned(),
            body: b"<html>not an image</html>".to_vec(),
        }));
    let err = bad_core
        .capture_image_url(CaptureImageUrlInput {
            image_url: "https://cdn.example.com/fake.png".to_owned(),
            ..CaptureImageUrlInput::default()
        })
        .expect_err("reject spoofed html");
    assert_eq!(err.code(), ErrorCode::ValidationError);
}

#[test]
fn item_source_labels_reflect_quick_capture_apps_without_breaking_manual_default() {
    let dir = TempDataDir::new();
    let core = IwCore::open(Some(dir.path())).expect("open core");

    let manual = core
        .capture_text(CaptureTextInput {
            text: "手动文本".to_owned(),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: None,
            metadata: None,
        })
        .expect("manual");
    assert_eq!(manual.item.source.label, "手动输入");
    assert_eq!(manual.item.source.label_kind.as_deref(), Some("manual"));

    let selection = core
        .capture_text(CaptureTextInput {
            text: "划词文本".to_owned(),
            title: None,
            item_type: None,
            security_level: None,
            cloud_policy: None,
            source_app: Some("selection_popup".to_owned()),
            metadata: None,
        })
        .expect("selection");
    assert_eq!(selection.item.source.label, "划词添加");
    assert_eq!(
        selection.item.source.label_kind.as_deref(),
        Some("selection_popup")
    );
}
