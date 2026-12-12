//! Pure-Rust Binary & ASCII STL loader (`stl_io` crate).

use std::io::Cursor;

use glam::{Vec2, Vec3, Vec4};
use inflow_domain::{limits, ErrorCode, IwError, Result};

use super::scene::{
    compute_missing_normals, ModelMaterial, ModelMesh, ModelNodeInfo, ModelScene, ModelVertex,
};

/// Parse a Binary or ASCII STL byte slice into [`ModelScene`].
pub fn load_stl(data: &[u8]) -> Result<ModelScene> {
    if data.is_empty() {
        return Err(IwError::new(
            ErrorCode::InvalidModel3d,
            "STL input is empty",
        ));
    }
    let is_binary = looks_like_binary_stl(data);
    let header_title = extract_stl_header(data, is_binary);

    let mut cursor = Cursor::new(data);
    let mut reader = stl_io::create_stl_reader(&mut cursor).map_err(|_| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3D model could not be parsed as valid STL",
        )
        .with_detail("reason", "stl_header_invalid")
    })?;

    let mut vertices = Vec::new();
    let mut triangles = Vec::new();
    for item in reader.by_ref() {
        let tri = item.map_err(|_| {
            IwError::new(
                ErrorCode::InvalidModel3d,
                "STL stream is truncated or malformed",
            )
            .with_detail("reason", "stl_triangle_corrupt")
        })?;
        if vertices.len() + 3 > limits::MAX_MODEL_VERTICES {
            return Err(IwError::new(
                ErrorCode::Model3dTooComplex,
                "STL model exceeds maximum supported vertex count",
            )
            .with_detail("max_vertices", limits::MAX_MODEL_VERTICES));
        }
        let normal = Vec3::new(tri.normal[0], tri.normal[1], tri.normal[2]).normalize_or_zero();
        let base = vertices.len() as u32;
        for v in tri.vertices {
            // STL CAD convention is Z-up; rotate -90° around X into right-handed Y-up:
            // (x, y, z)_Zup -> (x, z, -y)_Yup
            let pos = Vec3::new(v[0], v[2], -v[1]);
            let norm = Vec3::new(normal.x, normal.z, -normal.y);
            vertices.push(ModelVertex {
                position: pos,
                normal: norm,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            });
        }
        triangles.push([base, base + 1, base + 2]);
    }

    if triangles.is_empty() {
        return Err(IwError::new(
            ErrorCode::Model3dEmpty,
            "STL model contains no triangles",
        ));
    }
    compute_missing_normals(&mut vertices, &triangles);

    let tri_count = triangles.len() as u64;
    let vert_count = vertices.len() as u64;
    let mesh_name = header_title
        .clone()
        .unwrap_or_else(|| "STL_Mesh".to_owned());

    let mut scene = ModelScene {
        format_label: if is_binary {
            "STL (Binary)".to_owned()
        } else {
            "STL (ASCII)".to_owned()
        },
        title: header_title,
        original_up_axis: Some("+Z up".to_owned()),
        total_vertex_count: vert_count,
        total_triangle_count: tri_count,
        ..ModelScene::default()
    };
    scene.materials.push(ModelMaterial {
        name: "StudioClay".to_owned(),
        ..ModelMaterial::default()
    });
    scene.nodes.push(ModelNodeInfo {
        name: mesh_name.clone(),
        depth: 0,
        kind: "mesh",
        triangle_count: tri_count,
    });
    scene.meshes.push(ModelMesh {
        name: mesh_name,
        vertices,
        triangles,
        material_index: Some(0),
        has_uv: false,
        has_vertex_color: false,
    });
    Ok(scene)
}

fn looks_like_binary_stl(data: &[u8]) -> bool {
    if data.len() < 84 {
        return false;
    }
    let count = u32::from_le_bytes([data[80], data[81], data[82], data[83]]) as usize;
    84usize.saturating_add(count.saturating_mul(50)) == data.len()
}

fn extract_stl_header(data: &[u8], is_binary: bool) -> Option<String> {
    if is_binary && data.len() >= 80 {
        let raw = &data[..80];
        let text: String = raw
            .iter()
            .take_while(|&&b| b != 0)
            .filter(|&&b| b.is_ascii_graphic() || b == b' ')
            .map(|&b| b as char)
            .collect();
        let trimmed = text.trim();
        if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("solid") {
            return Some(trimmed.chars().take(120).collect());
        }
        return None;
    }
    let first_line = std::str::from_utf8(data).ok()?.lines().next()?.trim();
    let rest = first_line
        .strip_prefix("solid")
        .or_else(|| first_line.strip_prefix("SOLID"))?
        .trim();
    (!rest.is_empty()).then(|| rest.chars().take(120).collect())
}
