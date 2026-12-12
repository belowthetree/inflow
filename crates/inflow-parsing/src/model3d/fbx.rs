//! Pure-Rust FBX (Binary & ASCII, v5.8–6.x & 7.1–7.7) loader backed by `fbx-rs`.
//!
//! Safety guarantees:
//! * `#![forbid(unsafe_code)]` pure-Rust parsing with no C/FFI surface;
//! * explicit `fbx_rs::Limits` enforce input size, decompressed size, and
//!   allocation envelopes before allocations happen;
//! * embedded textures are decoded strictly from in-memory bytes; external paths
//!   recorded in FBX files are never resolved against the local filesystem;
//! * coordinates and units are normalized to right-handed Y-up meters;
//! * bone hierarchies are extracted even when a file carries 0 mesh faces
//!   (animation-only FBX).

use std::collections::{BTreeMap, HashSet};

use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use inflow_domain::{limits, ErrorCode, IwError, Result};

use super::scene::{
    compute_missing_normals, decode_embedded_texture, safe_basename, BoneSegment,
    ModelAnimationInfo, ModelMaterial, ModelMesh, ModelNodeInfo, ModelScene, ModelTexture,
    ModelVertex,
};

/// Parse an in-memory FBX file (Binary or ASCII) via pure-Rust `fbx-rs`.
pub fn load_fbx(data: &[u8]) -> Result<ModelScene> {
    if data.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model input is empty",
        ));
    }

    let parse_limits = fbx_rs::Limits {
        max_input_bytes: limits::MAX_MODEL_INPUT_BYTES,
        max_decompressed_bytes: limits::MAX_MODEL_DECODE_MEMORY_BYTES,
        max_allocation: limits::MAX_MODEL_DECODE_MEMORY_BYTES,
        max_depth: 512,
        ..Default::default()
    };

    let fbx_scene = fbx_rs::load_with_limits(data, &fbx_rs::LoadOptions::default(), &parse_limits)
        .map_err(map_fbx_error)?;
    extract_scene(&fbx_scene)
}

fn extract_scene(fbx_scene: &fbx_rs::Scene) -> Result<ModelScene> {
    let settings = fbx_scene.settings();
    let mut scene = ModelScene {
        format_label: format_label_for(settings),
        generator: extract_generator(settings),
        original_up_axis: settings.original_axis_up().map(axis_label),
        original_unit: unit_label(settings.original_unit_meters()),
        camera_count: fbx_scene.cameras().len() as u32,
        light_count: fbx_scene.lights().len() as u32,
        ..ModelScene::default()
    };

    // 1. Decode embedded textures (never read external filesystem paths).
    let mut decoded_textures = 0usize;
    for texture in fbx_scene.textures() {
        let name = texture_display_name(texture);
        let raw_blob = resolve_embedded_texture_bytes(fbx_scene, texture);
        let tex = if let Some(bytes) = raw_blob {
            if decoded_textures < limits::MAX_MODEL_TEXTURES_DECODED {
                if let Some(decoded) = decode_embedded_texture(name.clone(), bytes) {
                    decoded_textures += 1;
                    decoded
                } else {
                    ModelTexture {
                        name,
                        embedded: true,
                        width: 0,
                        height: 0,
                        rgba: Vec::new(),
                    }
                }
            } else {
                ModelTexture {
                    name,
                    embedded: true,
                    width: 0,
                    height: 0,
                    rgba: Vec::new(),
                }
            }
        } else {
            if !texture.is_layered() {
                scene.external_texture_count += 1;
            }
            ModelTexture {
                name,
                embedded: false,
                width: 0,
                height: 0,
                rgba: Vec::new(),
            }
        };
        scene.textures.push(tex);
    }
    if scene.external_texture_count > 0 {
        scene.warnings.push(format!(
            "{} external texture(s) are not embedded; rendered using material colors",
            scene.external_texture_count
        ));
    }

    // 2. Extract materials (indices correspond 1:1 with `fbx_scene.materials()`).
    for material in fbx_scene.materials() {
        scene
            .materials
            .push(extract_material(material, scene.textures.len()));
    }

    // 3. Extract animations and blend shapes.
    let fps = settings.frames_per_second();
    for stack in fbx_scene.animation_stacks() {
        let name = non_empty_or(&stack.name, "Take");
        let duration = (stack.time_end - stack.time_begin).max(0.0);
        scene.animations.push(ModelAnimationInfo {
            name,
            duration_seconds: duration,
            fps: (fps > 0.0 && fps.is_finite()).then_some(fps),
        });
    }

    let mut seen_blend_shapes = HashSet::new();
    for blend in fbx_scene.blend_shapes() {
        let name = blend.name.trim();
        if !name.is_empty() && seen_blend_shapes.insert(name.to_owned()) {
            scene.blend_shape_names.push(name.to_owned());
        }
    }

    // 4. Precompute node depths (nodes are ordered by hierarchy depth, root at 0).
    let nodes = fbx_scene.nodes();
    let mut depths = vec![0u32; nodes.len()];
    for (idx, node) in nodes.iter().enumerate() {
        if let Some(parent_idx) = node.parent() {
            if parent_idx < depths.len() {
                depths[idx] = depths[parent_idx].saturating_add(1);
            }
        }
    }

    // 5. Walk nodes: record hierarchy, skeleton segments and world-space meshes.
    let mut seen_bones = HashSet::new();
    for (idx, node) in nodes.iter().enumerate() {
        if idx == 0 && node.parent().is_none() {
            // Synthetic FBX root node.
            continue;
        }
        let node_name = non_empty_or(node.name(), "Node");
        let node_kind = if node.mesh().is_some() {
            "mesh"
        } else if node.bone().is_some() {
            "bone"
        } else if node.camera().is_some() {
            "camera"
        } else if node.light().is_some() {
            "light"
        } else {
            "group"
        };

        if node.bone().is_some() {
            if seen_bones.insert(node_name.clone()) {
                scene.bone_names.push(node_name.clone());
            }
            if let Some(parent_idx) = node.parent() {
                if parent_idx > 0 {
                    if let Some(parent) = nodes.get(parent_idx) {
                        let start = matrix_translation(parent.node_to_world());
                        let end = matrix_translation(node.node_to_world());
                        if start.is_finite()
                            && end.is_finite()
                            && (end - start).length_squared() > 1e-8
                        {
                            scene.bone_segments.push(BoneSegment { start, end });
                        }
                    }
                }
            }
        }

        let mut node_triangles = 0u64;
        if let Some(mesh_idx) = node.mesh() {
            if let Some(mesh) = fbx_scene.meshes().get(mesh_idx) {
                node_triangles = extract_node_mesh(node, mesh, &node_name, &mut scene)?;
            }
        }

        scene.nodes.push(ModelNodeInfo {
            name: node_name,
            depth: depths[idx],
            kind: node_kind,
            triangle_count: node_triangles,
        });
    }

    if scene.is_effectively_empty() {
        return Err(IwError::new(
            ErrorCode::Model3dEmpty,
            "3D model contains no geometry, skeleton or scene metadata",
        ));
    }

    Ok(scene)
}

fn extract_node_mesh(
    node: &fbx_rs::Node,
    mesh: &fbx_rs::Mesh,
    node_name: &str,
    scene: &mut ModelScene,
) -> Result<u64> {
    let tri_corners = mesh.triangles();
    if tri_corners.len() < 3 {
        return Ok(0);
    }

    let world_mat = fbx_mat4(node.geometry_to_world());
    let normal_mat = normal_matrix_from(world_mat);
    let positions = mesh.positions();
    let normals = mesh.normals();
    let uv_attr = mesh.uv_sets().first().map(fbx_rs::UvSet::uv);
    let color_attr = mesh.color_sets().first().map(fbx_rs::ColorSet::color);
    let faces = mesh.faces();
    let face_materials = mesh.face_material();

    // Group triangles by resolved scene material index so each sub-mesh binds cleanly.
    let mut grouped: BTreeMap<Option<usize>, Vec<[u32; 3]>> = BTreeMap::new();
    for &chunk in tri_corners.as_chunks::<3>().0 {
        let corners = [chunk[0], chunk[1], chunk[2]];
        let mat_slot = triangle_material_slot(corners[0], faces, face_materials);
        let mat_idx = resolve_part_material(node, mesh, mat_slot, scene.materials.len());
        grouped.entry(mat_idx).or_default().push(corners);
    }

    let mut total_added_tris = 0u64;
    for (part_ord, (material_index, tri_list)) in grouped.into_iter().enumerate() {
        let mut vertices = Vec::with_capacity(tri_list.len().saturating_mul(3));
        let mut triangles = Vec::with_capacity(tri_list.len());

        for corners in tri_list {
            if scene.total_vertex_count as usize + vertices.len() + 3 > limits::MAX_MODEL_VERTICES {
                return Err(IwError::new(
                    ErrorCode::Model3dTooComplex,
                    "3D model exceeds the maximum supported vertex count",
                )
                .with_detail("max_vertices", limits::MAX_MODEL_VERTICES));
            }

            let mut tri_indices = [0u32; 3];
            let mut valid = true;
            let mut corner_verts = [ModelVertex {
                position: Vec3::ZERO,
                normal: Vec3::ZERO,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            }; 3];

            for (slot, &corner) in corners.iter().enumerate() {
                let c = corner as usize;
                let Some(raw_pos) = positions.get(c) else {
                    valid = false;
                    break;
                };
                let pos = world_mat.transform_point3(Vec3::new(
                    raw_pos[0] as f32,
                    raw_pos[1] as f32,
                    raw_pos[2] as f32,
                ));
                if !pos.is_finite() {
                    valid = false;
                    break;
                }

                let normal = normals
                    .and_then(|attr| attr.get(c))
                    .map(|n| Vec3::new(n[0] as f32, n[1] as f32, n[2] as f32))
                    .filter(|n| n.length_squared() > 1e-8)
                    .map(|n| (normal_mat * n).normalize_or_zero())
                    .unwrap_or(Vec3::ZERO);

                let uv = uv_attr
                    .and_then(|attr| attr.get(c))
                    .map(|u| Vec2::new(u[0] as f32, u[1] as f32))
                    .unwrap_or(Vec2::ZERO);

                let color = color_attr
                    .and_then(|attr| attr.get(c))
                    .map(|col| {
                        Vec4::new(col[0] as f32, col[1] as f32, col[2] as f32, col[3] as f32)
                    })
                    .unwrap_or(Vec4::ONE);

                corner_verts[slot] = ModelVertex {
                    position: pos,
                    normal,
                    uv,
                    color,
                };
            }

            if !valid {
                continue;
            }
            for (slot, vert) in corner_verts.into_iter().enumerate() {
                tri_indices[slot] = vertices.len() as u32;
                vertices.push(vert);
            }
            triangles.push(tri_indices);
        }

        if triangles.is_empty() {
            continue;
        }
        compute_missing_normals(&mut vertices, &triangles);
        scene.total_vertex_count += vertices.len() as u64;
        scene.total_triangle_count += triangles.len() as u64;
        total_added_tris += triangles.len() as u64;

        let sub_name = if part_ord == 0 {
            node_name.to_owned()
        } else {
            format!("{node_name}#{part_ord}")
        };
        scene.meshes.push(ModelMesh {
            name: sub_name,
            vertices,
            triangles,
            material_index,
            has_uv: uv_attr.is_some(),
            has_vertex_color: color_attr.is_some(),
        });
    }

    Ok(total_added_tris)
}

fn triangle_material_slot(corner: u32, faces: &[fbx_rs::Face], face_materials: &[u32]) -> usize {
    if faces.is_empty() || face_materials.is_empty() {
        return 0;
    }
    let idx = faces
        .partition_point(|f| f.begin <= corner)
        .saturating_sub(1);
    face_materials.get(idx).copied().unwrap_or(0) as usize
}

fn resolve_part_material(
    node: &fbx_rs::Node,
    mesh: &fbx_rs::Mesh,
    part_index: usize,
    material_count: usize,
) -> Option<usize> {
    if let Some(&idx) = node.materials().get(part_index) {
        if idx < material_count {
            return Some(idx);
        }
    }
    if let Some(&idx) = mesh.materials().get(part_index) {
        if idx < material_count {
            return Some(idx);
        }
    }
    None
}

fn extract_material(material: &fbx_rs::Material, texture_count: usize) -> ModelMaterial {
    let mut out = ModelMaterial {
        name: non_empty_or(material.name(), "Material"),
        ..ModelMaterial::default()
    };

    let pbr_color = material.pbr_map("base_color");
    let pbr_factor = material.pbr_map("base_factor");
    let fbx_color = material.fbx_map("diffuse_color");
    let fbx_factor = material.fbx_map("diffuse_factor");

    if let Some(color) = pbr_color.filter(|m| m.has_value) {
        let factor = pbr_factor
            .filter(|m| m.has_value)
            .map_or(1.0, |m| m.value[0] as f32);
        out.base_color = Vec4::new(
            (color.value[0] as f32 * factor).clamp(0.0, 1.0),
            (color.value[1] as f32 * factor).clamp(0.0, 1.0),
            (color.value[2] as f32 * factor).clamp(0.0, 1.0),
            1.0,
        );
    } else if let Some(color) = fbx_color.filter(|m| m.has_value) {
        let factor = fbx_factor
            .filter(|m| m.has_value)
            .map_or(1.0, |m| m.value[0] as f32);
        out.base_color = Vec4::new(
            (color.value[0] as f32 * factor).clamp(0.0, 1.0),
            (color.value[1] as f32 * factor).clamp(0.0, 1.0),
            (color.value[2] as f32 * factor).clamp(0.0, 1.0),
            1.0,
        );
    }

    let color_tex = pbr_color
        .filter(|m| m.texture_enabled)
        .and_then(|m| m.texture)
        .or_else(|| {
            fbx_color
                .filter(|m| m.texture_enabled)
                .and_then(|m| m.texture)
        })
        .filter(|&idx| idx < texture_count);
    out.base_color_texture = color_tex;

    // Avoid unreadable pitch-black default colors when no texture is bound.
    if color_tex.is_none() && (out.base_color.x + out.base_color.y + out.base_color.z) < 0.03 {
        out.base_color = Vec4::new(0.28, 0.30, 0.34, 1.0);
    }

    if let Some(metal) = material.pbr_map("metalness").filter(|m| m.has_value) {
        out.metallic = (metal.value[0] as f32).clamp(0.0, 1.0);
    }
    if let Some(rough) = material.pbr_map("roughness").filter(|m| m.has_value) {
        out.roughness = (rough.value[0] as f32).clamp(0.05, 1.0);
    }
    out
}

fn resolve_embedded_texture_bytes<'a>(
    scene: &'a fbx_rs::Scene,
    texture: &'a fbx_rs::Texture,
) -> Option<&'a [u8]> {
    if !texture.content().is_empty() {
        return Some(texture.content());
    }
    for &child_idx in texture.file_textures() {
        if let Some(child) = scene.textures().get(child_idx) {
            if !child.content().is_empty() {
                return Some(child.content());
            }
        }
    }
    None
}

fn texture_display_name(texture: &fbx_rs::Texture) -> String {
    for candidate in [
        texture.relative_filename(),
        texture.filename(),
        texture.name(),
    ] {
        let base = safe_basename(candidate);
        if !base.is_empty() {
            return base;
        }
    }
    "texture".to_owned()
}

fn format_label_for(settings: &fbx_rs::SceneSettings) -> String {
    let ver = settings.version();
    let mode = if settings.is_ascii() {
        "ASCII"
    } else {
        "Binary"
    };
    if ver > 0 {
        format!("FBX {}.{} ({mode})", ver / 1000, (ver % 1000) / 100)
    } else {
        format!("FBX ({mode})")
    }
}

fn extract_generator(settings: &fbx_rs::SceneSettings) -> Option<String> {
    let [_vendor, name, version] = settings.original_application();
    let name = name.trim();
    let version = version.trim();
    if !name.is_empty() {
        return Some(if version.is_empty() {
            name.to_owned()
        } else {
            format!("{name} {version}")
        });
    }
    let creator = settings.creator().trim();
    (!creator.is_empty()).then(|| creator.to_owned())
}

fn axis_label(axis: fbx_rs::Axis) -> String {
    match axis {
        fbx_rs::Axis::PositiveX => "+X up",
        fbx_rs::Axis::NegativeX => "-X up",
        fbx_rs::Axis::PositiveY => "+Y up",
        fbx_rs::Axis::NegativeY => "-Y up",
        fbx_rs::Axis::PositiveZ => "+Z up",
        fbx_rs::Axis::NegativeZ => "-Z up",
    }
    .to_owned()
}

fn unit_label(meters: f64) -> Option<String> {
    if !meters.is_finite() || meters <= 0.0 {
        return None;
    }
    if (meters - 1.0).abs() < 1e-4 {
        Some("m".to_owned())
    } else if (meters - 0.01).abs() < 1e-5 {
        Some("cm".to_owned())
    } else if (meters - 0.001).abs() < 1e-6 {
        Some("mm".to_owned())
    } else if (meters - 0.0254).abs() < 1e-4 {
        Some("inch".to_owned())
    } else {
        Some(format!("{meters:.4} m/unit"))
    }
}

fn fbx_mat4(m: &fbx_rs::Matrix) -> Mat4 {
    let c0 = m.column(0);
    let c1 = m.column(1);
    let c2 = m.column(2);
    let c3 = m.column(3);
    Mat4::from_cols(
        Vec4::new(c0[0] as f32, c0[1] as f32, c0[2] as f32, 0.0),
        Vec4::new(c1[0] as f32, c1[1] as f32, c1[2] as f32, 0.0),
        Vec4::new(c2[0] as f32, c2[1] as f32, c2[2] as f32, 0.0),
        Vec4::new(c3[0] as f32, c3[1] as f32, c3[2] as f32, 1.0),
    )
}

fn normal_matrix_from(world: Mat4) -> Mat3 {
    let m3 = Mat3::from_mat4(world);
    let det = m3.determinant();
    if det.is_finite() && det.abs() > 1e-10 {
        m3.inverse().transpose()
    } else {
        m3
    }
}

fn matrix_translation(m: &fbx_rs::Matrix) -> Vec3 {
    let c3 = m.column(3);
    Vec3::new(c3[0] as f32, c3[1] as f32, c3[2] as f32)
}

fn non_empty_or(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn map_fbx_error(error: fbx_rs::Error) -> IwError {
    match error {
        fbx_rs::Error::LimitExceeded(limit) => IwError::new(
            ErrorCode::Model3dTooComplex,
            "3D model exceeded safe memory or complexity limits",
        )
        .with_detail("limit", limit.field()),
        fbx_rs::Error::ResourceLimit(stage) => IwError::new(
            ErrorCode::Model3dTooComplex,
            "3D model exceeded safe memory or complexity limits",
        )
        .with_detail("stage", stage),
        fbx_rs::Error::Allocation | fbx_rs::Error::InputTooLarge { .. } => IwError::new(
            ErrorCode::Model3dTooComplex,
            "3D model exceeded safe memory or complexity limits",
        ),
        other => IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model could not be parsed as valid FBX",
        )
        .with_detail("reason", other.to_string()),
    }
}
