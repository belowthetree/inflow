//! 3D model parsing & offscreen visual snapshot generation tests.
//!
//! Covers FBX (ASCII 7.4, Binary 7.4, skeleton-only), glTF 2.0 / GLB (with
//! embedded PNG texture and `data:` URI), Wavefront OBJ, STL (ASCII & Binary),
//! 3MF (ZIP + XML), multi-view contact sheets, security/complexity boundaries,
//! graceful render degradation, and full `ParseHandler` SQLite + `ObjectStore`
//! persistence.

use std::io::{Cursor, Write};
use std::sync::Arc;

use base64::Engine as _;
use chrono::Utc;
use image::ImageEncoder as _;
use inflow_domain::enums::{
    CloudPolicy, ItemType, JobType, SecurityLevel, SourceKind, StorageMode,
};
use inflow_domain::ids::{AssetId, ItemId, SourceId};
use inflow_domain::models::{Asset, Item, JsonMap, Source};
use inflow_domain::validate::utc_now;
use inflow_domain::{limits, ErrorCode, IwError, Result};
use inflow_jobs::queue::JobQueue;
use inflow_jobs::worker::HandlerRegistry;
use inflow_jobs::Worker;
use inflow_parsing::engines::{ModelSnapshotRenderer, RenderedSnapshot, SnapshotRenderOptions};
use inflow_parsing::model3d::scene::ModelScene;
use inflow_parsing::{
    build_default_registry, Model3dParser, NullModelRenderer, ParseHandler, ParseInput, Parser,
    ParserRegistry, ParsingSettings, SoftwareModelRenderer, TextChunker, MODEL_3D_PARSER_ID,
};
use inflow_storage::db::Db;
use inflow_storage::index;
use inflow_storage::objects::ObjectStore;
use inflow_storage::repositories;
use inflow_storage::snapshots::{snapshots_for_item_latest, SnapshotKind, SnapshotRole};
use inflow_testkit::TempDataDir;
use serde_json::json;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

const ITEM_ID: &str = "018f7e5c-8e6f-7b6c-b9f4-3fd6d8c19a3d";

fn parse_input(data: Vec<u8>, mime_type: &str, name: &str) -> ParseInput {
    ParseInput::new(ITEM_ID, data, mime_type, name).expect("valid parse input")
}

/// Assert PNG bytes decode cleanly to expected dimensions and contain rendered
/// foreground pixels rather than a uniform blank canvas.
fn assert_valid_rendered_png(bytes: &[u8], expected_w: u32, expected_h: u32) {
    let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .expect("snapshot must decode as valid PNG")
        .to_rgba8();
    assert_eq!(img.width(), expected_w);
    assert_eq!(img.height(), expected_h);

    let corner = img.get_pixel(0, 0);
    let mut distinct_from_bg = 0usize;
    for y in 0..img.height() {
        for x in 0..img.width() {
            let p = img.get_pixel(x, y);
            let diff = (i32::from(p[0]) - i32::from(corner[0])).abs()
                + (i32::from(p[1]) - i32::from(corner[1])).abs()
                + (i32::from(p[2]) - i32::from(corner[2])).abs();
            if diff > 18 {
                distinct_from_bg += 1;
            }
        }
    }
    assert!(
        distinct_from_bg > 50,
        "snapshot appears blank ({distinct_from_bg} non-background pixels)"
    );
}

/// Minimal valid ASCII FBX 7.4 cube with material, hierarchy, and animation take.
fn sample_ascii_fbx_cube() -> Vec<u8> {
    br#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
    Creator: "inflow Test Rig 1.0"
}
GlobalSettings:  {
    Version: 1000
    Properties70:  {
        P: "UpAxis", "int", "Integer", "",1
        P: "UnitScaleFactor", "double", "Number", "",100
    }
}
Objects:  {
    Geometry: 100, "Geometry::HeroBody", "Mesh" {
        Vertices: *24 {
            a: -1,-1,1, 1,-1,1, 1,1,1, -1,1,1, -1,-1,-1, 1,-1,-1, 1,1,-1, -1,1,-1
        }
        PolygonVertexIndex: *24 {
            a: 0,1,2,-4, 5,4,7,-7, 4,0,3,-8, 1,5,6,-3, 3,2,6,-8, 4,5,1,-1
        }
    }
    Model: 200, "Model::HeroCharacter", "Mesh" {
        Version: 232
    }
    Material: 300, "Material::ArmorSteel", "" {
        Version: 102
        ShadingModel: "phong"
        Properties70:  {
            P: "DiffuseColor", "Color", "", "A",0.25,0.48,0.78
        }
    }
    AnimationStack: 400, "AnimStack::IdleLoop", "" {
        Properties70:  {
            P: "LocalStart", "KTime", "Time", "",0
            P: "LocalStop", "KTime", "Time", "",92372316000
        }
    }
}
Connections:  {
    C: "OO",100,200
    C: "OO",300,200
    C: "OO",200,0
}
"#
    .to_vec()
}

/// Skeleton-only ASCII FBX 7.4 (0 mesh faces, 3 hierarchical bones + animation).
fn sample_skeleton_only_fbx() -> Vec<u8> {
    br#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
    FBXHeaderVersion: 1003
    FBXVersion: 7400
    Creator: "MotionCapture Exporter"
}
Objects:  {
    NodeAttribute: 11, "NodeAttribute::Hips", "LimbNode" {
        TypeFlags: "Skeleton"
    }
    NodeAttribute: 12, "NodeAttribute::Spine", "LimbNode" {
        TypeFlags: "Skeleton"
    }
    NodeAttribute: 13, "NodeAttribute::Head", "LimbNode" {
        TypeFlags: "Skeleton"
    }
    Model: 21, "Model::Hips", "LimbNode" {
        Properties70:  {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,0,0
        }
    }
    Model: 22, "Model::Spine", "LimbNode" {
        Properties70:  {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,50,0
        }
    }
    Model: 23, "Model::Head", "LimbNode" {
        Properties70:  {
            P: "Lcl Translation", "Lcl Translation", "", "A",0,50,0
        }
    }
    AnimationStack: 40, "AnimStack::WalkCycle", "" {
        Properties70:  {
            P: "LocalStart", "KTime", "Time", "",0
            P: "LocalStop", "KTime", "Time", "",46186158000
        }
    }
}
Connections:  {
    C: "OO",11,21
    C: "OO",12,22
    C: "OO",13,23
    C: "OO",21,0
    C: "OO",22,21
    C: "OO",23,22
}
"#
    .to_vec()
}

/// Minimal Binary FBX 7.4 builder for a single 3D pyramid mesh.
fn sample_binary_fbx_pyramid() -> Vec<u8> {
    enum Prop {
        I32(i32),
        I64(i64),
        Str(String),
        F64Arr(Vec<f64>),
        I32Arr(Vec<i32>),
    }

    fn write_prop(buf: &mut Vec<u8>, p: &Prop) {
        match p {
            Prop::I32(v) => {
                buf.push(b'I');
                buf.extend_from_slice(&v.to_le_bytes());
            }
            Prop::I64(v) => {
                buf.push(b'L');
                buf.extend_from_slice(&v.to_le_bytes());
            }
            Prop::Str(s) => {
                buf.push(b'S');
                buf.extend_from_slice(&(s.len() as u32).to_le_bytes());
                buf.extend_from_slice(s.as_bytes());
            }
            Prop::F64Arr(arr) => {
                buf.push(b'd');
                buf.extend_from_slice(&(arr.len() as u32).to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes()); // uncompressed
                buf.extend_from_slice(&((arr.len() * 8) as u32).to_le_bytes());
                for v in arr {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
            Prop::I32Arr(arr) => {
                buf.push(b'i');
                buf.extend_from_slice(&(arr.len() as u32).to_le_bytes());
                buf.extend_from_slice(&0u32.to_le_bytes());
                buf.extend_from_slice(&((arr.len() * 4) as u32).to_le_bytes());
                for v in arr {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
    }

    struct NodeSpec {
        name: &'static str,
        props: Vec<Prop>,
        children: Vec<NodeSpec>,
    }

    fn write_node(out: &mut Vec<u8>, node: &NodeSpec) {
        let header_pos = out.len();
        out.extend_from_slice(&[0u8; 12]); // end_offset, num_props, prop_list_len
        out.push(node.name.len() as u8);
        out.extend_from_slice(node.name.as_bytes());

        let props_start = out.len();
        for prop in &node.props {
            write_prop(out, prop);
        }
        let prop_list_len = (out.len() - props_start) as u32;

        if !node.children.is_empty() {
            for child in &node.children {
                write_node(out, child);
            }
            // Null record sentinel terminating nested children (13 zero bytes in v7.4).
            out.extend_from_slice(&[0u8; 13]);
        }

        let end_offset = out.len() as u32;
        out[header_pos..header_pos + 4].copy_from_slice(&end_offset.to_le_bytes());
        out[header_pos + 4..header_pos + 8]
            .copy_from_slice(&(node.props.len() as u32).to_le_bytes());
        out[header_pos + 8..header_pos + 12].copy_from_slice(&prop_list_len.to_le_bytes());
    }

    let mut out = Vec::new();
    out.extend_from_slice(b"Kaydara FBX Binary  \0\x1a\0");
    out.extend_from_slice(&7400u32.to_le_bytes());

    let root_nodes = vec![
        NodeSpec {
            name: "FBXHeaderExtension",
            props: vec![],
            children: vec![
                NodeSpec {
                    name: "FBXVersion",
                    props: vec![Prop::I32(7400)],
                    children: vec![],
                },
                NodeSpec {
                    name: "Creator",
                    props: vec![Prop::Str("BinaryTestExporter".to_owned())],
                    children: vec![],
                },
            ],
        },
        NodeSpec {
            name: "Objects",
            props: vec![],
            children: vec![
                NodeSpec {
                    name: "Geometry",
                    props: vec![
                        Prop::I64(1),
                        Prop::Str("PyramidMesh\0\x01Geometry".to_owned()),
                        Prop::Str("Mesh".to_owned()),
                    ],
                    children: vec![
                        NodeSpec {
                            name: "Vertices",
                            props: vec![Prop::F64Arr(vec![
                                -1.0, 0.0, -1.0, 1.0, 0.0, -1.0, 1.0, 0.0, 1.0, -1.0, 0.0, 1.0,
                                0.0, 1.8, 0.0,
                            ])],
                            children: vec![],
                        },
                        NodeSpec {
                            name: "PolygonVertexIndex",
                            props: vec![Prop::I32Arr(vec![
                                0, 1, 2, -4, 0, 1, -5, 1, 2, -5, 2, 3, -5, 3, 0, -5,
                            ])],
                            children: vec![],
                        },
                    ],
                },
                NodeSpec {
                    name: "Model",
                    props: vec![
                        Prop::I64(2),
                        Prop::Str("BinaryPyramid\0\x01Model".to_owned()),
                        Prop::Str("Mesh".to_owned()),
                    ],
                    children: vec![],
                },
            ],
        },
        NodeSpec {
            name: "Connections",
            props: vec![],
            children: vec![
                NodeSpec {
                    name: "C",
                    props: vec![Prop::Str("OO".to_owned()), Prop::I64(1), Prop::I64(2)],
                    children: vec![],
                },
                NodeSpec {
                    name: "C",
                    props: vec![Prop::Str("OO".to_owned()), Prop::I64(2), Prop::I64(0)],
                    children: vec![],
                },
            ],
        },
    ];

    for node in &root_nodes {
        write_node(&mut out, node);
    }
    // Top-level null record sentinel.
    out.extend_from_slice(&[0u8; 13]);
    out
}

/// Build a tiny valid 8x8 colored PNG checkerboard in memory.
fn sample_png_texture() -> Vec<u8> {
    let mut rgba = vec![0u8; 8 * 8 * 4];
    for y in 0..8usize {
        for x in 0..8usize {
            let i = (y * 8 + x) * 4;
            let checker = (x + y) % 2 == 0;
            rgba[i] = if checker { 220 } else { 40 };
            rgba[i + 1] = if checker { 80 } else { 140 };
            rgba[i + 2] = if checker { 60 } else { 210 };
            rgba[i + 3] = 255;
        }
    }
    let mut out = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    encoder
        .write_image(&rgba, 8, 8, image::ExtendedColorType::Rgba8)
        .expect("encode texture png");
    out
}

/// Build a valid binary GLB (glTF 2.0) cube with UVs and an embedded PNG texture.
fn sample_glb_textured_cube() -> Vec<u8> {
    let positions: [[f32; 3]; 8] = [
        [-1.0, -1.0, 1.0],
        [1.0, -1.0, 1.0],
        [1.0, 1.0, 1.0],
        [-1.0, 1.0, 1.0],
        [-1.0, -1.0, -1.0],
        [1.0, -1.0, -1.0],
        [1.0, 1.0, -1.0],
        [-1.0, 1.0, -1.0],
    ];
    let uvs: [[f32; 2]; 8] = [
        [0.0, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
        [0.0, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
    ];
    let indices: [u16; 36] = [
        0, 1, 2, 0, 2, 3, 5, 4, 7, 5, 7, 6, 4, 0, 3, 4, 3, 7, 1, 5, 6, 1, 6, 2, 3, 2, 6, 3, 6, 7,
        4, 5, 1, 4, 1, 0,
    ];
    let png = sample_png_texture();

    let mut bin = Vec::new();
    let pos_offset = bin.len();
    for p in positions {
        for c in p {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let pos_len = bin.len() - pos_offset;

    let uv_offset = bin.len();
    for uv in uvs {
        for c in uv {
            bin.extend_from_slice(&c.to_le_bytes());
        }
    }
    let uv_len = bin.len() - uv_offset;

    let idx_offset = bin.len();
    for i in indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - idx_offset;
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let img_offset = bin.len();
    bin.extend_from_slice(&png);
    let img_len = png.len();
    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let gltf_json = json!({
        "asset": { "version": "2.0", "generator": "inflow GLB Test" },
        "scene": 0,
        "scenes": [{ "name": "StudioScene", "nodes": [0] }],
        "nodes": [{ "name": "TexturedCrate", "mesh": 0 }],
        "meshes": [{
            "name": "CrateMesh",
            "primitives": [{
                "attributes": { "POSITION": 0, "TEXCOORD_0": 1 },
                "indices": 2,
                "material": 0
            }]
        }],
        "materials": [{
            "name": "CrateCheckerMat",
            "pbrMetallicRoughness": {
                "baseColorTexture": { "index": 0 },
                "metallicFactor": 0.1,
                "roughnessFactor": 0.6
            }
        }],
        "textures": [{ "source": 0 }],
        "images": [{ "name": "crate_albedo.png", "bufferView": 3, "mimeType": "image/png" }],
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": uv_offset, "byteLength": uv_len, "target": 34962 },
            { "buffer": 0, "byteOffset": idx_offset, "byteLength": idx_len, "target": 34963 },
            { "buffer": 0, "byteOffset": img_offset, "byteLength": img_len }
        ],
        "accessors": [
            { "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3", "min": [-1,-1,-1], "max": [1,1,1] },
            { "bufferView": 1, "componentType": 5126, "count": 8, "type": "VEC2" },
            { "bufferView": 2, "componentType": 5123, "count": 36, "type": "SCALAR" }
        ]
    });

    let mut json_bytes = serde_json::to_vec(&gltf_json).expect("serialize gltf");
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2u32.to_le_bytes());
    glb.extend_from_slice(&(total_len as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F_534Au32.to_le_bytes()); // JSON
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E_4942u32.to_le_bytes()); // BIN
    glb.extend_from_slice(&bin);
    glb
}

fn sample_gltf_with_data_uri_and_external_tex() -> Vec<u8> {
    let mut raw = Vec::new();
    for p in [[0.0f32, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 2.0, 0.5]] {
        for c in p {
            raw.extend_from_slice(&c.to_le_bytes());
        }
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
    let doc = json!({
        "asset": { "version": "2.0" },
        "nodes": [{ "name": "DataUriTriangle", "mesh": 0 }],
        "meshes": [{ "name": "TriMesh", "primitives": [{ "attributes": { "POSITION": 0 }, "material": 0 }] }],
        "materials": [{
            "name": "ExternalTexMat",
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.3, 0.65, 0.9, 1.0],
                "baseColorTexture": { "index": 0 }
            }
        }],
        "textures": [{ "source": 0 }],
        "images": [{ "uri": "../../etc/secret_texture.png" }],
        "buffers": [{ "byteLength": raw.len(), "uri": format!("data:application/octet-stream;base64,{b64}") }],
        "bufferViews": [{ "buffer": 0, "byteOffset": 0, "byteLength": raw.len() }],
        "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0,0,0], "max": [2,2,0.5] }]
    });
    serde_json::to_vec(&doc).expect("serialize gltf json")
}

fn sample_obj_multi_group() -> Vec<u8> {
    br#"# Test multi-group Wavefront OBJ
mtllib ../../secret/materials.mtl
o ChassisBase
v -1.0 0.0 -1.0
v  1.0 0.0 -1.0
v  1.0 0.0  1.0
v -1.0 0.0  1.0
v -1.0 0.6 -1.0
v  1.0 0.6 -1.0
v  1.0 0.6  1.0
v -1.0 0.6  1.0
usemtl MetalPaint
f 1 2 3 4
f 5 6 7 8
f 1 2 6 5
f 2 3 7 6
f 3 4 8 7
f 4 1 5 8

o TurretTop
v -0.4 0.6 -0.4
v  0.4 0.6 -0.4
v  0.4 0.6  0.4
v -0.4 0.6  0.4
v  0.0 1.4  0.0
f 9 10 13
f 10 11 13
f 11 12 13
f 12 9 13
"#
    .to_vec()
}

fn sample_ascii_stl() -> Vec<u8> {
    br#"solid GearBracket
  facet normal 0 0 1
    outer loop
      vertex 0 0 0
      vertex 2 0 0
      vertex 1 2 0
    endloop
  endfacet
  facet normal 0 1 0
    outer loop
      vertex 0 0 0
      vertex 2 0 0
      vertex 1 1 2
    endloop
  endfacet
  facet normal 1 0 0
    outer loop
      vertex 2 0 0
      vertex 1 2 0
      vertex 1 1 2
    endloop
  endfacet
  facet normal -1 0 0
    outer loop
      vertex 1 2 0
      vertex 0 0 0
      vertex 1 1 2
    endloop
  endfacet
endsolid GearBracket
"#
    .to_vec()
}

fn sample_binary_stl() -> Vec<u8> {
    let mut out = Vec::new();
    let mut header = [0u8; 80];
    let label = b"BinarySTLWidget";
    header[..label.len()].copy_from_slice(label);
    out.extend_from_slice(&header);
    let tris: [([f32; 3], [[f32; 3]; 3]); 4] = [
        (
            [0.0, 0.0, -1.0],
            [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 2.0, 0.0]],
        ),
        (
            [0.0, -1.0, 0.5],
            [[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [1.0, 1.0, 2.0]],
        ),
        (
            [1.0, 0.5, 0.5],
            [[2.0, 0.0, 0.0], [1.0, 2.0, 0.0], [1.0, 1.0, 2.0]],
        ),
        (
            [-1.0, 0.5, 0.5],
            [[1.0, 2.0, 0.0], [0.0, 0.0, 0.0], [1.0, 1.0, 2.0]],
        ),
    ];
    out.extend_from_slice(&(tris.len() as u32).to_le_bytes());
    for (n, verts) in tris {
        for c in n {
            out.extend_from_slice(&c.to_le_bytes());
        }
        for v in verts {
            for c in v {
                out.extend_from_slice(&c.to_le_bytes());
            }
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out
}

fn sample_3mf_archive() -> Vec<u8> {
    let model_xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02">
  <metadata name="Title">MotorHousing3MF</metadata>
  <metadata name="Application">inflow CAD Suite</metadata>
  <metadata name="Designer">Ada</metadata>
  <resources>
    <object id="1" name="HousingBody" type="model">
      <mesh>
        <vertices>
          <vertex x="0" y="0" z="0" />
          <vertex x="20" y="0" z="0" />
          <vertex x="20" y="20" z="0" />
          <vertex x="0" y="20" z="0" />
          <vertex x="10" y="10" z="18" />
        </vertices>
        <triangles>
          <triangle v1="0" v2="1" v3="2" />
          <triangle v1="0" v2="2" v3="3" />
          <triangle v1="0" v2="1" v3="4" />
          <triangle v1="1" v2="2" v3="4" />
          <triangle v1="2" v2="3" v3="4" />
          <triangle v1="3" v2="0" v3="4" />
        </triangles>
      </mesh>
    </object>
  </resources>
  <build>
    <item objectid="1" transform="1 0 0 0 1 0 0 0 1 5 0 0" />
  </build>
</model>"#;

    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        writer
            .start_file("3D/3dmodel.model", SimpleFileOptions::default())
            .expect("start 3mf xml entry");
        writer
            .write_all(model_xml.as_bytes())
            .expect("write 3mf xml");
        writer.finish().expect("finish 3mf zip");
    }
    cursor.into_inner()
}

fn default_parser() -> Model3dParser {
    Model3dParser::try_new(Arc::new(SoftwareModelRenderer)).expect("model 3d parser")
}

#[test]
fn parses_ascii_fbx_and_renders_primary_snapshot() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_ascii_fbx_cube(),
            "model/vnd.autodesk.fbx",
            "hero_character.fbx",
        ))
        .expect("parse ascii fbx");

    assert_eq!(doc.parser_id(), MODEL_3D_PARSER_ID);
    assert!(doc.text().contains("HeroCharacter"));
    assert!(doc.text().contains("ArmorSteel"));
    assert!(doc.text().contains("IdleLoop"));
    assert_eq!(doc.metadata()["modelFormat"], json!("FBX 7.4 (ASCII)"));
    assert_eq!(doc.metadata()["triangleCount"], json!(12));
    assert_eq!(doc.metadata()["materialCount"], json!(1));
    assert_eq!(doc.metadata()["animationCount"], json!(1));
    assert_eq!(doc.metadata()["snapshot_count"], json!(1));
    assert_eq!(doc.snapshots().len(), 1);

    let primary = &doc.snapshots()[0];
    assert_eq!(primary.role(), "primary");
    assert_eq!(primary.kind(), "model_3d");
    assert_eq!(primary.mime_type(), "image/png");
    assert_valid_rendered_png(primary.data(), 640, 640);
}

#[test]
fn parses_binary_fbx_and_renders_snapshot() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_binary_fbx_pyramid(),
            "application/octet-stream",
            "pyramid.fbx",
        ))
        .expect("parse binary fbx");

    assert_eq!(doc.metadata()["modelFormat"], json!("FBX 7.4 (Binary)"));
    assert_eq!(doc.metadata()["triangleCount"], json!(6));
    assert!(doc.text().contains("BinaryPyramid"));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn parses_skeleton_only_fbx_and_renders_wireframe_snapshot() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_skeleton_only_fbx(),
            "model/vnd.autodesk.fbx",
            "walk_cycle.fbx",
        ))
        .expect("skeleton-only fbx must succeed");

    assert_eq!(doc.metadata()["triangleCount"], json!(0));
    assert_eq!(doc.metadata()["boneCount"], json!(3));
    assert_eq!(doc.metadata()["animationCount"], json!(1));
    assert!(doc.text().contains("WalkCycle"));
    assert!(doc.text().contains("Hips"));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn parses_glb_with_embedded_texture_and_renders_snapshot() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_glb_textured_cube(),
            "model/gltf-binary",
            "crate.glb",
        ))
        .expect("parse textured glb");

    assert_eq!(doc.metadata()["modelFormat"], json!("glTF 2.0 (GLB)"));
    assert_eq!(doc.metadata()["triangleCount"], json!(12));
    assert_eq!(doc.metadata()["embeddedTextureCount"], json!(1));
    assert_eq!(doc.metadata()["textureCount"], json!(1));
    assert!(doc.text().contains("TexturedCrate"));
    assert!(doc.text().contains("CrateCheckerMat"));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn parses_gltf_data_uri_and_ignores_external_texture_paths_safely() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_gltf_with_data_uri_and_external_tex(),
            "model/gltf+json",
            "scene.gltf",
        ))
        .expect("parse gltf json");

    assert_eq!(doc.metadata()["triangleCount"], json!(1));
    assert_eq!(doc.metadata()["textureCount"], json!(1));
    assert_eq!(doc.metadata()["embeddedTextureCount"], json!(0));
    assert!(
        !doc.text().contains("../../etc"),
        "raw traversal path must never leak into canonical text: {}",
        doc.text()
    );
    assert!(doc
        .warnings()
        .iter()
        .any(|w| w.contains("external texture")));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn parses_wavefront_obj_without_reading_external_mtl() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_obj_multi_group(),
            "model/obj",
            "tank.obj",
        ))
        .expect("parse obj");

    assert_eq!(doc.metadata()["modelFormat"], json!("Wavefront OBJ"));
    assert_eq!(doc.metadata()["meshCount"], json!(2));
    assert!(doc.text().contains("ChassisBase"));
    assert!(doc.text().contains("TurretTop"));
    assert!(
        !doc.text().contains("../../secret"),
        "raw mtllib traversal path must be sanitized"
    );
    assert!(doc.warnings().iter().any(|w| w.contains("MTL")));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn parses_ascii_and_binary_stl_and_renders_snapshots() {
    let parser = default_parser();
    for (name, bytes, expected_format) in [
        ("gear.stl", sample_ascii_stl(), "STL (ASCII)"),
        ("widget.stl", sample_binary_stl(), "STL (Binary)"),
    ] {
        let doc = parser
            .parse(&parse_input(bytes, "model/stl", name))
            .unwrap_or_else(|e| panic!("parse {name}: {e}"));
        assert_eq!(doc.metadata()["modelFormat"], json!(expected_format));
        assert_eq!(doc.metadata()["triangleCount"], json!(4));
        assert_eq!(doc.snapshots().len(), 1);
        assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
    }
}

#[test]
fn parses_3mf_archive_with_metadata_and_transform() {
    let parser = default_parser();
    let doc = parser
        .parse(&parse_input(
            sample_3mf_archive(),
            "model/3mf",
            "housing.3mf",
        ))
        .expect("parse 3mf");

    assert_eq!(doc.title(), Some("MotorHousing3MF"));
    assert_eq!(doc.metadata()["modelFormat"], json!("3MF"));
    assert_eq!(doc.metadata()["triangleCount"], json!(6));
    assert!(doc.text().contains("HousingBody"));
    assert!(doc.text().contains("inflow CAD Suite"));
    assert_eq!(doc.snapshots().len(), 1);
    assert_valid_rendered_png(doc.snapshots()[0].data(), 640, 640);
}

#[test]
fn contact_sheet_option_emits_primary_and_four_view_sheet() {
    let options = SnapshotRenderOptions {
        width: 512,
        height: 512,
        generate_contact_sheet: true,
        ..SnapshotRenderOptions::default()
    };
    let parser =
        Model3dParser::with_options(Arc::new(SoftwareModelRenderer), options).expect("parser");
    let doc = parser
        .parse(&parse_input(
            sample_ascii_fbx_cube(),
            "model/vnd.autodesk.fbx",
            "hero.fbx",
        ))
        .expect("parse with contact sheet");

    assert_eq!(doc.snapshots().len(), 2);
    assert_eq!(doc.snapshots()[0].role(), "primary");
    assert_eq!(doc.snapshots()[1].role(), "contact_sheet");
    assert_valid_rendered_png(doc.snapshots()[0].data(), 512, 512);
    assert_valid_rendered_png(doc.snapshots()[1].data(), 512, 512);
}

#[test]
fn renderer_off_and_render_failure_preserve_canonical_text_gracefully() {
    let off_parser = Model3dParser::try_new(Arc::new(NullModelRenderer)).expect("off parser");
    let off_doc = off_parser
        .parse(&parse_input(
            sample_ascii_fbx_cube(),
            "model/vnd.autodesk.fbx",
            "hero.fbx",
        ))
        .expect("parse with renderer off");
    assert!(off_doc.text().contains("HeroCharacter"));
    assert!(off_doc.snapshots().is_empty());
    assert!(off_doc.warnings().iter().any(|w| w.contains("disabled")));

    struct FailingRenderer;
    impl ModelSnapshotRenderer for FailingRenderer {
        fn name(&self) -> &'static str {
            "failing-test-renderer"
        }
        fn available(&self) -> bool {
            true
        }
        fn render_snapshots(
            &self,
            _scene: &ModelScene,
            _input: Option<&ParseInput>,
            _options: &SnapshotRenderOptions,
        ) -> Result<Vec<RenderedSnapshot>> {
            Err(IwError::new(
                ErrorCode::ModelRenderFailed,
                "simulated render timeout",
            ))
        }
    }

    let degraded_parser =
        Model3dParser::try_new(Arc::new(FailingRenderer)).expect("degraded parser");
    let degraded_doc = degraded_parser
        .parse(&parse_input(
            sample_ascii_fbx_cube(),
            "model/vnd.autodesk.fbx",
            "hero.fbx",
        ))
        .expect("render failure must degrade gracefully");
    assert!(degraded_doc.text().contains("HeroCharacter"));
    assert!(degraded_doc.snapshots().is_empty());
    assert!(degraded_doc
        .warnings()
        .iter()
        .any(|w| w.contains("simulated render timeout")));
}

#[test]
fn rejects_corrupt_empty_and_oversized_3d_models_safely() {
    let parser = default_parser();

    for (name, mime, bytes, expected) in [
        (
            "bad.fbx",
            "model/vnd.autodesk.fbx",
            b"not a valid fbx payload".to_vec(),
            ErrorCode::InvalidModel3d,
        ),
        (
            "bad.glb",
            "model/gltf-binary",
            b"glTF\x02\x00\x00\x00corrupt".to_vec(),
            ErrorCode::InvalidModel3d,
        ),
        (
            "bad.3mf",
            "model/3mf",
            b"not a zip file".to_vec(),
            ErrorCode::InvalidModel3d,
        ),
        (
            "empty.obj",
            "model/obj",
            b"# comment only\n".to_vec(),
            ErrorCode::Model3dEmpty,
        ),
    ] {
        let err = parser
            .parse(&parse_input(bytes, mime, name))
            .expect_err("invalid input must fail");
        assert_eq!(err.code(), expected, "unexpected code for {name}: {err}");
    }

    let registry = ParserRegistry::new()
        .with_max_model_input_bytes(64)
        .expect("registry with tight model size cap");
    let mut registry = registry;
    registry
        .register(Arc::new(default_parser()))
        .expect("register");
    let err = registry
        .parse(&parse_input(
            sample_ascii_fbx_cube(),
            "model/vnd.autodesk.fbx",
            "large.fbx",
        ))
        .expect_err("oversized 3D model must be rejected before parsing");
    assert_eq!(err.code(), ErrorCode::InputTooLarge);
}

#[test]
fn parse_handler_commits_3d_document_and_persists_snapshots_in_sqlite_and_object_store() {
    let dir = TempDataDir::new();
    let db = Arc::new(Db::open(dir.join("db.sqlite")).expect("open db"));
    index::ensure_current(&db, &TextChunker::new()).expect("prepare chunk index");
    let objects = ObjectStore::new(dir.join("objects"));
    let fbx_bytes = sample_ascii_fbx_cube();
    let stored = objects.put_bytes(&fbx_bytes).expect("store fbx bytes");

    let now = utc_now();
    let item = Item::from_parts(
        ItemId::new_v7(),
        "HeroCharacter.fbx",
        ItemType::Model3d,
        SecurityLevel::Normal,
        CloudPolicy::LocalOnly,
        1,
        now,
        now,
        None,
        None,
        None,
        &[],
        None,
    )
    .expect("valid item");
    let asset = Asset::from_parts(
        AssetId::new_v7(),
        item.id(),
        StorageMode::Managed,
        "HeroCharacter.fbx",
        "model/vnd.autodesk.fbx",
        stored.size_bytes(),
        stored.sha256(),
        now,
        Some(stored.key()),
    )
    .expect("valid asset");
    let source = Source::from_parts(
        SourceId::new_v7(),
        item.id(),
        SourceKind::File,
        "HeroCharacter.fbx",
        now,
        None,
        JsonMap::new(),
    )
    .expect("valid source");

    db.write(|tx| {
        repositories::insert_item(tx, &item)?;
        repositories::add_source(tx, &source)?;
        repositories::add_asset(tx, &asset)
    })
    .expect("seed item, source and asset");

    let settings = ParsingSettings::default()
        .merge(
            serde_json::json!({
                "model_renderer": "software",
                "model_snapshot_size": "512",
                "model_snapshot_views": "sheet"
            })
            .as_object()
            .expect("json object"),
        )
        .expect("valid settings");
    let registry = Arc::new(build_default_registry(&settings).expect("default registry"));
    let handler = ParseHandler::try_new(Arc::clone(&db), objects.clone(), registry)
        .expect("build parse handler");
    let mut handlers = HandlerRegistry::new();
    handlers.register(handler).expect("register parse handler");
    let queue = JobQueue::new(Arc::clone(&db));
    queue
        .enqueue_item(item.id(), 0, Utc::now())
        .expect("enqueue parse job");
    let worker = Worker::new(queue.clone(), handlers);
    let claim_time = Utc::now();
    let job = queue
        .claim_next(claim_time, 300, Some(JobType::ParseDocument))
        .expect("claim parse job")
        .expect("parse job exists");
    let outcome = worker
        .process_job(&job, claim_time)
        .expect("process parse job");
    assert_eq!(outcome.status(), inflow_domain::enums::JobStatus::Succeeded);

    let snapshots = db
        .read(|conn| snapshots_for_item_latest(conn, item.id()))
        .expect("query snapshots");
    assert_eq!(snapshots.len(), 2);
    assert_eq!(snapshots[0].role, SnapshotRole::Primary);
    assert_eq!(snapshots[0].kind, SnapshotKind::Model3d);
    assert_eq!(snapshots[0].mime_type, "image/png");
    assert_eq!(snapshots[0].width, 512);
    assert_eq!(snapshots[0].height, 512);
    assert_eq!(snapshots[1].role, SnapshotRole::ContactSheet);

    let primary_bytes = objects
        .read_bytes(&snapshots[0].object_key, limits::MAX_SNAPSHOT_BYTES)
        .expect("read primary snapshot from object store");
    assert_valid_rendered_png(&primary_bytes, 512, 512);
    let sheet_bytes = objects
        .read_bytes(&snapshots[1].object_key, limits::MAX_SNAPSHOT_BYTES)
        .expect("read contact sheet from object store");
    assert_valid_rendered_png(&sheet_bytes, 512, 512);

    let docs = db
        .read(|conn| repositories::documents_for_item(conn, item.id()))
        .expect("read committed docs");
    let committed_doc = docs.first().expect("document exists");
    assert!(committed_doc.canonical_text().contains("HeroCharacter"));
    assert!(committed_doc.canonical_text().contains("ArmorSteel"));
}
