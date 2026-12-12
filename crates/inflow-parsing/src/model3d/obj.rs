//! Pure-Rust Wavefront OBJ loader backed by `tobj`.
//!
//! Safety guarantees:
//! * Parses strictly from an in-memory `Cursor<&[u8]>` with a no-op MTL callback,
//!   so `mtllib` directives embedded inside untrusted `.obj` files never trigger
//!   local filesystem reads or path traversal.
//! * Enforces [`limits::MAX_MODEL_VERTICES`] before expanding triangles.
//! * Records referenced `.mtl` libraries as a non-fatal warning while rendering
//!   each object/group cleanly with studio fallback shading.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufReader, Cursor};

use glam::{Vec2, Vec3, Vec4};
use inflow_domain::{limits, ErrorCode, IwError, Result};

use super::scene::{
    compute_missing_normals, safe_basename, ModelMesh, ModelNodeInfo, ModelScene, ModelVertex,
};

/// Parse an in-memory Wavefront `.obj` file.
pub fn load_obj(data: &[u8]) -> Result<ModelScene> {
    if data.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model input is empty",
        ));
    }

    let external_mtls = RefCell::new(Vec::<String>::new());
    let mut reader = BufReader::new(Cursor::new(data));
    let load_opts = tobj::LoadOptions {
        single_index: true,
        triangulate: true,
        ignore_points: true,
        ignore_lines: true,
    };

    let (models, _materials) = tobj::load_obj_buf(&mut reader, &load_opts, |mtl_path| {
        let base = safe_basename(&mtl_path.to_string_lossy());
        let mut list = external_mtls.borrow_mut();
        if !base.is_empty() && !list.contains(&base) {
            list.push(base);
        }
        Ok((Vec::new(), HashMap::new()))
    })
    .map_err(|err| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model could not be parsed as valid Wavefront OBJ",
        )
        .with_detail("reason", err.to_string())
    })?;
    let external_mtls = external_mtls.into_inner();

    let mut scene = ModelScene {
        format_label: "Wavefront OBJ".to_owned(),
        original_up_axis: Some("+Y up".to_owned()),
        ..ModelScene::default()
    };

    if !external_mtls.is_empty() {
        scene.warnings.push(format!(
            "External MTL material library ({}) was not loaded from disk; rendered with studio clay shading",
            external_mtls.join(", ")
        ));
    }

    for (idx, model) in models.into_iter().enumerate() {
        let mesh = model.mesh;
        let tri_count = mesh.indices.len() / 3;
        if tri_count == 0 {
            continue;
        }

        let vert_count = mesh.positions.len() / 3;
        if vert_count == 0 {
            continue;
        }
        if scene.total_vertex_count as usize + vert_count > limits::MAX_MODEL_VERTICES {
            return Err(IwError::new(
                ErrorCode::Model3dTooComplex,
                "3D model exceeds the maximum supported vertex count",
            )
            .with_detail("max_vertices", limits::MAX_MODEL_VERTICES));
        }

        let has_normals = mesh.normals.len() >= vert_count * 3;
        let has_uv = mesh.texcoords.len() >= vert_count * 2;
        let has_vertex_color = mesh.vertex_color.len() >= vert_count * 3;

        let mut vertices = Vec::with_capacity(vert_count);
        for v in 0..vert_count {
            let px = mesh.positions[v * 3];
            let py = mesh.positions[v * 3 + 1];
            let pz = mesh.positions[v * 3 + 2];
            let position = Vec3::new(px, py, pz);
            let normal = if has_normals {
                Vec3::new(
                    mesh.normals[v * 3],
                    mesh.normals[v * 3 + 1],
                    mesh.normals[v * 3 + 2],
                )
                .normalize_or_zero()
            } else {
                Vec3::ZERO
            };
            let uv = if has_uv {
                Vec2::new(mesh.texcoords[v * 2], mesh.texcoords[v * 2 + 1])
            } else {
                Vec2::ZERO
            };
            let color = if has_vertex_color {
                Vec4::new(
                    mesh.vertex_color[v * 3].clamp(0.0, 1.0),
                    mesh.vertex_color[v * 3 + 1].clamp(0.0, 1.0),
                    mesh.vertex_color[v * 3 + 2].clamp(0.0, 1.0),
                    1.0,
                )
            } else {
                Vec4::ONE
            };
            vertices.push(ModelVertex {
                position,
                normal,
                uv,
                color,
            });
        }

        let mut triangles = Vec::with_capacity(tri_count);
        for &tri in mesh.indices.as_chunks::<3>().0 {
            let i0 = tri[0] as usize;
            let i1 = tri[1] as usize;
            let i2 = tri[2] as usize;
            if i0 < vertices.len()
                && i1 < vertices.len()
                && i2 < vertices.len()
                && vertices[i0].position.is_finite()
                && vertices[i1].position.is_finite()
                && vertices[i2].position.is_finite()
            {
                triangles.push([tri[0], tri[1], tri[2]]);
            }
        }

        if triangles.is_empty() {
            continue;
        }
        compute_missing_normals(&mut vertices, &triangles);

        let name = if model.name.trim().is_empty() || model.name == "unnamed_object" {
            if idx == 0 {
                "OBJ Mesh".to_owned()
            } else {
                format!("OBJ Mesh #{}", idx + 1)
            }
        } else {
            model.name.trim().to_owned()
        };

        let added_tris = triangles.len() as u64;
        scene.total_vertex_count += vertices.len() as u64;
        scene.total_triangle_count += added_tris;
        scene.nodes.push(ModelNodeInfo {
            name: name.clone(),
            depth: 1,
            kind: "mesh",
            triangle_count: added_tris,
        });
        scene.meshes.push(ModelMesh {
            name,
            vertices,
            triangles,
            material_index: None,
            has_uv,
            has_vertex_color,
        });
    }

    if scene.is_effectively_empty() {
        return Err(IwError::new(
            ErrorCode::Model3dEmpty,
            "OBJ file contains no drawable faces",
        ));
    }

    Ok(scene)
}
