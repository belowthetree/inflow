//! Built-in 3D model parser (`builtin.model_3d`) with offscreen snapshot generation.
//!
//! Supported formats:
//! * **FBX** (`.fbx`, Binary & ASCII v5.8–6.x & 7.1–7.7 via pure-Rust `fbx-rs`)
//! * **Wavefront OBJ** (`.obj` via pure-Rust `tobj`)
//! * **glTF 2.0 / GLB** (`.glb`, `.gltf` via pure-Rust `gltf`)
//! * **STL** (`.stl`, Binary & ASCII via pure-Rust `stl_io`)
//! * **3MF** (`.3mf`, ZIP + XML via `archive::ensure_zip_budget` + `quick-xml`)
//!
//! After parsing into a normalized [`scene::ModelScene`], the parser emits both:
//! 1. searchable canonical Markdown text (topology, hierarchy, materials, bones, animations), and
//! 2. rendered visual snapshot(s) via the injected [`ModelSnapshotRenderer`].
//!
//! If snapshot rendering encounters a non-fatal error (such as timeout on an
//! extreme scan mesh), parsing degrades gracefully: the canonical text and
//! structured 3D metadata are still committed with a clear warning.

pub mod fbx;
pub mod gltf;
pub mod obj;
pub mod scene;
pub mod software_renderer;
pub mod stl;
pub mod text;
pub mod threemf;

use std::sync::Arc;
use std::time::Duration;

use inflow_domain::{limits, ErrorCode, IwError, Result};
use serde_json::Value;

use crate::contracts::{ParseInput, ParsedDocument, ParsedSnapshot, Parser, ParserCapabilities};
use crate::engines::{ModelSnapshotRenderer, SnapshotRenderOptions};

use self::scene::ModelScene;
use self::text::build_canonical_markdown_for_locale;

/// Stable parser id of the 3D model plugin.
pub const MODEL_3D_PARSER_ID: &str = "builtin.model_3d";
/// Stable parser version of the 3D model plugin.
pub const MODEL_3D_PARSER_VERSION: &str = "1";

const MODEL_3D_PRIORITY: i32 = 30;
const MODEL_3D_EXTENSIONS: [&str; 6] = [".fbx", ".glb", ".gltf", ".obj", ".stl", ".3mf"];
const MODEL_3D_MIME_PREFIXES: [&str; 1] = ["model/"];
const MODEL_3D_MIME_TYPES: [&str; 1] = ["application/vnd.ms-package.3dmanufacturing-3dmodel+xml"];

/// 3D model format parser backed by an injectable [`ModelSnapshotRenderer`].
#[derive(Clone)]
pub struct Model3dParser {
    renderer: Arc<dyn ModelSnapshotRenderer>,
    render_options: SnapshotRenderOptions,
    capabilities: ParserCapabilities,
    locale: inflow_domain::Locale,
}

impl Model3dParser {
    /// Build the parser with default render options (640px hero snapshot, 2x SSAA).
    pub fn try_new(renderer: Arc<dyn ModelSnapshotRenderer>) -> Result<Self> {
        Self::with_options(renderer, SnapshotRenderOptions::default())
    }

    /// Build the parser with explicit snapshot render options.
    pub fn with_options(
        renderer: Arc<dyn ModelSnapshotRenderer>,
        render_options: SnapshotRenderOptions,
    ) -> Result<Self> {
        if renderer.name().trim().is_empty() {
            return Err(IwError::validation(
                "model_renderer",
                "model renderer name must be non-empty text",
            ));
        }
        Ok(Self {
            renderer,
            render_options,
            capabilities: ParserCapabilities::new(MODEL_3D_PRIORITY)
                .with_extensions(MODEL_3D_EXTENSIONS)?
                .with_mime_prefixes(MODEL_3D_MIME_PREFIXES)?
                .with_mime_types(MODEL_3D_MIME_TYPES)?,
            locale: inflow_domain::Locale::ZhCn,
        })
    }

    /// Set the locale used when rendering canonical 3D overview Markdown.
    #[must_use]
    pub fn with_locale(mut self, locale: inflow_domain::Locale) -> Self {
        self.locale = locale;
        self
    }

    /// The injected snapshot renderer, exposed for status/diagnostics.
    #[must_use]
    pub fn renderer(&self) -> &dyn ModelSnapshotRenderer {
        self.renderer.as_ref()
    }
}

impl Parser for Model3dParser {
    fn id(&self) -> &str {
        MODEL_3D_PARSER_ID
    }

    fn version(&self) -> &str {
        MODEL_3D_PARSER_VERSION
    }

    fn capabilities(&self) -> &ParserCapabilities {
        &self.capabilities
    }

    fn parse(&self, input: &ParseInput) -> Result<ParsedDocument> {
        let format = detect_model_format(input)?;
        let scene = load_scene(format, input.data())?;

        let mut extra_warnings = Vec::new();
        let mut parsed_snapshots = Vec::new();
        let mut active_renderer: Option<&str> = None;

        if self.renderer.available() {
            match self
                .renderer
                .render_snapshots(&scene, Some(input), &self.render_options)
            {
                Ok(rendered) => {
                    active_renderer = Some(self.renderer.name());
                    for snap in rendered {
                        let parsed = ParsedSnapshot::new(
                            &snap.role,
                            &snap.kind,
                            &snap.mime_type,
                            snap.width,
                            snap.height,
                            snap.image_bytes,
                        )?
                        .with_metadata(snap.metadata);
                        parsed_snapshots.push(parsed);
                    }
                }
                Err(error) if error.code() == ErrorCode::ModelRenderFailed => {
                    extra_warnings.push(format!(
                        "snapshot rendering degraded ({}): model text and metadata were preserved",
                        error.message()
                    ));
                }
                Err(error) => return Err(error),
            }
        } else {
            extra_warnings.push("3D snapshot rendering is disabled".to_owned());
        }

        let (canonical_text, warnings) = build_canonical_markdown_for_locale(
            &scene,
            input.display_name(),
            &extra_warnings,
            self.locale,
        );
        let summary = scene.summary(active_renderer);
        let mut metadata = summary.to_json_map();
        metadata.insert("mime_type".to_owned(), Value::from(input.mime_type()));
        metadata.insert("size_bytes".to_owned(), Value::from(input.size_bytes()));
        metadata.insert(
            "snapshot_count".to_owned(),
            Value::from(parsed_snapshots.len() as u64),
        );

        let mut doc =
            ParsedDocument::new(canonical_text, MODEL_3D_PARSER_ID, MODEL_3D_PARSER_VERSION)?
                .with_metadata(metadata)
                .with_warnings(warnings)
                .with_snapshots(parsed_snapshots)
                .with_source_locator(input.source_locator());
        if let Some(title) = scene.title.as_deref() {
            doc = doc.with_title(Some(title));
        }
        Ok(doc)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ModelFormat {
    Fbx,
    Obj,
    Gltf,
    Stl,
    ThreeMf,
}

fn detect_model_format(input: &ParseInput) -> Result<ModelFormat> {
    match input.extension().as_str() {
        ".fbx" => return Ok(ModelFormat::Fbx),
        ".obj" => return Ok(ModelFormat::Obj),
        ".glb" | ".gltf" => return Ok(ModelFormat::Gltf),
        ".stl" => return Ok(ModelFormat::Stl),
        ".3mf" => return Ok(ModelFormat::ThreeMf),
        _ => {}
    }

    match input.mime_type() {
        "model/vnd.autodesk.fbx" | "model/fbx" => return Ok(ModelFormat::Fbx),
        "model/obj" => return Ok(ModelFormat::Obj),
        "model/gltf-binary" | "model/gltf+json" => return Ok(ModelFormat::Gltf),
        "model/stl" | "model/x.stl-binary" | "model/x.stl-ascii" => return Ok(ModelFormat::Stl),
        "model/3mf" | "application/vnd.ms-package.3dmanufacturing-3dmodel+xml" => {
            return Ok(ModelFormat::ThreeMf);
        }
        _ => {}
    }

    // Magic-byte sniffing fallback when MIME is generic `model/*` without known extension.
    let data = input.data();
    if data.starts_with(b"Kaydara FBX Binary  \0") {
        return Ok(ModelFormat::Fbx);
    }
    if data.len() >= 4 && &data[..4] == b"glTF" {
        return Ok(ModelFormat::Gltf);
    }
    if data.starts_with(b"PK\x03\x04") {
        return Ok(ModelFormat::ThreeMf);
    }
    Err(
        IwError::new(ErrorCode::UnsupportedFormat, "unsupported 3D model format")
            .with_detail("extension", input.extension())
            .with_detail("mime_type", input.mime_type()),
    )
}

fn load_scene(format: ModelFormat, data: &[u8]) -> Result<ModelScene> {
    match format {
        ModelFormat::Fbx => fbx::load_fbx(data),
        ModelFormat::Obj => obj::load_obj(data),
        ModelFormat::Gltf => gltf::load_gltf(data),
        ModelFormat::Stl => stl::load_stl(data),
        ModelFormat::ThreeMf => threemf::load_3mf(data),
    }
}

/// Build default render options from validated parsing settings values.
#[must_use]
pub fn render_options_for_settings(
    edge: u32,
    generate_contact_sheet: bool,
) -> SnapshotRenderOptions {
    SnapshotRenderOptions {
        width: edge.clamp(
            limits::MIN_SNAPSHOT_DIMENSION,
            limits::MAX_SNAPSHOT_DIMENSION,
        ),
        height: edge.clamp(
            limits::MIN_SNAPSHOT_DIMENSION,
            limits::MAX_SNAPSHOT_DIMENSION,
        ),
        supersample: 2,
        generate_contact_sheet,
        max_triangles: limits::MAX_MODEL_RENDER_TRIANGLES,
        timeout: Duration::from_secs(limits::DEFAULT_MODEL_RENDER_TIMEOUT_SECONDS),
    }
}
