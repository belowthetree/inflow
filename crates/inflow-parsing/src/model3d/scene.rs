//! Unified 3D model intermediate scene representation (IR).
//!
//! Format loaders (`fbx`, `gltf`, `stl`, `threemf`) normalize all loaded models
//! into a single right-handed Y-up meter-scale [`ModelScene`]. Both the
//! canonical Markdown text generator and the built-in CPU software snapshot
//! renderer consume this IR directly, so adding a new 3D format requires zero
//! changes to rendering or text indexing.

use glam::{Vec2, Vec3, Vec4};
use inflow_domain::limits;
use inflow_domain::models::JsonMap;
use serde::{Deserialize, Serialize};

/// Axis-aligned bounding box in normalized world space (right-handed Y-up, meters).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Aabb3 {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb3 {
    #[must_use]
    pub fn empty() -> Self {
        Self {
            min: Vec3::splat(f32::INFINITY),
            max: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    pub fn extend(&mut self, point: Vec3) {
        if !point.is_finite() {
            return;
        }
        self.min = self.min.min(point);
        self.max = self.max.max(point);
    }

    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.min.is_finite()
            && self.max.is_finite()
            && self.min.x <= self.max.x
            && self.min.y <= self.max.y
            && self.min.z <= self.max.z
    }

    #[must_use]
    pub fn size(&self) -> Vec3 {
        if self.is_valid() {
            self.max - self.min
        } else {
            Vec3::ZERO
        }
    }

    #[must_use]
    pub fn center(&self) -> Vec3 {
        if self.is_valid() {
            (self.min + self.max) * 0.5
        } else {
            Vec3::ZERO
        }
    }

    #[must_use]
    pub fn radius(&self) -> f32 {
        if self.is_valid() {
            (self.size() * 0.5).length()
        } else {
            0.0
        }
    }
}

/// One vertex in normalized world space.
#[derive(Debug, Clone, Copy)]
pub struct ModelVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
    pub color: Vec4,
}

/// One triangulated sub-mesh bound to an optional material.
#[derive(Debug, Clone)]
pub struct ModelMesh {
    pub name: String,
    pub vertices: Vec<ModelVertex>,
    pub triangles: Vec<[u32; 3]>,
    pub material_index: Option<usize>,
    pub has_uv: bool,
    pub has_vertex_color: bool,
}

/// Decoded RGBA8 albedo texture kept within [`limits::MAX_MODEL_TEXTURE_DIMENSION`].
#[derive(Debug, Clone)]
pub struct ModelTexture {
    pub name: String,
    pub embedded: bool,
    pub width: u32,
    pub height: u32,
    /// Tightly packed row-major RGBA8 pixels (`width * height * 4`). Empty if external/unloaded.
    pub rgba: Vec<u8>,
}

impl ModelTexture {
    /// Bilinear texture lookup with repeat wrapping and linear sRGB decode.
    #[must_use]
    pub fn sample_rgba(&self, uv: Vec2) -> Vec4 {
        if self.width == 0
            || self.height == 0
            || self.rgba.len() < (self.width * self.height * 4) as usize
        {
            return Vec4::ONE;
        }
        let u = uv.x.rem_euclid(1.0);
        let v = (1.0 - uv.y).rem_euclid(1.0);
        let fx = u * (self.width as f32 - 1.0).max(0.0);
        let fy = v * (self.height as f32 - 1.0).max(0.0);
        let x0 = (fx.floor() as u32).min(self.width - 1);
        let y0 = (fy.floor() as u32).min(self.height - 1);
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let tx = fx - x0 as f32;
        let ty = fy - y0 as f32;

        let c00 = self.pixel(x0, y0);
        let c10 = self.pixel(x1, y0);
        let c01 = self.pixel(x0, y1);
        let c11 = self.pixel(x1, y1);

        let top = c00.lerp(c10, tx);
        let bottom = c01.lerp(c11, tx);
        top.lerp(bottom, ty)
    }

    #[inline]
    fn pixel(&self, x: u32, y: u32) -> Vec4 {
        let idx = ((y * self.width + x) * 4) as usize;
        Vec4::new(
            f32::from(self.rgba[idx]) / 255.0,
            f32::from(self.rgba[idx + 1]) / 255.0,
            f32::from(self.rgba[idx + 2]) / 255.0,
            f32::from(self.rgba[idx + 3]) / 255.0,
        )
    }
}

/// Simplified PBR/studio material properties.
#[derive(Debug, Clone)]
pub struct ModelMaterial {
    pub name: String,
    pub base_color: Vec4,
    pub metallic: f32,
    pub roughness: f32,
    pub double_sided: bool,
    pub base_color_texture: Option<usize>,
}

impl Default for ModelMaterial {
    fn default() -> Self {
        Self {
            name: "Default".to_owned(),
            // Clean neutral studio clay tone so untextured STL/OBJ/FBX models read crisply.
            base_color: Vec4::new(0.76, 0.79, 0.83, 1.0),
            metallic: 0.08,
            roughness: 0.55,
            double_sided: true,
            base_color_texture: None,
        }
    }
}

/// Hierarchical scene node entry captured for canonical search text.
#[derive(Debug, Clone)]
pub struct ModelNodeInfo {
    pub name: String,
    pub depth: u32,
    pub kind: &'static str,
    pub triangle_count: u64,
}

/// Named animation clip/stack summary.
#[derive(Debug, Clone)]
pub struct ModelAnimationInfo {
    pub name: String,
    pub duration_seconds: f64,
    pub fps: Option<f64>,
}

/// One bone segment in world space, used to render skeleton-only animation FBX files.
#[derive(Debug, Clone, Copy)]
pub struct BoneSegment {
    pub start: Vec3,
    pub end: Vec3,
}

/// Complete normalized 3D scene produced by a format loader.
#[derive(Debug, Clone, Default)]
pub struct ModelScene {
    pub format_label: String,
    pub title: Option<String>,
    pub generator: Option<String>,
    pub author: Option<String>,
    pub original_up_axis: Option<String>,
    pub original_unit: Option<String>,
    pub nodes: Vec<ModelNodeInfo>,
    pub meshes: Vec<ModelMesh>,
    pub materials: Vec<ModelMaterial>,
    pub textures: Vec<ModelTexture>,
    pub animations: Vec<ModelAnimationInfo>,
    pub bone_names: Vec<String>,
    pub bone_segments: Vec<BoneSegment>,
    pub blend_shape_names: Vec<String>,
    pub camera_count: u32,
    pub light_count: u32,
    pub external_texture_count: u32,
    pub total_vertex_count: u64,
    pub total_triangle_count: u64,
    pub warnings: Vec<String>,
}

impl ModelScene {
    /// Compute the exact world-space bounding box over all finite mesh vertices
    /// (falling back to skeleton joints for animation-only FBX models).
    #[must_use]
    pub fn world_bounds(&self) -> Aabb3 {
        let mut bounds = Aabb3::empty();
        for mesh in &self.meshes {
            for vertex in &mesh.vertices {
                bounds.extend(vertex.position);
            }
        }
        if !bounds.is_valid() {
            for seg in &self.bone_segments {
                bounds.extend(seg.start);
                bounds.extend(seg.end);
            }
        }
        bounds
    }

    /// Compute a quantile-robust bounding box (1%..99%) when enough vertices exist,
    /// protecting framing against single stray outlier vertices far from the model.
    #[must_use]
    pub fn framing_bounds(&self) -> Aabb3 {
        let raw = self.world_bounds();
        if !raw.is_valid() {
            return raw;
        }
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        let mut zs = Vec::new();
        let total = self.total_vertex_count as usize;
        let stride = (total / 12_000).max(1);
        let mut seen = 0usize;
        for mesh in &self.meshes {
            for vertex in &mesh.vertices {
                if seen.is_multiple_of(stride) && vertex.position.is_finite() {
                    xs.push(vertex.position.x);
                    ys.push(vertex.position.y);
                    zs.push(vertex.position.z);
                }
                seen += 1;
            }
        }
        if xs.len() < 64 {
            return raw;
        }
        let robust = Aabb3 {
            min: Vec3::new(
                quantile(&mut xs, 0.01),
                quantile(&mut ys, 0.01),
                quantile(&mut zs, 0.01),
            ),
            max: Vec3::new(
                quantile(&mut xs, 0.99),
                quantile(&mut ys, 0.99),
                quantile(&mut zs, 0.99),
            ),
        };
        if !robust.is_valid() {
            return raw;
        }
        let raw_r = raw.radius();
        let rob_r = robust.radius();
        // Only trim outliers when extreme vertices blow up the bounding radius > 2.5x.
        if rob_r > 1e-4 && raw_r > rob_r * 2.5 {
            robust
        } else {
            raw
        }
    }

    /// True if the scene holds neither drawable triangles nor skeleton/nodes/animations.
    #[must_use]
    pub fn is_effectively_empty(&self) -> bool {
        self.total_triangle_count == 0
            && self.bone_segments.is_empty()
            && self.bone_names.is_empty()
            && self.animations.is_empty()
            && self.nodes.is_empty()
    }

    /// Number of embedded textures that were successfully decoded.
    #[must_use]
    pub fn embedded_texture_count(&self) -> u32 {
        self.textures
            .iter()
            .filter(|tex| tex.embedded && !tex.rgba.is_empty())
            .count() as u32
    }

    /// Build the serializable summary stored on snapshot metadata and `ParsedDocument.metadata`.
    #[must_use]
    pub fn summary(&self, renderer: Option<&str>) -> ModelSceneSummary {
        let bounds = self.world_bounds();
        let dimensions = bounds.is_valid().then(|| {
            let size = bounds.size();
            [round3(size.x), round3(size.y), round3(size.z)]
        });
        ModelSceneSummary {
            model_format: self.format_label.clone(),
            mesh_count: self.meshes.len() as u32,
            vertex_count: self.total_vertex_count,
            triangle_count: self.total_triangle_count,
            material_count: self.materials.len() as u32,
            texture_count: self.textures.len() as u32,
            embedded_texture_count: self.embedded_texture_count(),
            bone_count: self.bone_names.len() as u32,
            animation_count: self.animations.len() as u32,
            dimensions,
            generator: self.generator.clone(),
            renderer: renderer.map(str::to_owned),
        }
    }
}

/// Structured 3D summary persisted in `item_snapshots.meta_json` and hydrated into desktop DTOs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelSceneSummary {
    pub model_format: String,
    pub mesh_count: u32,
    pub vertex_count: u64,
    pub triangle_count: u64,
    pub material_count: u32,
    pub texture_count: u32,
    pub embedded_texture_count: u32,
    pub bone_count: u32,
    pub animation_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renderer: Option<String>,
}

impl ModelSceneSummary {
    /// Convert into a JSON map for `ParsedSnapshot::with_metadata`.
    #[must_use]
    pub fn to_json_map(&self) -> JsonMap {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::Object(map)) => map,
            _ => JsonMap::new(),
        }
    }
}

/// Decode an embedded texture image from memory while bounding its dimensions.
pub fn decode_embedded_texture(name: String, raw_bytes: &[u8]) -> Option<ModelTexture> {
    if raw_bytes.is_empty() || raw_bytes.len() > 32 * 1024 * 1024 {
        return None;
    }
    let decoded = image::load_from_memory(raw_bytes).ok()?;
    let max_edge = limits::MAX_MODEL_TEXTURE_DIMENSION;
    let bounded = if decoded.width() > max_edge || decoded.height() > max_edge {
        decoded.thumbnail(max_edge, max_edge)
    } else {
        decoded
    };
    let rgba = bounded.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(ModelTexture {
        name,
        embedded: true,
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Strip directory prefixes from untrusted texture/asset filenames so paths never leak.
#[must_use]
pub fn safe_basename(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    trimmed
        .rsplit(['\\', '/'])
        .find(|segment| !segment.is_empty())
        .unwrap_or(trimmed)
        .to_owned()
}

/// Compute flat face normals for vertices that lack valid normals.
pub fn compute_missing_normals(vertices: &mut [ModelVertex], triangles: &[[u32; 3]]) {
    let mut accum = vec![Vec3::ZERO; vertices.len()];
    for &[i0, i1, i2] in triangles {
        let (Some(v0), Some(v1), Some(v2)) = (
            vertices.get(i0 as usize),
            vertices.get(i1 as usize),
            vertices.get(i2 as usize),
        ) else {
            continue;
        };
        let n = (v1.position - v0.position).cross(v2.position - v0.position);
        if n.length_squared() > 1e-12 && n.is_finite() {
            accum[i0 as usize] += n;
            accum[i1 as usize] += n;
            accum[i2 as usize] += n;
        }
    }
    for (vertex, acc) in vertices.iter_mut().zip(accum) {
        if !vertex.normal.is_finite() || vertex.normal.length_squared() < 1e-6 {
            let len = acc.length();
            vertex.normal = if len > 1e-6 { acc / len } else { Vec3::Y };
        }
    }
}

fn quantile(values: &mut [f32], q: f32) -> f32 {
    values.sort_by(|a, b| a.total_cmp(b));
    let idx = ((values.len().saturating_sub(1)) as f32 * q).round() as usize;
    values[idx.min(values.len() - 1)]
}

fn round3(value: f32) -> f32 {
    if value.is_finite() {
        (value * 1000.0).round() / 1000.0
    } else {
        0.0
    }
}
