//! Built-in pure-Rust CPU software rasterizer for deterministic 3D model snapshots.
//!
//! Design goals:
//! * zero GPU driver, windowing or external CLI requirements — runs identically
//!   on Windows desktops, VMs, RDP sessions and headless Linux CI;
//! * 100% deterministic pixel output for regression tests;
//! * clean studio presentation: auto-framed 3/4 camera, 2x SSAA anti-aliasing,
//!   3-point studio lighting + hemisphere ambient + rim light, bilinear embedded
//!   texture sampling, double-sided safe shading and soft floor contact shadow;
//! * skeleton wireframe fallback for animation-only / rig-only FBX assets;
//! * hard triangle-sampling and wall-clock deadline guards so gigantic models
//!   never stall the single-thread desktop worker.

use std::io::Cursor;
use std::time::{Duration, Instant};

use glam::{Mat4, Vec2, Vec3, Vec4};
use image::{ImageFormat, RgbaImage};
use inflow_domain::models::JsonMap;
use inflow_domain::{limits, ErrorCode, IwError, Result};
use serde_json::Value;

use crate::contracts::ParseInput;
use crate::engines::{ModelSnapshotRenderer, RenderedSnapshot, SnapshotRenderOptions};

use super::scene::{Aabb3, ModelMaterial, ModelScene, ModelTexture};

/// Name reported by the built-in CPU software snapshot renderer.
pub const SOFTWARE_RENDERER_NAME: &str = "builtin-software";
/// Name reported by the disabled null renderer.
pub const NULL_RENDERER_NAME: &str = "null";

const DEFAULT_FOV_DEG: f32 = 35.0;
const HERO_AZIMUTH_DEG: f32 = 38.0;
const HERO_ELEVATION_DEG: f32 = 22.0;

/// Built-in CPU software rasterizer implementing [`ModelSnapshotRenderer`].
#[derive(Debug, Clone, Copy, Default)]
pub struct SoftwareModelRenderer;

impl ModelSnapshotRenderer for SoftwareModelRenderer {
    fn name(&self) -> &str {
        SOFTWARE_RENDERER_NAME
    }

    fn available(&self) -> bool {
        true
    }

    fn render_snapshots(
        &self,
        scene: &ModelScene,
        _raw_input: Option<&ParseInput>,
        options: &SnapshotRenderOptions,
    ) -> Result<Vec<RenderedSnapshot>> {
        let start = Instant::now();
        let deadline = start + options.timeout.max(Duration::from_secs(1));
        let bounds = scene.framing_bounds();
        if !bounds.is_valid() {
            return Err(IwError::new(
                ErrorCode::ModelRenderFailed,
                "3D model has no finite bounding box to frame",
            )
            .with_detail("reason", "no_finite_bounds"));
        }

        let width = options.width.clamp(
            limits::MIN_SNAPSHOT_DIMENSION,
            limits::MAX_SNAPSHOT_DIMENSION,
        );
        let height = options.height.clamp(
            limits::MIN_SNAPSHOT_DIMENSION,
            limits::MAX_SNAPSHOT_DIMENSION,
        );
        let ss = u32::from(options.supersample.clamp(1, 2));
        let ss = if width * ss > limits::MAX_SNAPSHOT_DIMENSION
            || height * ss > limits::MAX_SNAPSHOT_DIMENSION
        {
            1
        } else {
            ss
        };

        let mut outputs = Vec::new();
        let (primary_rgba, sampled_tris) = render_view(
            scene,
            &bounds,
            CameraSpec::new(HERO_AZIMUTH_DEG, HERO_ELEVATION_DEG, DEFAULT_FOV_DEG),
            width,
            height,
            ss,
            options.max_triangles,
            deadline,
        )?;
        let primary_png = encode_png(&primary_rgba, width, height)?;
        let mut meta = scene.summary(Some(self.name())).to_json_map();
        meta.insert(
            "renderMs".to_owned(),
            Value::from(start.elapsed().as_millis() as u64),
        );
        meta.insert(
            "sampledTriangles".to_owned(),
            Value::from(sampled_tris as u64),
        );
        meta.insert("view".to_owned(), Value::String("hero_3_4".to_owned()));

        outputs.push(RenderedSnapshot {
            role: "primary".to_owned(),
            kind: "model_3d".to_owned(),
            image_bytes: primary_png,
            mime_type: "image/png".to_owned(),
            width,
            height,
            metadata: meta,
        });

        if options.generate_contact_sheet {
            let sheet_start = Instant::now();
            let tile_w = (width / 2).max(limits::MIN_SNAPSHOT_DIMENSION);
            let tile_h = (height / 2).max(limits::MIN_SNAPSHOT_DIMENSION);
            let sheet_w = tile_w * 2;
            let sheet_h = tile_h * 2;
            let views = [
                CameraSpec::new(38.0, 22.0, DEFAULT_FOV_DEG),
                CameraSpec::new(218.0, 22.0, DEFAULT_FOV_DEG),
                CameraSpec::new(90.0, 12.0, DEFAULT_FOV_DEG),
                CameraSpec::new(38.0, 56.0, DEFAULT_FOV_DEG),
            ];
            let mut sheet = vec![0u8; (sheet_w * sheet_h * 4) as usize];
            for (idx, cam) in views.into_iter().enumerate() {
                let (tile, _) = render_view(
                    scene,
                    &bounds,
                    cam,
                    tile_w,
                    tile_h,
                    1,
                    (options.max_triangles / 2).max(50_000),
                    deadline,
                )?;
                let ox = (idx as u32 % 2) * tile_w;
                let oy = (idx as u32 / 2) * tile_h;
                blit_tile(&mut sheet, sheet_w, &tile, tile_w, tile_h, ox, oy);
            }
            draw_sheet_dividers(&mut sheet, sheet_w, sheet_h);
            let sheet_png = encode_png(&sheet, sheet_w, sheet_h)?;
            let mut sheet_meta = JsonMap::new();
            sheet_meta.insert("renderer".to_owned(), Value::String(self.name().to_owned()));
            sheet_meta.insert(
                "renderMs".to_owned(),
                Value::from(sheet_start.elapsed().as_millis() as u64),
            );
            sheet_meta.insert("view".to_owned(), Value::String("turntable_2x2".to_owned()));
            outputs.push(RenderedSnapshot {
                role: "contact_sheet".to_owned(),
                kind: "model_3d".to_owned(),
                image_bytes: sheet_png,
                mime_type: "image/png".to_owned(),
                width: sheet_w,
                height: sheet_h,
                metadata: sheet_meta,
            });
        }

        Ok(outputs)
    }
}

/// Disabled snapshot renderer (`model_renderer = "off"`).
#[derive(Debug, Clone, Copy, Default)]
pub struct NullModelRenderer;

impl ModelSnapshotRenderer for NullModelRenderer {
    fn name(&self) -> &str {
        NULL_RENDERER_NAME
    }

    fn available(&self) -> bool {
        false
    }

    fn render_snapshots(
        &self,
        _scene: &ModelScene,
        _raw_input: Option<&ParseInput>,
        _options: &SnapshotRenderOptions,
    ) -> Result<Vec<RenderedSnapshot>> {
        Ok(Vec::new())
    }
}

#[derive(Debug, Clone, Copy)]
struct CameraSpec {
    azimuth_deg: f32,
    elevation_deg: f32,
    fov_deg: f32,
}

impl CameraSpec {
    const fn new(azimuth_deg: f32, elevation_deg: f32, fov_deg: f32) -> Self {
        Self {
            azimuth_deg,
            elevation_deg,
            fov_deg,
        }
    }
}

struct Framebuffer {
    width: u32,
    height: u32,
    color: Vec<u8>,
    depth: Vec<f32>,
}

impl Framebuffer {
    fn new_studio_backdrop(width: u32, height: u32) -> Self {
        let len = (width * height) as usize;
        let mut color = vec![0u8; len * 4];
        let cx = width as f32 * 0.5;
        let cy = height as f32 * 0.44;
        let inv_max = 1.0 / (cx * cx + cy * cy).sqrt().max(1.0);
        for y in 0..height {
            let dy = y as f32 - cy;
            let v = y as f32 / height.max(1) as f32;
            for x in 0..width {
                let dx = x as f32 - cx;
                let radial = ((dx * dx + dy * dy).sqrt() * inv_max).clamp(0.0, 1.0);
                // Soft neutral studio gradient readable on both light and dark UI cards.
                let t = (radial * 0.65 + v * 0.35).clamp(0.0, 1.0);
                let r = lerp_u8(245.0, 218.0, t);
                let g = lerp_u8(247.0, 224.0, t);
                let b = lerp_u8(250.0, 232.0, t);
                let idx = ((y * width + x) * 4) as usize;
                color[idx] = r;
                color[idx + 1] = g;
                color[idx + 2] = b;
                color[idx + 3] = 255;
            }
        }
        Self {
            width,
            height,
            color,
            depth: vec![1.0; len],
        }
    }

    fn downsample_2x(&self, target_w: u32, target_h: u32) -> Vec<u8> {
        let mut out = vec![0u8; (target_w * target_h * 4) as usize];
        for y in 0..target_h {
            let sy = y * 2;
            for x in 0..target_w {
                let sx = x * 2;
                let mut sum = [0u32; 4];
                for oy in 0..2 {
                    for ox in 0..2 {
                        let idx = (((sy + oy) * self.width + (sx + ox)) * 4) as usize;
                        sum[0] += u32::from(self.color[idx]);
                        sum[1] += u32::from(self.color[idx + 1]);
                        sum[2] += u32::from(self.color[idx + 2]);
                        sum[3] += u32::from(self.color[idx + 3]);
                    }
                }
                let dst = ((y * target_w + x) * 4) as usize;
                out[dst] = (sum[0] / 4) as u8;
                out[dst + 1] = (sum[1] / 4) as u8;
                out[dst + 2] = (sum[2] / 4) as u8;
                out[dst + 3] = (sum[3] / 4) as u8;
            }
        }
        out
    }
}

struct LightRig {
    eye: Vec3,
    key_dir: Vec3,
    fill_dir: Vec3,
    rim_dir: Vec3,
}

impl LightRig {
    fn for_camera(eye: Vec3, center: Vec3) -> Self {
        let forward = (center - eye).normalize_or_zero();
        let right = forward.cross(Vec3::Y).normalize_or_zero();
        let right = if right.length_squared() < 1e-4 {
            Vec3::X
        } else {
            right
        };
        let up = right.cross(forward).normalize_or_zero();
        Self {
            eye,
            key_dir: (right * 0.56 + up * 0.72 - forward * 0.42).normalize_or_zero(),
            fill_dir: (-right * 0.74 + up * 0.28 - forward * 0.48).normalize_or_zero(),
            rim_dir: (-right * 0.22 + up * 0.48 + forward * 0.85).normalize_or_zero(),
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn render_view(
    scene: &ModelScene,
    bounds: &Aabb3,
    camera: CameraSpec,
    out_w: u32,
    out_h: u32,
    ss: u32,
    max_triangles: usize,
    deadline: Instant,
) -> Result<(Vec<u8>, usize)> {
    let rw = out_w * ss;
    let rh = out_h * ss;
    let mut fb = Framebuffer::new_studio_backdrop(rw, rh);

    let center = bounds.center();
    let radius = bounds.radius().max(1e-4);
    let fov_rad = camera.fov_deg.to_radians();
    let dist = (radius / (fov_rad * 0.5).sin()) * 1.18;
    let az = camera.azimuth_deg.to_radians();
    let el = camera.elevation_deg.to_radians();
    let eye = center + Vec3::new(el.cos() * az.sin(), el.sin(), el.cos() * az.cos()) * dist;

    let view = look_at_rh(eye, center, Vec3::Y);
    let aspect = rw as f32 / rh.max(1) as f32;
    let near = (dist - radius * 2.4).max(dist * 0.01).max(1e-4);
    let far = dist + radius * 3.6;
    let proj = perspective_rh(fov_rad, aspect, near, far);
    let vp = proj * view;
    let lights = LightRig::for_camera(eye, center);

    // Subtle soft ground contact shadow projected on y = bounds.min.y.
    draw_ground_shadow(&mut fb, bounds, vp);

    let default_mat = ModelMaterial::default();
    let total_tris = scene.total_triangle_count as usize;
    let stride = if max_triangles > 0 && total_tris > max_triangles {
        total_tris.div_ceil(max_triangles)
    } else {
        1
    };

    let mut drawn_tris = 0usize;
    let mut visited_tris = 0usize;
    for mesh in &scene.meshes {
        let material = mesh
            .material_index
            .and_then(|idx| scene.materials.get(idx))
            .unwrap_or(&default_mat);
        let texture = if mesh.has_uv {
            material
                .base_color_texture
                .and_then(|idx| scene.textures.get(idx))
                .filter(|tex| tex.embedded && !tex.rgba.is_empty())
        } else {
            None
        };

        for &[i0, i1, i2] in &mesh.triangles {
            visited_tris += 1;
            if stride > 1 && !(visited_tris - 1).is_multiple_of(stride) {
                continue;
            }
            if drawn_tris.is_multiple_of(4096) && Instant::now() >= deadline {
                return Err(IwError::new(
                    ErrorCode::ModelRenderFailed,
                    "3D snapshot rendering exceeded the time budget",
                )
                .with_detail("reason", "timeout"));
            }
            let (Some(v0), Some(v1), Some(v2)) = (
                mesh.vertices.get(i0 as usize),
                mesh.vertices.get(i1 as usize),
                mesh.vertices.get(i2 as usize),
            ) else {
                continue;
            };
            rasterize_triangle(
                &mut fb,
                vp,
                &lights,
                material,
                texture,
                [v0, v1, v2],
                mesh.has_vertex_color,
            );
            drawn_tris += 1;
        }
    }

    // Skeleton-only fallback (e.g., animation-only FBX with 0 mesh triangles).
    if drawn_tris == 0 && !scene.bone_segments.is_empty() {
        draw_skeleton(&mut fb, &scene.bone_segments, vp, ss);
    }

    let pixels = if ss == 2 {
        fb.downsample_2x(out_w, out_h)
    } else {
        fb.color
    };
    Ok((pixels, drawn_tris))
}

fn draw_ground_shadow(fb: &mut Framebuffer, bounds: &Aabb3, vp: Mat4) {
    let base_center = Vec3::new(bounds.center().x, bounds.min.y, bounds.center().z);
    let clip = vp * Vec4::new(base_center.x, base_center.y, base_center.z, 1.0);
    if clip.w <= 1e-4 {
        return;
    }
    let ndc = clip.truncate() / clip.w;
    let sx = (ndc.x * 0.5 + 0.5) * fb.width as f32;
    let sy = (0.5 - ndc.y * 0.5) * fb.height as f32;

    let rx = (fb.width as f32 * 0.28).max(8.0);
    let ry = (fb.height as f32 * 0.085).max(4.0);
    let min_x = ((sx - rx).floor() as i32).max(0) as u32;
    let max_x = ((sx + rx).ceil() as i32).min(fb.width as i32 - 1).max(0) as u32;
    let min_y = ((sy - ry).floor() as i32).max(0) as u32;
    let max_y = ((sy + ry).ceil() as i32).min(fb.height as i32 - 1).max(0) as u32;

    for y in min_y..=max_y {
        let ny = (y as f32 - sy) / ry;
        let ny2 = ny * ny;
        for x in min_x..=max_x {
            let nx = (x as f32 - sx) / rx;
            let d2 = nx * nx + ny2;
            if d2 >= 1.0 {
                continue;
            }
            let falloff = (1.0 - d2).powi(2) * 0.16;
            let scale = 1.0 - falloff;
            let idx = ((y * fb.width + x) * 4) as usize;
            fb.color[idx] = (f32::from(fb.color[idx]) * scale) as u8;
            fb.color[idx + 1] = (f32::from(fb.color[idx + 1]) * scale) as u8;
            fb.color[idx + 2] = (f32::from(fb.color[idx + 2]) * scale) as u8;
        }
    }
}

fn rasterize_triangle(
    fb: &mut Framebuffer,
    vp: Mat4,
    lights: &LightRig,
    material: &ModelMaterial,
    texture: Option<&ModelTexture>,
    verts: [&super::scene::ModelVertex; 3],
    use_vertex_color: bool,
) {
    let c0 = vp
        * Vec4::new(
            verts[0].position.x,
            verts[0].position.y,
            verts[0].position.z,
            1.0,
        );
    let c1 = vp
        * Vec4::new(
            verts[1].position.x,
            verts[1].position.y,
            verts[1].position.z,
            1.0,
        );
    let c2 = vp
        * Vec4::new(
            verts[2].position.x,
            verts[2].position.y,
            verts[2].position.z,
            1.0,
        );
    if c0.w <= 1e-4 || c1.w <= 1e-4 || c2.w <= 1e-4 {
        return;
    }

    let inv_w0 = 1.0 / c0.w;
    let inv_w1 = 1.0 / c1.w;
    let inv_w2 = 1.0 / c2.w;

    let n0 = c0.truncate() * inv_w0;
    let n1 = c1.truncate() * inv_w1;
    let n2 = c2.truncate() * inv_w2;

    let wf = fb.width as f32;
    let hf = fb.height as f32;
    let s0 = Vec2::new((n0.x * 0.5 + 0.5) * wf, (0.5 - n0.y * 0.5) * hf);
    let s1 = Vec2::new((n1.x * 0.5 + 0.5) * wf, (0.5 - n1.y * 0.5) * hf);
    let s2 = Vec2::new((n2.x * 0.5 + 0.5) * wf, (0.5 - n2.y * 0.5) * hf);

    let area = edge_fn(s0, s1, s2);
    if !area.is_finite() || area.abs() < 1e-4 {
        return;
    }
    let inv_area = 1.0 / area;

    let min_x = s0.x.min(s1.x).min(s2.x).floor().max(0.0) as i32;
    let max_x = s0.x.max(s1.x).max(s2.x).ceil().min(wf - 1.0) as i32;
    let min_y = s0.y.min(s1.y).min(s2.y).floor().max(0.0) as i32;
    let max_y = s0.y.max(s1.y).max(s2.y).ceil().min(hf - 1.0) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }

    let p0_w = verts[0].position * inv_w0;
    let p1_w = verts[1].position * inv_w1;
    let p2_w = verts[2].position * inv_w2;

    let norm0_w = verts[0].normal * inv_w0;
    let norm1_w = verts[1].normal * inv_w1;
    let norm2_w = verts[2].normal * inv_w2;

    let uv0_w = verts[0].uv * inv_w0;
    let uv1_w = verts[1].uv * inv_w1;
    let uv2_w = verts[2].uv * inv_w2;

    let col0_w = verts[0].color * inv_w0;
    let col1_w = verts[1].color * inv_w1;
    let col2_w = verts[2].color * inv_w2;

    for py in min_y..=max_y {
        let p_y = py as f32 + 0.5;
        let row_offset = (py as u32 * fb.width) as usize;
        for px in min_x..=max_x {
            let p = Vec2::new(px as f32 + 0.5, p_y);
            let w0 = edge_fn(s1, s2, p) * inv_area;
            let w1 = edge_fn(s2, s0, p) * inv_area;
            let w2 = edge_fn(s0, s1, p) * inv_area;
            if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                continue;
            }

            let depth = w0 * n0.z + w1 * n1.z + w2 * n2.z;
            if !(0.0..=1.0).contains(&depth) {
                continue;
            }
            let pixel_idx = row_offset + px as usize;
            if depth >= fb.depth[pixel_idx] {
                continue;
            }

            let inv_w = w0 * inv_w0 + w1 * inv_w1 + w2 * inv_w2;
            if inv_w <= 1e-8 {
                continue;
            }
            let rec_w = 1.0 / inv_w;

            let mut albedo = material.base_color.truncate();
            let mut alpha = material.base_color.w;
            if let Some(tex) = texture {
                let uv = (uv0_w * w0 + uv1_w * w1 + uv2_w * w2) * rec_w;
                let sampled = tex.sample_rgba(uv);
                albedo *= sampled.truncate();
                alpha *= sampled.w;
            }
            if use_vertex_color {
                let vc = (col0_w * w0 + col1_w * w1 + col2_w * w2) * rec_w;
                albedo *= vc.truncate();
                alpha *= vc.w;
            }
            // Alpha cutout support (foliage/decals).
            if alpha < 0.25 {
                continue;
            }

            fb.depth[pixel_idx] = depth;
            let world_pos = (p0_w * w0 + p1_w * w1 + p2_w * w2) * rec_w;
            let mut normal = (norm0_w * w0 + norm1_w * w1 + norm2_w * w2).normalize_or_zero();
            if normal.length_squared() < 1e-4 {
                normal = Vec3::Y;
            }
            let view_dir = (lights.eye - world_pos).normalize_or_zero();
            if normal.dot(view_dir) < 0.0 {
                normal = -normal;
            }

            let lit = shade_studio(albedo, normal, view_dir, material, lights);
            let dst = pixel_idx * 4;
            fb.color[dst] = to_srgb_u8(lit.x);
            fb.color[dst + 1] = to_srgb_u8(lit.y);
            fb.color[dst + 2] = to_srgb_u8(lit.z);
            fb.color[dst + 3] = 255;
        }
    }
}

fn shade_studio(
    albedo: Vec3,
    normal: Vec3,
    view_dir: Vec3,
    material: &ModelMaterial,
    lights: &LightRig,
) -> Vec3 {
    // Convert rough sRGB material/texture color to approximate linear space.
    let base = Vec3::new(
        albedo.x.clamp(0.0, 1.0).powf(2.0),
        albedo.y.clamp(0.0, 1.0).powf(2.0),
        albedo.z.clamp(0.0, 1.0).powf(2.0),
    );
    let metal = material.metallic.clamp(0.0, 1.0);
    let rough = material.roughness.clamp(0.08, 1.0);
    let shininess = 4.0 + (1.0 - rough).powi(2) * 84.0;
    let spec_tint = Vec3::splat(0.18).lerp(base, metal);
    let diff_base = base * (1.0 - metal * 0.65);

    // Hemisphere ambient (soft sky + ground bounce).
    let hemi_t = (normal.y * 0.5 + 0.5).clamp(0.0, 1.0);
    let ambient = Vec3::new(0.19, 0.21, 0.24).lerp(Vec3::new(0.36, 0.38, 0.42), hemi_t) * diff_base;

    // 1. Key light (warm white)
    let ndl_key = normal.dot(lights.key_dir).max(0.0);
    let half_key = (lights.key_dir + view_dir).normalize_or_zero();
    let spec_key = normal.dot(half_key).max(0.0).powf(shininess) * (0.28 + 0.45 * (1.0 - rough));
    let key = (diff_base * ndl_key + spec_tint * spec_key) * Vec3::new(1.04, 1.00, 0.94) * 0.92;

    // 2. Fill light (cool soft sky)
    let ndl_fill = normal.dot(lights.fill_dir).max(0.0);
    let fill = diff_base * ndl_fill * Vec3::new(0.84, 0.90, 1.02) * 0.40;

    // 3. Rim backlight (separates dark meshes from background)
    let ndl_rim = normal.dot(lights.rim_dir).max(0.0);
    let fresnel = (1.0 - normal.dot(view_dir).clamp(0.0, 1.0)).powi(3);
    let rim = (diff_base * 0.4 + Vec3::splat(0.6))
        * (ndl_rim * 0.35 + fresnel * 0.32)
        * Vec3::new(0.95, 0.97, 1.02);

    let linear = ambient + key + fill + rim;
    // Soft Reinhard shoulder to avoid harsh blown-out highlights.
    linear / (Vec3::ONE + linear * 0.28)
}

fn draw_skeleton(fb: &mut Framebuffer, segments: &[super::scene::BoneSegment], vp: Mat4, ss: u32) {
    let line_radius = (2.2 * ss as f32).max(1.5);
    let joint_radius = (4.0 * ss as f32).max(3.0);
    let wf = fb.width as f32;
    let hf = fb.height as f32;

    for seg in segments {
        let c0 = vp * Vec4::new(seg.start.x, seg.start.y, seg.start.z, 1.0);
        let c1 = vp * Vec4::new(seg.end.x, seg.end.y, seg.end.z, 1.0);
        if c0.w <= 1e-4 || c1.w <= 1e-4 {
            continue;
        }
        let n0 = c0.truncate() / c0.w;
        let n1 = c1.truncate() / c1.w;
        let p0 = Vec2::new((n0.x * 0.5 + 0.5) * wf, (0.5 - n0.y * 0.5) * hf);
        let p1 = Vec2::new((n1.x * 0.5 + 0.5) * wf, (0.5 - n1.y * 0.5) * hf);
        draw_thick_line(fb, p0, p1, line_radius, [58, 102, 168]);
        draw_disc(fb, p0, joint_radius, [38, 72, 130]);
        draw_disc(fb, p1, joint_radius, [38, 72, 130]);
    }
}

fn draw_thick_line(fb: &mut Framebuffer, a: Vec2, b: Vec2, radius: f32, rgb: [u8; 3]) {
    let min_x = (a.x.min(b.x) - radius).floor().max(0.0) as u32;
    let max_x = (a.x.max(b.x) + radius).ceil().min((fb.width - 1) as f32) as u32;
    let min_y = (a.y.min(b.y) - radius).floor().max(0.0) as u32;
    let max_y = (a.y.max(b.y) + radius).ceil().min((fb.height - 1) as f32) as u32;
    let ab = b - a;
    let ab_len2 = ab.length_squared().max(1e-6);
    let r2 = radius * radius;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let p = Vec2::new(x as f32 + 0.5, y as f32 + 0.5);
            let t = ((p - a).dot(ab) / ab_len2).clamp(0.0, 1.0);
            let proj = a + ab * t;
            if (p - proj).length_squared() <= r2 {
                let idx = ((y * fb.width + x) * 4) as usize;
                fb.color[idx] = rgb[0];
                fb.color[idx + 1] = rgb[1];
                fb.color[idx + 2] = rgb[2];
                fb.color[idx + 3] = 255;
            }
        }
    }
}

fn draw_disc(fb: &mut Framebuffer, center: Vec2, radius: f32, rgb: [u8; 3]) {
    let min_x = (center.x - radius).floor().max(0.0) as u32;
    let max_x = (center.x + radius).ceil().min((fb.width - 1) as f32) as u32;
    let min_y = (center.y - radius).floor().max(0.0) as u32;
    let max_y = (center.y + radius).ceil().min((fb.height - 1) as f32) as u32;
    let r2 = radius * radius;
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let dx = x as f32 + 0.5 - center.x;
            let dy = y as f32 + 0.5 - center.y;
            if dx * dx + dy * dy <= r2 {
                let idx = ((y * fb.width + x) * 4) as usize;
                fb.color[idx] = rgb[0];
                fb.color[idx + 1] = rgb[1];
                fb.color[idx + 2] = rgb[2];
                fb.color[idx + 3] = 255;
            }
        }
    }
}

fn blit_tile(
    sheet: &mut [u8],
    sheet_w: u32,
    tile: &[u8],
    tile_w: u32,
    tile_h: u32,
    ox: u32,
    oy: u32,
) {
    let row_bytes = (tile_w * 4) as usize;
    for y in 0..tile_h {
        let src_start = (y * tile_w * 4) as usize;
        let dst_start = (((oy + y) * sheet_w + ox) * 4) as usize;
        sheet[dst_start..dst_start + row_bytes]
            .copy_from_slice(&tile[src_start..src_start + row_bytes]);
    }
}

fn draw_sheet_dividers(sheet: &mut [u8], w: u32, h: u32) {
    let mid_x = w / 2;
    let mid_y = h / 2;
    for y in 0..h {
        let idx = ((y * w + mid_x) * 4) as usize;
        sheet[idx..idx + 4].copy_from_slice(&[206, 212, 222, 255]);
    }
    for x in 0..w {
        let idx = ((mid_y * w + x) * 4) as usize;
        sheet[idx..idx + 4].copy_from_slice(&[206, 212, 222, 255]);
    }
}

fn encode_png(rgba: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let img = RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or_else(|| {
        IwError::new(
            ErrorCode::ModelRenderFailed,
            "rendered pixel buffer dimensions did not match",
        )
    })?;
    let mut cursor = Cursor::new(Vec::new());
    img.write_to(&mut cursor, ImageFormat::Png).map_err(|_| {
        IwError::new(
            ErrorCode::ModelRenderFailed,
            "failed to encode 3D snapshot PNG",
        )
    })?;
    Ok(cursor.into_inner())
}

#[inline]
fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize_or_zero();
    let s = f.cross(up).normalize_or_zero();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

#[inline]
fn perspective_rh(fov_y_rad: f32, aspect: f32, z_near: f32, z_far: f32) -> Mat4 {
    let (sin_fov, cos_fov) = (0.5 * fov_y_rad).sin_cos();
    let h = cos_fov / sin_fov.max(1e-6);
    let w = h / aspect.max(1e-6);
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

#[inline]
fn edge_fn(a: Vec2, b: Vec2, c: Vec2) -> f32 {
    (c.x - a.x) * (b.y - a.y) - (c.y - a.y) * (b.x - a.x)
}

#[inline]
fn lerp_u8(a: f32, b: f32, t: f32) -> u8 {
    (a + (b - a) * t).clamp(0.0, 255.0).round() as u8
}

#[inline]
fn to_srgb_u8(linear: f32) -> u8 {
    let gamma = linear.clamp(0.0, 1.0).powf(1.0 / 2.0);
    (gamma * 255.0).clamp(0.0, 255.0).round() as u8
}
