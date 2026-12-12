//! Pure-Rust 3MF (3D Manufacturing Format) loader reusing the workspace's
//! `archive::ZipPackage` (with dual declared/actual ZIP-bomb budgets) and `quick-xml`.

use std::collections::HashMap;
use std::io::{Cursor, Read};

use glam::{Mat4, Vec2, Vec3, Vec4};
use inflow_domain::{limits, ErrorCode, IwError, Result};
use quick_xml::events::Event;
use quick_xml::Reader;
use zip::ZipArchive;

use crate::archive::ensure_zip_budget;

use super::scene::{
    compute_missing_normals, ModelMaterial, ModelMesh, ModelNodeInfo, ModelScene, ModelVertex,
};

struct RawObject {
    name: String,
    vertices: Vec<Vec3>,
    triangles: Vec<[u32; 3]>,
}

/// Parse an in-memory `.3mf` archive into [`ModelScene`].
pub fn load_3mf(data: &[u8]) -> Result<ModelScene> {
    ensure_zip_budget(data).map_err(|error| {
        if error.code() == ErrorCode::OfficeArchiveTooLarge
            || error.code() == ErrorCode::OfficeArchiveTooComplex
        {
            IwError::new(
                ErrorCode::Model3dTooComplex,
                "3MF archive exceeds safe decompression limits",
            )
            .with_detail("reason", error.code().as_str())
        } else {
            IwError::new(
                ErrorCode::InvalidModel3d,
                "3MF file is not a valid ZIP package",
            )
            .with_detail("reason", "invalid_3mf_archive")
        }
    })?;

    let mut archive = ZipArchive::new(Cursor::new(data)).map_err(|_| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3MF file is not a valid ZIP package",
        )
        .with_detail("reason", "invalid_3mf_archive")
    })?;
    let model_member = find_model_member(&archive).ok_or_else(|| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3MF archive does not contain a 3D model entry",
        )
        .with_detail("reason", "missing_3dmodel_xml")
    })?;
    let mut xml_bytes = Vec::new();
    archive
        .by_name(&model_member)
        .map_err(|_| {
            IwError::new(
                ErrorCode::InvalidModel3d,
                "3MF model entry could not be opened",
            )
        })?
        .read_to_end(&mut xml_bytes)
        .map_err(|_| {
            IwError::new(
                ErrorCode::InvalidModel3d,
                "3MF model entry could not be extracted",
            )
        })?;
    let xml = std::str::from_utf8(&xml_bytes).map_err(|_| {
        IwError::new(
            ErrorCode::InvalidModel3d,
            "3MF model XML is not valid UTF-8",
        )
    })?;

    parse_3mf_xml(xml)
}

fn find_model_member(archive: &ZipArchive<Cursor<&[u8]>>) -> Option<String> {
    let mut fallback: Option<String> = None;
    for name in archive.file_names().flatten() {
        if name.eq_ignore_ascii_case("3D/3dmodel.model") {
            return Some(name.into_owned());
        }
        if fallback.is_none() && name.to_ascii_lowercase().ends_with(".model") {
            fallback = Some(name.into_owned());
        }
    }
    fallback
}

fn parse_3mf_xml(xml: &str) -> Result<ModelScene> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut unit: Option<String> = None;
    let mut title: Option<String> = None;
    let mut generator: Option<String> = None;
    let mut author: Option<String> = None;

    let mut objects: HashMap<String, RawObject> = HashMap::new();
    let mut build_items: Vec<(String, Mat4)> = Vec::new();
    let mut current_object_id: Option<String> = None;
    let mut current_meta_name: Option<String> = None;
    let mut total_raw_vertices = 0usize;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref elem)) => {
                let local = elem.name().local_name();
                match local.as_ref() {
                    "model" => {
                        unit = attr_value(elem, "unit");
                    }
                    "metadata" => {
                        current_meta_name = attr_value(elem, "name");
                    }
                    "object" => {
                        if let Some(id) = attr_value(elem, "id") {
                            let name = attr_value(elem, "name")
                                .filter(|s| !s.is_empty())
                                .unwrap_or_else(|| format!("Object_{id}"));
                            objects.insert(
                                id.clone(),
                                RawObject {
                                    name,
                                    vertices: Vec::new(),
                                    triangles: Vec::new(),
                                },
                            );
                            current_object_id = Some(id);
                        }
                    }
                    "item" => {
                        if let Some(obj_id) = attr_value(elem, "objectid") {
                            let xform = attr_value(elem, "transform")
                                .as_deref()
                                .and_then(parse_3mf_transform)
                                .unwrap_or(Mat4::IDENTITY);
                            build_items.push((obj_id, xform));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Empty(ref elem)) => {
                let local = elem.name().local_name();
                match local.as_ref() {
                    "vertex" => {
                        if let Some(obj_id) = current_object_id.as_deref() {
                            if let Some(obj) = objects.get_mut(obj_id) {
                                total_raw_vertices += 1;
                                if total_raw_vertices > limits::MAX_MODEL_VERTICES {
                                    return Err(IwError::new(
                                        ErrorCode::Model3dTooComplex,
                                        "3MF model exceeds maximum supported vertex count",
                                    ));
                                }
                                let x = attr_f32(elem, "x").unwrap_or(0.0);
                                let y = attr_f32(elem, "y").unwrap_or(0.0);
                                let z = attr_f32(elem, "z").unwrap_or(0.0);
                                obj.vertices.push(Vec3::new(x, y, z));
                            }
                        }
                    }
                    "triangle" => {
                        if let Some(obj_id) = current_object_id.as_deref() {
                            if let Some(obj) = objects.get_mut(obj_id) {
                                if let (Some(v1), Some(v2), Some(v3)) = (
                                    attr_u32(elem, "v1"),
                                    attr_u32(elem, "v2"),
                                    attr_u32(elem, "v3"),
                                ) {
                                    obj.triangles.push([v1, v2, v3]);
                                }
                            }
                        }
                    }
                    "item" => {
                        if let Some(obj_id) = attr_value(elem, "objectid") {
                            let xform = attr_value(elem, "transform")
                                .as_deref()
                                .and_then(parse_3mf_transform)
                                .unwrap_or(Mat4::IDENTITY);
                            build_items.push((obj_id, xform));
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(ref text)) => {
                if let Some(meta_name) = current_meta_name.as_deref() {
                    let decoded = text.xml10_content();
                    let val = decoded.trim();
                    if !val.is_empty() {
                        match meta_name {
                            "Title" => title = Some(val.to_owned()),
                            "Application" => generator = Some(val.to_owned()),
                            "Designer" => author = Some(val.to_owned()),
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::End(ref elem)) => {
                let local = elem.name().local_name();
                if local.as_ref() == "object" {
                    current_object_id = None;
                } else if local.as_ref() == "metadata" {
                    current_meta_name = None;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(IwError::new(
                    ErrorCode::InvalidModel3d,
                    "3MF XML content is malformed",
                ));
            }
            _ => {}
        }
    }

    let mut scene = ModelScene {
        format_label: "3MF".to_owned(),
        title,
        generator,
        author,
        original_up_axis: Some("+Z up".to_owned()),
        original_unit: unit,
        ..ModelScene::default()
    };
    scene.materials.push(ModelMaterial {
        name: "3MF_Default".to_owned(),
        ..ModelMaterial::default()
    });

    if build_items.is_empty() {
        for id in objects.keys() {
            build_items.push((id.clone(), Mat4::IDENTITY));
        }
    }

    // 3MF uses Z-up; rotate into right-handed Y-up.
    let z_up_to_y_up = Mat4::from_rotation_x(-std::f32::consts::FRAC_PI_2);
    for (obj_id, item_xform) in build_items {
        let Some(obj) = objects.get(&obj_id) else {
            continue;
        };
        if obj.triangles.is_empty() {
            continue;
        }
        let world = z_up_to_y_up * item_xform;
        if scene.total_vertex_count as usize + obj.vertices.len() > limits::MAX_MODEL_VERTICES {
            return Err(IwError::new(
                ErrorCode::Model3dTooComplex,
                "3MF build exceeds maximum supported vertex count",
            ));
        }
        let mut vertices: Vec<ModelVertex> = obj
            .vertices
            .iter()
            .map(|&p| ModelVertex {
                position: world.transform_point3(p),
                normal: Vec3::ZERO,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            })
            .collect();
        let vlen = vertices.len() as u32;
        let triangles: Vec<[u32; 3]> = obj
            .triangles
            .iter()
            .copied()
            .filter(|&[a, b, c]| a < vlen && b < vlen && c < vlen)
            .collect();
        if triangles.is_empty() {
            continue;
        }
        compute_missing_normals(&mut vertices, &triangles);
        let tri_count = triangles.len() as u64;
        scene.total_vertex_count += vertices.len() as u64;
        scene.total_triangle_count += tri_count;
        scene.nodes.push(ModelNodeInfo {
            name: obj.name.clone(),
            depth: 0,
            kind: "mesh",
            triangle_count: tri_count,
        });
        scene.meshes.push(ModelMesh {
            name: obj.name.clone(),
            vertices,
            triangles,
            material_index: Some(0),
            has_uv: false,
            has_vertex_color: false,
        });
    }

    if scene.is_effectively_empty() {
        return Err(IwError::new(
            ErrorCode::Model3dEmpty,
            "3MF model contains no valid geometry",
        ));
    }
    Ok(scene)
}

fn attr_value(elem: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<String> {
    for attr in elem.attributes().flatten() {
        if attr.key.local_name().as_ref() == name {
            return Some(attr.value.as_ref().trim().to_owned());
        }
    }
    None
}

fn attr_f32(elem: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<f32> {
    attr_value(elem, name)?
        .parse::<f32>()
        .ok()
        .filter(|v| v.is_finite())
}

fn attr_u32(elem: &quick_xml::events::BytesStart<'_>, name: &str) -> Option<u32> {
    attr_value(elem, name)?.parse::<u32>().ok()
}

/// 3MF transform is 12 row-major floats for a 4x3 affine matrix (row vectors: p * M).
fn parse_3mf_transform(raw: &str) -> Option<Mat4> {
    let nums: Vec<f32> = raw
        .split_whitespace()
        .map(|tok| tok.parse::<f32>().ok())
        .collect::<Option<Vec<_>>>()?;
    if nums.len() != 12 || !nums.iter().all(|v| v.is_finite()) {
        return None;
    }
    // Row vectors [x y z 1] * [[m00 m01 m02 0], [m10 m11 m12 0], [m20 m21 m22 0], [m30 m31 m32 1]]
    // Translates directly to column vectors by transposing rows into columns.
    Some(Mat4::from_cols(
        Vec4::new(nums[0], nums[1], nums[2], 0.0),
        Vec4::new(nums[3], nums[4], nums[5], 0.0),
        Vec4::new(nums[6], nums[7], nums[8], 0.0),
        Vec4::new(nums[9], nums[10], nums[11], 1.0),
    ))
}
