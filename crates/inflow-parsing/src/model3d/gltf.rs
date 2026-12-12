//! Pure-Rust glTF 2.0 & binary GLB loader (`gltf` crate, zero filesystem I/O).
//!
//! Reads GLB binary chunks and embedded `data:` base64 URIs strictly from memory.
//! External file/HTTP URIs are never opened; they are reported transparently via
//! warnings while retaining all JSON scene hierarchy, material and animation metadata.

use base64::Engine as _;
use glam::{Mat3, Mat4, Vec2, Vec3, Vec4};
use inflow_domain::{limits, ErrorCode, IwError, Result};

use super::scene::{
    compute_missing_normals, decode_embedded_texture, safe_basename, ModelAnimationInfo,
    ModelMaterial, ModelMesh, ModelNodeInfo, ModelScene, ModelTexture, ModelVertex,
};

/// Parse an in-memory `.glb` or `.gltf` document into [`ModelScene`].
pub fn load_gltf(data: &[u8]) -> Result<ModelScene> {
    if data.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidModel3d,
            "glTF input is empty",
        ));
    }
    let is_glb = data.len() >= 4 && &data[..4] == b"glTF";
    let gltf = gltf::Gltf::from_slice(data).map_err(|_| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model could not be parsed as valid glTF 2.0 / GLB",
        )
        .with_detail("reason", "gltf_decode_failed")
    })?;

    let mut scene = ModelScene {
        format_label: if is_glb {
            "glTF 2.0 (GLB)".to_owned()
        } else {
            "glTF 2.0 (JSON)".to_owned()
        },
        generator: gltf
            .document
            .as_json()
            .asset
            .generator
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        original_up_axis: Some("+Y up".to_owned()),
        original_unit: Some("m".to_owned()),
        camera_count: gltf.cameras().len() as u32,
        ..ModelScene::default()
    };

    // 1. Decode embedded buffers (GLB binary blob or base64 data: URI only).
    let mut buffers: Vec<Option<Vec<u8>>> = Vec::with_capacity(gltf.buffers().len());
    let mut missing_external_buffers = 0u32;
    let mut total_buffer_bytes = 0usize;
    for buffer in gltf.buffers() {
        match buffer.source() {
            gltf::buffer::Source::Bin => {
                if let Some(blob) = gltf.blob.as_ref() {
                    total_buffer_bytes = total_buffer_bytes.saturating_add(blob.len());
                    if total_buffer_bytes > limits::MAX_MODEL_DECODE_MEMORY_BYTES {
                        return Err(IwError::new(
                            ErrorCode::Model3dTooComplex,
                            "glTF buffer bytes exceed memory limit",
                        ));
                    }
                    buffers.push(Some(blob.clone()));
                } else {
                    buffers.push(None);
                }
            }
            gltf::buffer::Source::Uri(uri) => {
                if let Some(decoded) = decode_data_uri(uri, limits::MAX_MODEL_DECODE_MEMORY_BYTES)?
                {
                    total_buffer_bytes = total_buffer_bytes.saturating_add(decoded.len());
                    if total_buffer_bytes > limits::MAX_MODEL_DECODE_MEMORY_BYTES {
                        return Err(IwError::new(
                            ErrorCode::Model3dTooComplex,
                            "glTF decoded buffers exceed memory limit",
                        ));
                    }
                    buffers.push(Some(decoded));
                } else {
                    missing_external_buffers += 1;
                    buffers.push(None);
                }
            }
        }
    }
    if missing_external_buffers > 0 {
        scene.warnings.push(format!(
            "{missing_external_buffers} external glTF buffer(s) are not embedded; geometry preview may be incomplete"
        ));
    }

    // 2. Decode embedded images (buffer views or data: URI only).
    let mut decoded_count = 0usize;
    for image in gltf.images() {
        let name = image
            .name()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("image_{}", image.index()));
        let raw_bytes: Option<Vec<u8>> = match image.source() {
            gltf::image::Source::View { view, .. } => buffers
                .get(view.buffer().index())
                .and_then(Option::as_ref)
                .and_then(|buf| buf.get(view.offset()..view.offset() + view.length()))
                .map(<[u8]>::to_vec),
            gltf::image::Source::Uri { uri, .. } => decode_data_uri(uri, 32 * 1024 * 1024)?,
        };
        let texture = if let Some(bytes) = raw_bytes {
            if decoded_count < limits::MAX_MODEL_TEXTURES_DECODED {
                if let Some(tex) = decode_embedded_texture(name.clone(), &bytes) {
                    decoded_count += 1;
                    tex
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
            scene.external_texture_count += 1;
            let safe = match image.source() {
                gltf::image::Source::Uri { uri, .. } => {
                    let b = safe_basename(uri);
                    if b.is_empty() {
                        name
                    } else {
                        b
                    }
                }
                gltf::image::Source::View { .. } => name,
            };
            ModelTexture {
                name: safe,
                embedded: false,
                width: 0,
                height: 0,
                rgba: Vec::new(),
            }
        };
        scene.textures.push(texture);
    }
    if scene.external_texture_count > 0 {
        scene.warnings.push(format!(
            "{} external texture(s) are not embedded; rendered using material colors",
            scene.external_texture_count
        ));
    }

    // 3. Extract PBR materials.
    for mat in gltf.materials() {
        let pbr = mat.pbr_metallic_roughness();
        let color = pbr.base_color_factor();
        let tex_idx = pbr
            .base_color_texture()
            .map(|info| info.texture().source().index());
        scene.materials.push(ModelMaterial {
            name: mat
                .name()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Material_{}", mat.index().unwrap_or(0))),
            base_color: Vec4::new(color[0], color[1], color[2], color[3]),
            metallic: pbr.metallic_factor().clamp(0.0, 1.0),
            roughness: pbr.roughness_factor().clamp(0.05, 1.0),
            double_sided: mat.double_sided(),
            base_color_texture: tex_idx,
        });
    }

    // 4. Extract skins (bones) & animations metadata.
    for skin in gltf.skins() {
        for joint in skin.joints() {
            let name = joint
                .name()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Joint_{}", joint.index()));
            if !scene.bone_names.contains(&name) {
                scene.bone_names.push(name);
            }
        }
    }
    for anim in gltf.animations() {
        let name = anim
            .name()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| format!("Animation_{}", anim.index()));
        let mut max_time = 0.0f64;
        for channel in anim.channels() {
            let reader =
                channel.reader(|buffer| buffers.get(buffer.index()).and_then(Option::as_deref));
            if let Some(inputs) = reader.read_inputs() {
                for t in inputs {
                    if t.is_finite() {
                        max_time = max_time.max(f64::from(t));
                    }
                }
            }
        }
        scene.animations.push(ModelAnimationInfo {
            name,
            duration_seconds: max_time,
            fps: None,
        });
    }

    // 5. Walk scene hierarchy and bake world-space meshes.
    let target_scene = gltf.default_scene().or_else(|| gltf.scenes().next());
    if let Some(root_scene) = target_scene {
        if let Some(name) = root_scene.name().map(str::trim).filter(|s| !s.is_empty()) {
            scene.title = Some(name.to_owned());
        }
        for node in root_scene.nodes() {
            walk_node(&node, Mat4::IDENTITY, 0, &buffers, &mut scene)?;
        }
    } else {
        for node in gltf.nodes() {
            walk_node(&node, Mat4::IDENTITY, 0, &buffers, &mut scene)?;
        }
    }

    if scene.is_effectively_empty() {
        return Err(IwError::new(
            ErrorCode::Model3dEmpty,
            "glTF model contains no geometry or scene nodes",
        ));
    }
    Ok(scene)
}

fn walk_node(
    node: &gltf::Node<'_>,
    parent_world: Mat4,
    depth: u32,
    buffers: &[Option<Vec<u8>>],
    scene: &mut ModelScene,
) -> Result<()> {
    if depth > 256 {
        return Err(IwError::new(
            ErrorCode::Model3dTooComplex,
            "glTF scene node hierarchy exceeds safe nesting depth",
        ));
    }
    let local = Mat4::from_cols_array_2d(&node.transform().matrix());
    let world = parent_world * local;
    let node_name = node
        .name()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("Node_{}", node.index()));

    let mut node_tris = 0u64;
    if let Some(mesh) = node.mesh() {
        node_tris = extract_gltf_mesh(&mesh, &node_name, world, buffers, scene)?;
    }

    let kind = if node.mesh().is_some() {
        "mesh"
    } else if node.camera().is_some() {
        "camera"
    } else {
        "group"
    };
    scene.nodes.push(ModelNodeInfo {
        name: node_name,
        depth,
        kind,
        triangle_count: node_tris,
    });

    for child in node.children() {
        walk_node(&child, world, depth + 1, buffers, scene)?;
    }
    Ok(())
}

fn extract_gltf_mesh(
    mesh: &gltf::Mesh<'_>,
    node_name: &str,
    world: Mat4,
    buffers: &[Option<Vec<u8>>],
    scene: &mut ModelScene,
) -> Result<u64> {
    let normal_mat = {
        let m3 = Mat3::from_mat4(world);
        let det = m3.determinant();
        if det.is_finite() && det.abs() > 1e-10 {
            m3.inverse().transpose()
        } else {
            m3
        }
    };
    let mut added_tris = 0u64;
    let mesh_label = mesh
        .name()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(node_name);

    for (prim_idx, primitive) in mesh.primitives().enumerate() {
        if primitive.mode() != gltf::mesh::Mode::Triangles {
            continue;
        }
        let reader =
            primitive.reader(|buffer| buffers.get(buffer.index()).and_then(Option::as_deref));
        let Some(positions_iter) = reader.read_positions() else {
            continue;
        };
        let positions: Vec<[f32; 3]> = positions_iter.collect();
        if positions.is_empty() {
            continue;
        }
        if scene.total_vertex_count as usize + positions.len() > limits::MAX_MODEL_VERTICES {
            return Err(IwError::new(
                ErrorCode::Model3dTooComplex,
                "glTF model exceeds maximum supported vertex count",
            )
            .with_detail("max_vertices", limits::MAX_MODEL_VERTICES));
        }

        let normals: Vec<[f32; 3]> = reader
            .read_normals()
            .map(Iterator::collect)
            .unwrap_or_default();
        let uvs: Vec<[f32; 2]> = reader
            .read_tex_coords(0)
            .map(|iter| iter.into_f32().collect())
            .unwrap_or_default();
        let colors: Vec<[f32; 4]> = reader
            .read_colors(0)
            .map(|iter| iter.into_rgba_f32().collect())
            .unwrap_or_default();

        let has_uv = !uvs.is_empty();
        let has_vertex_color = !colors.is_empty();

        let mut vertices = Vec::with_capacity(positions.len());
        for (i, pos) in positions.iter().enumerate() {
            let wp = world.transform_point3(Vec3::from_array(*pos));
            let wn = normals
                .get(i)
                .map(|n| (normal_mat * Vec3::from_array(*n)).normalize_or_zero())
                .unwrap_or(Vec3::ZERO);
            let uv = uvs
                .get(i)
                .map(|u| Vec2::from_array(*u))
                .unwrap_or(Vec2::ZERO);
            let color = colors
                .get(i)
                .map(|c| Vec4::from_array(*c))
                .unwrap_or(Vec4::ONE);
            vertices.push(ModelVertex {
                position: wp,
                normal: wn,
                uv,
                color,
            });
        }

        let raw_indices: Vec<u32> = reader
            .read_indices()
            .map(|iter| iter.into_u32().collect())
            .unwrap_or_else(|| (0..vertices.len() as u32).collect());
        let mut triangles = Vec::with_capacity(raw_indices.len() / 3);
        for &chunk in raw_indices.as_chunks::<3>().0 {
            let (i0, i1, i2) = (chunk[0], chunk[1], chunk[2]);
            let vlen = vertices.len() as u32;
            if i0 < vlen && i1 < vlen && i2 < vlen {
                triangles.push([i0, i1, i2]);
            }
        }
        if triangles.is_empty() {
            continue;
        }
        compute_missing_normals(&mut vertices, &triangles);
        scene.total_vertex_count += vertices.len() as u64;
        scene.total_triangle_count += triangles.len() as u64;
        added_tris += triangles.len() as u64;

        let name = if prim_idx == 0 {
            mesh_label.to_owned()
        } else {
            format!("{mesh_label}#{prim_idx}")
        };
        scene.meshes.push(ModelMesh {
            name,
            vertices,
            triangles,
            material_index: primitive.material().index(),
            has_uv,
            has_vertex_color,
        });
    }

    Ok(added_tris)
}

fn decode_data_uri(uri: &str, max_bytes: usize) -> Result<Option<Vec<u8>>> {
    let Some(rest) = uri.strip_prefix("data:") else {
        return Ok(None);
    };
    let Some((meta, payload)) = rest.split_once(',') else {
        return Err(IwError::new(
            ErrorCode::InvalidModel3d,
            "malformed glTF data URI",
        ));
    };
    if !meta.ends_with(";base64") {
        return Ok(None);
    }
    if payload.len() > max_bytes.saturating_mul(2) {
        return Err(IwError::new(
            ErrorCode::Model3dTooComplex,
            "glTF embedded data URI exceeds safe memory limit",
        ));
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(payload.trim())
        .map_err(|_| {
            IwError::new(
                ErrorCode::InvalidModel3d,
                "invalid base64 payload in glTF data URI",
            )
        })?;
    if decoded.len() > max_bytes {
        return Err(IwError::new(
            ErrorCode::Model3dTooComplex,
            "glTF decoded buffer exceeds safe memory limit",
        ));
    }
    Ok(Some(decoded))
}
