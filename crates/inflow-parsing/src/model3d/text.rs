//! Canonical searchable Markdown generator for parsed 3D models.
//!
//! Converts [`ModelScene`] into deterministic, human-readable Markdown so 3D
//! assets participate fully in FTS5 trigram search, vector embeddings,
//! deterministic classification and the Agent semantic/narrative pipeline.

use std::fmt::Write as _;

use inflow_domain::{limits, redact_sensitive};

use crate::text::clamp_text;

use super::scene::ModelScene;

/// Render a structured, bounded canonical Markdown document for `scene`.
pub fn build_canonical_markdown(
    scene: &ModelScene,
    display_name: &str,
    extra_warnings: &[String],
) -> (String, Vec<String>) {
    let mut warnings = scene.warnings.clone();
    warnings.extend(extra_warnings.iter().cloned());

    let heading = scene
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(display_name);
    let safe_heading = redact_sensitive(heading, limits::MAX_TITLE_LENGTH);

    let mut out = String::with_capacity(2048);
    let _ = writeln!(out, "# {safe_heading}\n");

    // 1. Overview
    let _ = writeln!(out, "## 模型概览");
    let _ = writeln!(out, "- 格式：{}", scene.format_label);
    if let Some(generator) = scene.generator.as_deref() {
        let _ = writeln!(out, "- 制作工具：{}", redact_sensitive(generator, 200));
    }
    if let Some(author) = scene.author.as_deref() {
        let _ = writeln!(out, "- 作者：{}", redact_sensitive(author, 200));
    }
    let _ = writeln!(
        out,
        "- 拓扑：{} 个网格 · {} 顶点 · {} 三角面",
        scene.meshes.len(),
        format_count(scene.total_vertex_count),
        format_count(scene.total_triangle_count),
    );
    let bounds = scene.world_bounds();
    if bounds.is_valid() {
        let size = bounds.size();
        let mut axis_note = String::new();
        if let Some(axis) = scene.original_up_axis.as_deref() {
            let _ = write!(axis_note, "原坐标系：{axis}");
        }
        if let Some(unit) = scene.original_unit.as_deref() {
            if !axis_note.is_empty() {
                axis_note.push('，');
            }
            let _ = write!(axis_note, "原单位：{unit}");
        }
        if axis_note.is_empty() {
            let _ = writeln!(
                out,
                "- 尺寸（归一化）：{:.3} × {:.3} × {:.3} m",
                size.x, size.y, size.z
            );
        } else {
            let _ = writeln!(
                out,
                "- 尺寸（归一化）：{:.3} × {:.3} × {:.3} m（{axis_note}）",
                size.x, size.y, size.z
            );
        }
    }
    let _ = writeln!(
        out,
        "- 材质与贴图：{} 个材质 · {} 张贴图（内嵌 {} 张，外链 {} 张）",
        scene.materials.len(),
        scene.textures.len(),
        scene.embedded_texture_count(),
        scene.external_texture_count,
    );
    if !scene.bone_names.is_empty()
        || !scene.animations.is_empty()
        || !scene.blend_shape_names.is_empty()
    {
        let _ = writeln!(
            out,
            "- 骨骼与动画：{} 根骨骼 · {} 段动画 · {} 个形态键",
            scene.bone_names.len(),
            scene.animations.len(),
            scene.blend_shape_names.len(),
        );
    }
    if scene.camera_count > 0 || scene.light_count > 0 {
        let _ = writeln!(
            out,
            "- 场景辅助：{} 台相机 · {} 盏灯光",
            scene.camera_count, scene.light_count
        );
    }

    // 2. Named scene nodes
    if !scene.nodes.is_empty() {
        let _ = writeln!(out, "\n## 场景层级与对象");
        let limit = limits::MAX_MODEL_NODES_IN_TEXT;
        for node in scene.nodes.iter().take(limit) {
            let indent = "  ".repeat(usize::from(node.depth.min(6) as u8));
            let safe_name = redact_sensitive(&node.name, 160);
            if node.triangle_count > 0 {
                let _ = writeln!(
                    out,
                    "{indent}- {safe_name} [{}] ({} 面)",
                    node.kind,
                    format_count(node.triangle_count)
                );
            } else {
                let _ = writeln!(out, "{indent}- {safe_name} [{}]", node.kind);
            }
        }
        if scene.nodes.len() > limit {
            let omitted = scene.nodes.len() - limit;
            let _ = writeln!(out, "- … 其余 {omitted} 个节点已省略");
            warnings.push(format!(
                "scene node list truncated at {limit} entries ({omitted} omitted)"
            ));
        }
    }

    // 3. Materials & textures
    if !scene.materials.is_empty() {
        let _ = writeln!(out, "\n## 材质与纹理");
        let limit = limits::MAX_MODEL_MATERIALS_IN_TEXT;
        for material in scene.materials.iter().take(limit) {
            let safe_name = redact_sensitive(&material.name, 160);
            let hex = color_hex(material.base_color);
            let tex_note = material
                .base_color_texture
                .and_then(|idx| scene.textures.get(idx))
                .map(|tex| {
                    let tag = if tex.embedded { "embedded" } else { "external" };
                    format!(", texture: {} [{tag}]", redact_sensitive(&tex.name, 120))
                })
                .unwrap_or_default();
            let _ = writeln!(
                out,
                "- {safe_name} (color: {hex}, metallic: {:.2}, roughness: {:.2}{tex_note})",
                material.metallic, material.roughness
            );
        }
        if scene.materials.len() > limit {
            let omitted = scene.materials.len() - limit;
            let _ = writeln!(out, "- … 其余 {omitted} 个材质已省略");
            warnings.push(format!(
                "material list truncated at {limit} entries ({omitted} omitted)"
            ));
        }
    }

    // 4. Animations & blend shapes
    if !scene.animations.is_empty() {
        let _ = writeln!(out, "\n## 动画片段");
        let limit = limits::MAX_MODEL_ANIMATIONS_IN_TEXT;
        for anim in scene.animations.iter().take(limit) {
            let safe_name = redact_sensitive(&anim.name, 160);
            match anim.fps {
                Some(fps) => {
                    let _ = writeln!(
                        out,
                        "- {safe_name} ({:.2}s, {:.1} fps)",
                        anim.duration_seconds, fps
                    );
                }
                None => {
                    let _ = writeln!(out, "- {safe_name} ({:.2}s)", anim.duration_seconds);
                }
            }
        }
        if scene.animations.len() > limit {
            let omitted = scene.animations.len() - limit;
            let _ = writeln!(out, "- … 其余 {omitted} 段动画已省略");
            warnings.push(format!(
                "animation list truncated at {limit} entries ({omitted} omitted)"
            ));
        }
    }

    if !scene.blend_shape_names.is_empty() {
        let _ = writeln!(out, "\n## 形态键（Blend Shapes）");
        let limit = 60usize;
        let preview: Vec<String> = scene
            .blend_shape_names
            .iter()
            .take(limit)
            .map(|name| redact_sensitive(name, 80))
            .collect();
        let _ = writeln!(out, "{}", preview.join("、"));
        if scene.blend_shape_names.len() > limit {
            let _ = writeln!(
                out,
                "… 其余 {} 个形态键已省略",
                scene.blend_shape_names.len() - limit
            );
        }
    }

    let (clamped, final_warnings) = clamp_text(out.trim_end(), warnings);
    (clamped, final_warnings)
}

fn color_hex(color: glam::Vec4) -> String {
    let r = (color.x.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (color.y.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (color.z.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}
