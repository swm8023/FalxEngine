#![cfg(not(target_arch = "wasm32"))]

//! Host-only FBX (Binary & ASCII) model, rig, morph-target, and animation importer backed by `ufbx`.

use crate::import_gltf::{
    ImportedGltf, ImportedGltfImage, ImportedGltfMaterial, ImportedGltfMesh, ImportedGltfNode,
    compute_vertex_tangents, sanitize_sub_name,
};
use crate::legacy_v1_toml::{
    LEGACY_IDENTITY_UV, LegacyMapInfo, LegacyMapSlot as MapSlot, LegacyMaterialV1Data,
    LegacyPbrFeatures,
};
use crate::meta::{AnimationInfo, ModelInfo, SkinInfo, TextureType};
use falx_runtime::{
    fileloader::{
        cooked::{
            AlphaMode, AnimationClipAsset, MAX_COOKED_ENTRY, MeshAsset, MeshVertex, SubMesh,
            TrackProperty, TransformTrack,
        },
        uid::builtin_uids,
    },
    foundation::{
        Error, Result, Transform,
        binary::{Sha256, hex_encode},
        ensure,
    },
    rig::{Binding, Interpolation, Node, Rig, Skin, Weights},
};
use glam::{Quat, Vec3};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const MAX_BAKED_SAMPLES: usize = 99_999;
const DEFAULT_SAMPLE_FPS: f64 = 30.0;
const MAX_SAMPLE_FPS: f64 = 60.0;

#[derive(Clone, Debug, PartialEq)]
pub struct RawFbxMorphDelta {
    pub vertex_index: u32,
    pub dp: [f32; 3],
    pub dn: [f32; 3],
    pub dt: [f32; 3],
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RawFbxMorphSet {
    pub names: Vec<String>,
    pub default_weights: Vec<f32>,
    pub per_target: Vec<Vec<RawFbxMorphDelta>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RawFbxMorphTrack {
    pub target_node: String,
    pub node_index: Option<u32>,
    pub target_name: String,
    pub target_index: u32,
    pub times: Vec<f32>,
    pub weights: Vec<f32>,
}

#[derive(Clone, Debug)]
pub struct ImportedFbx {
    pub model: ImportedGltf,
    pub mesh_morphs: Vec<Option<RawFbxMorphSet>>,
}

/// Returns `true` when `path` ends with `.fbx` (case-insensitive).
pub fn is_fbx_path(path: &str) -> bool {
    std::path::Path::new(path)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("fbx"))
}

/// Imports an FBX (Binary or ASCII) payload from memory into Falx's normalized model representation
/// plus raw sparse morph-target payloads per mesh.
pub fn import_fbx(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    generate_tangents: bool,
) -> Result<ImportedFbx> {
    validate_scale(source_path, scale)?;
    let scene = load_fbx_scene(source_path, bytes)?;

    let (materials, images, mat_id_to_index) = extract_materials_and_images(&scene);
    let active_meshes = collect_active_meshes(&scene);
    let mesh_id_to_index: BTreeMap<u32, usize> = active_meshes
        .iter()
        .enumerate()
        .map(|(i, m)| (m.element.typed_id, i))
        .collect();

    let mut graph = build_node_graph(&scene, &mesh_id_to_index, scale)?;

    let mut meshes = Vec::with_capacity(active_meshes.len());
    let mut mesh_morphs = Vec::with_capacity(active_meshes.len());
    let mut mesh_weights_list: Vec<Vec<Weights>> = Vec::with_capacity(active_meshes.len());
    let mut skin_infos = Vec::new();
    let mut morph_bindings = MorphBindingTable::default();

    for (mi, &ufbx_mesh) in active_meshes.iter().enumerate() {
        let extracted = extract_mesh(
            source_path,
            mi,
            ufbx_mesh,
            &mat_id_to_index,
            scale,
            generate_tangents,
        )?;

        let mesh_weights = extract_mesh_skin(
            mi,
            &extracted,
            ufbx_mesh,
            scale,
            &mut graph,
            &mut skin_infos,
        )?;

        let (morph_set, channel_refs) =
            extract_mesh_morphs(ufbx_mesh, &extracted.logical_to_output, scale);
        morph_bindings.register_mesh(mi, &graph, &channel_refs);

        meshes.push(extracted.mesh);
        mesh_morphs.push(morph_set);
        mesh_weights_list.push(mesh_weights);
    }

    if !graph.rig_nodes.is_empty() {
        let rig = Rig {
            nodes: graph.rig_nodes.clone(),
            skins: graph.rig_skins.clone(),
            roots: graph.roots.clone(),
            diagnostic: None,
        };
        rig.order()
            .map_err(|e| Error(format!("{source_path}: invalid FBX rig: {e}")))?;

        for (mesh, weights) in meshes.iter_mut().zip(mesh_weights_list) {
            mesh.mesh.binding = Some(Box::new(Binding {
                rig: rig.clone(),
                weights,
            }));
        }
    }

    let mut animation_names = Vec::with_capacity(scene.anim_stacks.len());
    let mut animations = Vec::with_capacity(scene.anim_stacks.len());
    for (index, stack) in scene.anim_stacks.iter().enumerate() {
        let (clip, morph_tracks) =
            bake_anim_stack(source_path, &scene, stack, index, scale, &graph, &morph_bindings)?;
        let raw_name = stack.element.name.trim();
        let fallback = format!("anim_{index}");
        let sanitized = sanitize_sub_name(raw_name, &fallback);
        let unnamed = raw_name.is_empty();
        let track_hash = compute_clip_track_hash(&clip, &morph_tracks);
        let track_count = clip.tracks.len() + morph_tracks.len();
        let keyframe_count = clip.tracks.iter().map(|t| t.times.len()).sum::<usize>()
            + morph_tracks.iter().map(|m| m.times.len()).sum::<usize>();

        animation_names.push(sanitized.clone());
        animations.push(AnimationInfo {
            name: if unnamed {
                sanitized
            } else {
                raw_name.to_owned()
            },
            unnamed,
            track_hash,
            duration: clip.duration,
            tracks: track_count,
            keyframes: keyframe_count,
        });
    }

    let texture_types = infer_texture_types(&images, &materials);

    Ok(ImportedFbx {
        model: ImportedGltf {
            info: ModelInfo {
                variants: Vec::new(),
                material_version: 1,
                skins: skin_infos,
                texture_types,
                animations,
            },
            meshes,
            materials,
            images,
            animation_names,
            nodes: graph.gltf_nodes,
        },
        mesh_morphs,
    })
}

/// Evaluates the `index`-th `AnimStack` from an FBX payload and returns the baked TRS
/// `AnimationClipAsset`, sampled `RawFbxMorphTrack`s, and matching rest `Rig`.
pub fn import_fbx_clip_with_rest_rig(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    index: usize,
) -> Result<(AnimationClipAsset, Vec<RawFbxMorphTrack>, Rig)> {
    validate_scale(source_path, scale)?;
    let scene = load_fbx_scene(source_path, bytes)?;
    let stack = scene.anim_stacks.get(index).ok_or_else(|| {
        Error(format!(
            "{source_path}: animation index {index} out of range (count {})",
            scene.anim_stacks.len()
        ))
    })?;

    let active_meshes = collect_active_meshes(&scene);
    let mesh_id_to_index: BTreeMap<u32, usize> = active_meshes
        .iter()
        .enumerate()
        .map(|(i, m)| (m.element.typed_id, i))
        .collect();

    let graph = build_node_graph(&scene, &mesh_id_to_index, scale)?;
    let mut morph_bindings = MorphBindingTable::default();
    for (mi, &ufbx_mesh) in active_meshes.iter().enumerate() {
        let channel_refs = collect_mesh_morph_channels(ufbx_mesh);
        morph_bindings.register_mesh(mi, &graph, &channel_refs);
    }

    let (clip, morph_tracks) =
        bake_anim_stack(source_path, &scene, stack, index, scale, &graph, &morph_bindings)?;
    let rest_rig = Rig {
        nodes: graph.rig_nodes,
        skins: Vec::new(),
        roots: graph.roots,
        diagnostic: None,
    };
    rest_rig
        .order()
        .map_err(|e| Error(format!("{source_path}: invalid FBX rest rig: {e}")))?;

    Ok((clip, morph_tracks, rest_rig))
}

fn validate_scale(source_path: &str, scale: f32) -> Result<()> {
    ensure(
        scale.is_finite() && scale > 0.0,
        &format!("{source_path}: invalid FBX import scale {scale}"),
    )
}

fn load_fbx_scene(source_path: &str, bytes: &[u8]) -> Result<ufbx::SceneRoot> {
    ensure(!bytes.is_empty(), &format!("{source_path}: empty FBX input"))?;
    let opts = ufbx::LoadOpts {
        file_format: ufbx::FileFormat::Fbx,
        target_axes: ufbx::CoordinateAxes::right_handed_y_up(),
        target_unit_meters: 1.0,
        space_conversion: ufbx::SpaceConversion::ModifyGeometry,
        geometry_transform_handling: ufbx::GeometryTransformHandling::ModifyGeometry,
        generate_missing_normals: true,
        normalize_normals: true,
        normalize_tangents: true,
        clean_skin_weights: true,
        use_blender_pbr_material: true,
        ..Default::default()
    };
    ufbx::load_memory(bytes, opts)
        .map_err(|e| Error(format!("{source_path}: invalid FBX: {e:?}")))
}

fn collect_active_meshes(scene: &ufbx::Scene) -> Vec<&ufbx::Mesh> {
    scene
        .meshes
        .iter()
        .map(std::ops::Deref::deref)
        .filter(|m| m.num_triangles > 0 && m.num_vertices > 0)
        .collect()
}

struct NodeGraph {
    gltf_nodes: Vec<ImportedGltfNode>,
    rig_nodes: Vec<Node>,
    rig_skins: Vec<Skin>,
    roots: Vec<usize>,
    node_id_to_index: BTreeMap<u32, usize>,
    index_to_node_id: Vec<u32>,
    node_paths: Vec<String>,
}

fn normalize_ufbx_quat(q: ufbx::Quat) -> Quat {
    let quat = Quat::from_xyzw(q.x as f32, q.y as f32, q.z as f32, q.w as f32);
    if quat.is_finite() && quat.length_squared() > 1e-12 {
        quat.normalize()
    } else {
        Quat::IDENTITY
    }
}

fn ufbx_vec3_to_f32(v: ufbx::Vec3, scale: f32, fallback: [f32; 3]) -> [f32; 3] {
    let out = [v.x as f32 * scale, v.y as f32 * scale, v.z as f32 * scale];
    if out.into_iter().all(f32::is_finite) {
        out
    } else {
        fallback
    }
}

fn build_node_graph(
    scene: &ufbx::Scene,
    mesh_id_to_index: &BTreeMap<u32, usize>,
    scale: f32,
) -> Result<NodeGraph> {
    let mut gltf_nodes = Vec::new();
    let mut rig_nodes = Vec::new();
    let mut node_id_to_index = BTreeMap::new();
    let mut index_to_node_id = Vec::new();
    let mut ufbx_nodes: Vec<&ufbx::Node> = Vec::new();

    for node in &scene.nodes {
        if node.is_root {
            continue;
        }
        let idx = gltf_nodes.len();
        node_id_to_index.insert(node.element.typed_id, idx);
        index_to_node_id.push(node.element.typed_id);
        ufbx_nodes.push(node);

        let raw_name = node.element.name.trim();
        let name = if raw_name.is_empty() {
            format!("Node_{idx}")
        } else {
            raw_name.replace('/', "_")
        };

        let xf = node.local_transform;
        let translation = ufbx_vec3_to_f32(xf.translation, scale, [0.0; 3]);
        let quat = normalize_ufbx_quat(xf.rotation);
        let (rz, ry, rx) = quat.to_euler(glam::EulerRot::ZYX);
        let node_scale = ufbx_vec3_to_f32(xf.scale, 1.0, [1.0; 3]);
        let mesh_index = node
            .mesh
            .as_deref()
            .and_then(|m| mesh_id_to_index.get(&m.element.typed_id).copied());

        gltf_nodes.push(ImportedGltfNode {
            name: name.clone(),
            parent: None,
            transform: Transform {
                translation,
                rotation: [rx, ry, rz],
                scale: node_scale,
            },
            mesh_index,
        });
        rig_nodes.push(Node {
            name,
            parent: None,
            mesh: mesh_index,
            skin: None,
            translation,
            rotation: quat.to_array(),
            scale: node_scale,
        });
    }

    for (idx, ufbx_node) in ufbx_nodes.iter().enumerate() {
        if let Some(parent_node) = ufbx_node.parent.as_deref()
            && !parent_node.is_root
            && let Some(&parent_idx) = node_id_to_index.get(&parent_node.element.typed_id)
        {
            gltf_nodes[idx].parent = Some(parent_idx);
            rig_nodes[idx].parent = Some(parent_idx);
        }
    }

    // Disambiguate exact sibling name collisions so every node has a unique `/`-delimited path.
    let mut seen_siblings: HashMap<(Option<usize>, String), usize> = HashMap::new();
    for (idx, (gltf_node, rig_node)) in gltf_nodes.iter_mut().zip(&mut rig_nodes).enumerate() {
        let parent = gltf_node.parent;
        let base_name = gltf_node.name.clone();
        let entry = seen_siblings
            .entry((parent, base_name.clone()))
            .or_insert(0);
        if *entry > 0 {
            let unique = format!("{base_name}_{idx}");
            gltf_node.name = unique.clone();
            rig_node.name = unique;
        }
        *entry += 1;
    }

    let roots: Vec<usize> = rig_nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| n.parent.is_none().then_some(i))
        .collect();

    let mut node_paths = Vec::with_capacity(gltf_nodes.len());
    for i in 0..gltf_nodes.len() {
        let mut parts = Vec::new();
        let mut cur = Some(i);
        while let Some(id) = cur {
            ensure(
                parts.len() < gltf_nodes.len(),
                "cyclic FBX node hierarchy",
            )?;
            parts.push(gltf_nodes[id].name.as_str());
            cur = gltf_nodes[id].parent;
        }
        parts.reverse();
        let path = parts.join("/");
        ensure(
            path.len() <= 512,
            "animation target path exceeds cooked limit of 512 bytes",
        )?;
        node_paths.push(path);
    }

    Ok(NodeGraph {
        gltf_nodes,
        rig_nodes,
        rig_skins: Vec::new(),
        roots,
        node_id_to_index,
        index_to_node_id,
        node_paths,
    })
}

struct ImageRegistry {
    images: Vec<ImportedGltfImage>,
    by_file_index: BTreeMap<u32, usize>,
    by_hash: BTreeMap<[u8; 32], usize>,
}

impl ImageRegistry {
    fn new() -> Self {
        Self {
            images: Vec::new(),
            by_file_index: BTreeMap::new(),
            by_hash: BTreeMap::new(),
        }
    }

    fn resolve_texture(&mut self, scene: &ufbx::Scene, mut tex: &ufbx::Texture) -> Option<usize> {
        if tex.type_ == ufbx::TextureType::Layered && !tex.layers.is_empty() {
            tex = &tex.layers[0].texture;
        } else if tex.type_ == ufbx::TextureType::Shader
            && let Some(shader) = tex.shader.as_deref()
        {
            tex = &shader.main_texture;
        }

        if tex.has_file
            && let Some(&existing) = self.by_file_index.get(&tex.file_index)
        {
            return Some(existing);
        }

        let bytes: &[u8];
        let filename: &str;
        if tex.has_file
            && let Some(file) = scene.texture_files.get(tex.file_index as usize)
            && !file.content.is_empty()
        {
            bytes = &file.content;
            filename = &file.filename;
        } else if !tex.content.is_empty() {
            bytes = &tex.content;
            filename = &tex.filename;
        } else if let Some(video) = tex.video.as_deref()
            && !video.content.is_empty()
        {
            bytes = &video.content;
            filename = &video.filename;
        } else {
            return None;
        }

        let mut hasher = Sha256::new();
        hasher.update(bytes);
        let digest = hasher.finalize();
        if let Some(&existing) = self.by_hash.get(&digest) {
            if tex.has_file {
                self.by_file_index.insert(tex.file_index, existing);
            }
            return Some(existing);
        }

        let idx = self.images.len();
        let file_base = filename.rsplit(['/', '\\']).next().unwrap_or("");
        let stem = file_base
            .rsplit_once('.')
            .map_or(file_base, |(s, _)| s);
        let raw_name: &str = if !stem.is_empty() {
            stem
        } else {
            &tex.element.name
        };
        let name = sanitize_sub_name(raw_name, &format!("tex_{idx}"));
        let mime_type = detect_image_mime(bytes, filename).to_owned();

        self.images.push(ImportedGltfImage {
            name,
            mime_type,
            bytes: bytes.to_vec(),
        });
        self.by_hash.insert(digest, idx);
        if tex.has_file {
            self.by_file_index.insert(tex.file_index, idx);
        }
        Some(idx)
    }
}

fn detect_image_mime(bytes: &[u8], filename: &str) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return "image/webp";
    }
    if bytes.starts_with(b"BM") {
        return "image/bmp";
    }
    if bytes.starts_with(b"DDS ") {
        return "image/vnd-ms.dds";
    }
    if bytes.starts_with(b"\xABKTX") {
        return "image/ktx2";
    }
    let ext = std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        "image/jpeg"
    } else if ext.eq_ignore_ascii_case("webp") {
        "image/webp"
    } else if ext.eq_ignore_ascii_case("bmp") {
        "image/bmp"
    } else if ext.eq_ignore_ascii_case("tga") {
        "image/x-tga"
    } else {
        "image/png"
    }
}

fn build_map_info(tex: &ufbx::Texture) -> LegacyMapInfo {
    let wrap = |mode: ufbx::WrapMode| match mode {
        ufbx::WrapMode::Clamp => 33071,
        ufbx::WrapMode::Repeat => 10497,
    };
    let mut info = LegacyMapInfo {
        wrap: [wrap(tex.wrap_u), wrap(tex.wrap_v)],
        ..LegacyMapInfo::default()
    };
    if tex.has_uv_transform {
        let xf = tex.uv_transform;
        let sx = xf.scale.x as f32;
        let sy = xf.scale.y as f32;
        if sx.is_finite() && sy.is_finite() && sx.abs() > 1e-6 && sy.abs() > 1e-6 {
            info.scale = [sx, sy];
        }
        let ox = xf.translation.x as f32;
        let oy = xf.translation.y as f32;
        if ox.is_finite() && oy.is_finite() {
            info.offset = [ox, oy];
        }
    }
    info
}

fn extract_materials_and_images(
    scene: &ufbx::Scene,
) -> (
    Vec<ImportedGltfMaterial>,
    Vec<ImportedGltfImage>,
    BTreeMap<u32, usize>,
) {
    let mut registry = ImageRegistry::new();
    let mut materials = Vec::with_capacity(scene.materials.len());
    let mut mat_id_to_index = BTreeMap::new();

    for (i, mat) in scene.materials.iter().enumerate() {
        mat_id_to_index.insert(mat.element.typed_id, i);
        let name = sanitize_sub_name(&mat.element.name, &format!("mat_{i}"));

        let base_rgb = if mat.pbr.base_color.has_value {
            let factor = if mat.pbr.base_factor.has_value {
                (mat.pbr.base_factor.value_vec4.x as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let c = mat.pbr.base_color.value_vec4;
            [
                (c.x as f32 * factor).clamp(0.0, 1.0),
                (c.y as f32 * factor).clamp(0.0, 1.0),
                (c.z as f32 * factor).clamp(0.0, 1.0),
            ]
        } else if mat.fbx.diffuse_color.has_value {
            let factor = if mat.fbx.diffuse_factor.has_value {
                (mat.fbx.diffuse_factor.value_vec4.x as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let c = mat.fbx.diffuse_color.value_vec4;
            [
                (c.x as f32 * factor).clamp(0.0, 1.0),
                (c.y as f32 * factor).clamp(0.0, 1.0),
                (c.z as f32 * factor).clamp(0.0, 1.0),
            ]
        } else {
            [1.0, 1.0, 1.0]
        };

        let alpha = if mat.features.opacity.enabled && mat.pbr.opacity.has_value {
            (mat.pbr.opacity.value_vec4.x as f32).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let alpha_mode = if alpha < 0.999 {
            AlphaMode::Blend
        } else {
            AlphaMode::Opaque
        };

        let metallic = if mat.pbr.metalness.has_value {
            (mat.pbr.metalness.value_vec4.x as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let roughness = if mat.pbr.roughness.has_value {
            let r = (mat.pbr.roughness.value_vec4.x as f32).clamp(0.0, 1.0);
            if mat.features.roughness_as_glossiness.enabled {
                1.0 - r
            } else {
                r
            }
        } else if mat.pbr.glossiness.has_value {
            (1.0 - mat.pbr.glossiness.value_vec4.x as f32).clamp(0.0, 1.0)
        } else if mat.fbx.specular_exponent.has_value {
            let exp = (mat.fbx.specular_exponent.value_vec4.x as f32).max(0.0);
            (2.0 / (exp + 2.0)).sqrt().clamp(0.04, 1.0)
        } else {
            0.5
        };

        let emissive_factor = if mat.pbr.emission_color.has_value {
            let factor = if mat.pbr.emission_factor.has_value {
                (mat.pbr.emission_factor.value_vec4.x as f32).max(0.0)
            } else {
                1.0
            };
            let c = mat.pbr.emission_color.value_vec4;
            [
                (c.x as f32 * factor).max(0.0),
                (c.y as f32 * factor).max(0.0),
                (c.z as f32 * factor).max(0.0),
            ]
        } else if mat.fbx.emission_color.has_value {
            let factor = if mat.fbx.emission_factor.has_value {
                (mat.fbx.emission_factor.value_vec4.x as f32).max(0.0)
            } else {
                1.0
            };
            let c = mat.fbx.emission_color.value_vec4;
            [
                (c.x as f32 * factor).max(0.0),
                (c.y as f32 * factor).max(0.0),
                (c.z as f32 * factor).max(0.0),
            ]
        } else {
            [0.0, 0.0, 0.0]
        };

        let clearcoat = if mat.features.coat.enabled && mat.pbr.coat_factor.has_value {
            (mat.pbr.coat_factor.value_vec4.x as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let coat_roughness = if mat.features.coat.enabled && mat.pbr.coat_roughness.has_value {
            let r = (mat.pbr.coat_roughness.value_vec4.x as f32).clamp(0.0, 1.0);
            if mat.features.coat_roughness_as_glossiness.enabled {
                1.0 - r
            } else {
                r
            }
        } else {
            0.22
        };

        let mut features = LegacyPbrFeatures {
            unlit: mat.features.unlit.enabled,
            ..LegacyPbrFeatures::default()
        };
        if mat.pbr.specular_ior.has_value {
            let ior = mat.pbr.specular_ior.value_vec4.x as f32;
            if ior.is_finite() && ior >= 1.0 {
                features.ior = ior;
            }
        }
        if mat.features.transmission.enabled && mat.pbr.transmission_factor.has_value {
            features.transmission =
                (mat.pbr.transmission_factor.value_vec4.x as f32).clamp(0.0, 1.0);
        }
        if mat.features.sheen.enabled && mat.pbr.sheen_color.has_value {
            let c = mat.pbr.sheen_color.value_vec4;
            features.sheen_color = [
                (c.x as f32).clamp(0.0, 1.0),
                (c.y as f32).clamp(0.0, 1.0),
                (c.z as f32).clamp(0.0, 1.0),
            ];
            if mat.pbr.sheen_roughness.has_value {
                features.sheen_roughness =
                    (mat.pbr.sheen_roughness.value_vec4.x as f32).clamp(0.0, 1.0);
            }
        }

        let mut images_map = BTreeMap::new();
        let mut attach_slot = |slot: MapSlot, candidates: &[&ufbx::MaterialMap]| {
            for map in candidates {
                if !map.texture_enabled || map.feature_disabled {
                    continue;
                }
                if let Some(tex) = map.texture.as_deref()
                    && let Some(img_idx) = registry.resolve_texture(scene, tex)
                {
                    images_map.insert(slot, img_idx);
                    features.maps.insert(slot, build_map_info(tex));
                    return;
                }
            }
        };

        attach_slot(MapSlot::Base, &[&mat.pbr.base_color, &mat.fbx.diffuse_color]);
        attach_slot(
            MapSlot::Normal,
            &[&mat.pbr.normal_map, &mat.fbx.normal_map, &mat.fbx.bump],
        );
        attach_slot(
            MapSlot::MetalRough,
            &[&mat.pbr.roughness, &mat.pbr.metalness],
        );
        attach_slot(MapSlot::Occlusion, &[&mat.pbr.ambient_occlusion]);
        attach_slot(
            MapSlot::Emissive,
            &[&mat.pbr.emission_color, &mat.fbx.emission_color],
        );
        attach_slot(MapSlot::Coat, &[&mat.pbr.coat_factor]);
        attach_slot(MapSlot::CoatRoughness, &[&mat.pbr.coat_roughness]);
        attach_slot(MapSlot::CoatNormal, &[&mat.pbr.coat_normal]);

        materials.push(ImportedGltfMaterial {
            name,
            images: images_map,
            material: LegacyMaterialV1Data {
                pbr: Some(Box::new(features)),
                shader: builtin_uids::lit_shader(),
                base_color: [base_rgb[0], base_rgb[1], base_rgb[2], alpha],
                emissive_factor,
                metallic,
                roughness,
                normal_scale: 1.0,
                occlusion_strength: 1.0,
                alpha_mode,
                alpha_cutoff: 0.5,
                double_sided: mat.features.double_sided.enabled,
                uv_transform: LEGACY_IDENTITY_UV,
                sheen: 0.0,
                translucency: 0.0,
                clearcoat,
                coat_roughness,
                emissive_animation: None,
                detail: None,
                transmission: None,
                base_color_texture: None,
                normal_texture: None,
                metallic_roughness_texture: None,
                occlusion_texture: None,
                emissive_texture: None,
            },
        });
    }

    (materials, registry.images, mat_id_to_index)
}

fn infer_texture_types(
    images: &[ImportedGltfImage],
    materials: &[ImportedGltfMaterial],
) -> Vec<TextureType> {
    images
        .iter()
        .enumerate()
        .map(|(i, img)| {
            use MapSlot::*;
            let used = |k| materials.iter().any(|m| m.images.get(&k) == Some(&i));
            if used(Normal) || used(CoatNormal) {
                TextureType::Normal
            } else if used(MetalRough) {
                TextureType::Masks
            } else if used(Base) || used(Emissive) || used(SheenColor) || used(SpecularColor) {
                TextureType::Color
            } else if MapSlot::ALL.into_iter().skip(5).any(used) {
                TextureType::Masks
            } else if used(Occlusion) {
                TextureType::Grayscale
            } else {
                TextureType::infer(&img.name)
            }
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct VertexKey {
    logical_vertex: u32,
    normal: [u32; 3],
    uv: [u32; 2],
    lightmap_uv: [u32; 2],
    color: [u32; 4],
    extra_uv: [u32; 4],
    tangent: [u32; 4],
}

fn f32_key(v: f32) -> u32 {
    if v == 0.0 { 0.0f32.to_bits() } else { v.to_bits() }
}

fn finite_or(v: f32, fallback: f32) -> f32 {
    if v.is_finite() { v } else { fallback }
}

fn read_uv_at(mesh: &ufbx::Mesh, set_index: usize, corner: usize) -> [f32; 2] {
    if let Some(set) = mesh.uv_sets.get(set_index)
        && set.vertex_uv.exists
    {
        let uv = set.vertex_uv[corner];
        return [
            finite_or(uv.x as f32, 0.0),
            finite_or(1.0 - uv.y as f32, 0.0),
        ];
    }
    if set_index == 0 && mesh.vertex_uv.exists {
        let uv = mesh.vertex_uv[corner];
        return [
            finite_or(uv.x as f32, 0.0),
            finite_or(1.0 - uv.y as f32, 0.0),
        ];
    }
    [0.0, 0.0]
}

struct ExtractedMesh {
    mesh: ImportedGltfMesh,
    output_to_logical: Vec<u32>,
    logical_to_output: Vec<Vec<u32>>,
}

fn extract_mesh(
    source_path: &str,
    mi: usize,
    ufbx_mesh: &ufbx::Mesh,
    mat_id_to_index: &BTreeMap<u32, usize>,
    scale: f32,
    generate_tangents: bool,
) -> Result<ExtractedMesh> {
    let raw_name = if !ufbx_mesh.element.name.trim().is_empty() {
        ufbx_mesh.element.name.trim()
    } else if !ufbx_mesh.element.instances.is_empty()
        && !ufbx_mesh.element.instances[0].element.name.trim().is_empty()
    {
        ufbx_mesh.element.instances[0].element.name.trim()
    } else {
        ""
    };
    let mesh_name = sanitize_sub_name(raw_name, &format!("mesh_{mi}"));

    let has_fbx_tangents = ufbx_mesh.vertex_tangent.exists;
    let has_fbx_bitangents = ufbx_mesh.vertex_bitangent.exists;

    let mut tri_buf = vec![0u32; ufbx_mesh.max_face_triangles.max(1) * 3];
    let mut vertices: Vec<MeshVertex> = Vec::new();
    let mut indices: Vec<u32> = Vec::new();
    let mut submeshes: Vec<SubMesh> = Vec::new();
    let mut material_slots: Vec<Option<usize>> = Vec::new();
    let mut dedup: HashMap<VertexKey, u32> = HashMap::new();
    let mut output_to_logical: Vec<u32> = Vec::new();
    let mut logical_to_output: Vec<Vec<u32>> = vec![Vec::new(); ufbx_mesh.num_vertices];

    let mut mesh_min = [f32::INFINITY; 3];
    let mut mesh_max = [f32::NEG_INFINITY; 3];

    let part_specs: Vec<(Option<usize>, Vec<u32>)> = if !ufbx_mesh.material_parts.is_empty() {
        ufbx_mesh
            .material_parts
            .iter()
            .filter(|part| part.num_triangles > 0 && !part.face_indices.is_empty())
            .map(|part| {
                let mat_idx = ufbx_mesh
                    .materials
                    .get(part.index as usize)
                    .and_then(|m| mat_id_to_index.get(&m.element.typed_id).copied());
                (mat_idx, part.face_indices.to_vec())
            })
            .collect()
    } else {
        let mat_idx = ufbx_mesh
            .materials
            .first()
            .and_then(|m| mat_id_to_index.get(&m.element.typed_id).copied());
        vec![(mat_idx, (0..ufbx_mesh.faces.len() as u32).collect())]
    };

    for (mat_idx, face_indices) in part_specs {
        let first_index = indices.len() as u32;
        let mut s_min = [f32::INFINITY; 3];
        let mut s_max = [f32::NEG_INFINITY; 3];

        for face_idx in face_indices {
            let Some(&face) = ufbx_mesh.faces.get(face_idx as usize) else {
                continue;
            };
            if face.num_indices < 3 {
                continue;
            }
            let num_tris = ufbx::triangulate_face(&mut tri_buf, ufbx_mesh, face) as usize;
            for &corner_u32 in &tri_buf[..num_tris * 3] {
                let corner = corner_u32 as usize;
                let logical_v = ufbx_mesh.vertex_indices[corner];
                let p = ufbx_mesh.vertex_position[corner];
                let position = [
                    finite_or(p.x as f32 * scale, 0.0),
                    finite_or(p.y as f32 * scale, 0.0),
                    finite_or(p.z as f32 * scale, 0.0),
                ];

                let normal = if ufbx_mesh.vertex_normal.exists {
                    let n = ufbx_mesh.vertex_normal[corner];
                    Vec3::new(n.x as f32, n.y as f32, n.z as f32)
                        .try_normalize()
                        .unwrap_or(Vec3::Y)
                        .to_array()
                } else {
                    [0.0, 1.0, 0.0]
                };

                let uv = read_uv_at(ufbx_mesh, 0, corner);
                let lightmap_uv = read_uv_at(ufbx_mesh, 1, corner);
                let uv2 = read_uv_at(ufbx_mesh, 2, corner);
                let uv3 = read_uv_at(ufbx_mesh, 3, corner);
                let extra_uv = [uv2[0], uv2[1], uv3[0], uv3[1]];

                let color = if ufbx_mesh.vertex_color.exists {
                    let c = ufbx_mesh.vertex_color[corner];
                    [
                        finite_or(c.x as f32, 1.0),
                        finite_or(c.y as f32, 1.0),
                        finite_or(c.z as f32, 1.0),
                        finite_or(c.w as f32, 1.0),
                    ]
                } else {
                    [1.0; 4]
                };

                let tangent = if has_fbx_tangents {
                    let t_raw = ufbx_mesh.vertex_tangent[corner];
                    let n_vec = Vec3::from_array(normal);
                    let t_vec = Vec3::new(t_raw.x as f32, t_raw.y as f32, t_raw.z as f32);
                    let ortho = (t_vec - n_vec * n_vec.dot(t_vec))
                        .try_normalize()
                        .unwrap_or_else(|| {
                            let up = if n_vec.y.abs() < 0.99 { Vec3::Y } else { Vec3::X };
                            up.cross(n_vec).normalize()
                        });
                    let handed = if has_fbx_bitangents {
                        let b_raw = ufbx_mesh.vertex_bitangent[corner];
                        // V is flipped (1 - v) for Falx's top-left UV convention, negating bitangent.
                        let b_vec = Vec3::new(-b_raw.x as f32, -b_raw.y as f32, -b_raw.z as f32);
                        if n_vec.cross(ortho).dot(b_vec) < 0.0 {
                            -1.0
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };
                    [ortho.x, ortho.y, ortho.z, handed]
                } else {
                    [1.0, 0.0, 0.0, 1.0]
                };

                let key = VertexKey {
                    logical_vertex: logical_v,
                    normal: normal.map(f32_key),
                    uv: uv.map(f32_key),
                    lightmap_uv: lightmap_uv.map(f32_key),
                    color: color.map(f32_key),
                    extra_uv: extra_uv.map(f32_key),
                    tangent: tangent.map(f32_key),
                };

                let out_idx = if let Some(&existing) = dedup.get(&key) {
                    existing
                } else {
                    let next_idx = u32::try_from(vertices.len()).map_err(|_| {
                        Error(format!("{source_path}: mesh {mesh_name} exceeds u32 vertex limit"))
                    })?;
                    dedup.insert(key, next_idx);
                    vertices.push(MeshVertex {
                        position,
                        normal,
                        tangent,
                        uv,
                        lightmap_uv,
                        color,
                        extra_uv,
                    });
                    output_to_logical.push(logical_v);
                    if let Some(slot) = logical_to_output.get_mut(logical_v as usize) {
                        slot.push(next_idx);
                    }
                    next_idx
                };

                for k in 0..3 {
                    s_min[k] = s_min[k].min(position[k]);
                    s_max[k] = s_max[k].max(position[k]);
                    mesh_min[k] = mesh_min[k].min(position[k]);
                    mesh_max[k] = mesh_max[k].max(position[k]);
                }
                indices.push(out_idx);
            }
        }

        let index_count = indices.len() as u32 - first_index;
        if index_count == 0 {
            continue;
        }
        let slot_index = submeshes.len();
        submeshes.push(SubMesh {
            slot_id: String::new(),
            name: format!("slot_{slot_index}"),
            first_index,
            index_count,
            base_vertex: 0,
            default_material: None,
            aabb_min: s_min,
            aabb_max: s_max,
        });
        material_slots.push(mat_idx);
    }

    ensure(
        !vertices.is_empty() && !indices.is_empty() && !submeshes.is_empty(),
        &format!("{source_path}: mesh {mesh_name} has no valid triangles"),
    )?;

    if !has_fbx_tangents && generate_tangents {
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let normals: Vec<[f32; 3]> = vertices.iter().map(|v| v.normal).collect();
        let uvs: Vec<[f32; 2]> = vertices.iter().map(|v| v.uv).collect();
        let tangents = compute_vertex_tangents(&positions, &normals, &uvs, &indices);
        for (v, t) in vertices.iter_mut().zip(tangents) {
            v.tangent = t;
        }
    }

    let variants = vec![BTreeMap::new(); submeshes.len()];
    let mesh = MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices,
        submeshes,
        aabb_min: mesh_min,
        aabb_max: mesh_max,
    };
    mesh.validate()
        .map_err(|e| Error(format!("{source_path}: mesh {mesh_name}: {e}")))?;

    Ok(ExtractedMesh {
        mesh: ImportedGltfMesh {
            name: mesh_name,
            mesh,
            material_slots,
            variants,
        },
        output_to_logical,
        logical_to_output,
    })
}

fn ufbx_matrix_to_cols_array_scaled(m: ufbx::Matrix, scale: f32) -> [f32; 16] {
    [
        m.m00 as f32,
        m.m10 as f32,
        m.m20 as f32,
        0.0,
        m.m01 as f32,
        m.m11 as f32,
        m.m21 as f32,
        0.0,
        m.m02 as f32,
        m.m12 as f32,
        m.m22 as f32,
        0.0,
        m.m03 as f32 * scale,
        m.m13 as f32 * scale,
        m.m23 as f32 * scale,
        1.0,
    ]
}

fn extract_mesh_skin(
    mesh_index: usize,
    extracted: &ExtractedMesh,
    ufbx_mesh: &ufbx::Mesh,
    scale: f32,
    graph: &mut NodeGraph,
    skin_infos: &mut Vec<SkinInfo>,
) -> Result<Vec<Weights>> {
    let mesh_name = &extracted.mesh.name;
    let output_to_logical = &extracted.output_to_logical;
    let submesh_count = extracted.mesh.mesh.submeshes.len();
    let Some(deformer) = ufbx_mesh
        .skin_deformers
        .iter()
        .find(|s| !s.clusters.is_empty())
    else {
        return Ok(Vec::new());
    };

    let mut joints = Vec::new();
    let mut inverse = Vec::new();
    let mut cluster_to_joint: Vec<Option<u32>> = vec![None; deformer.clusters.len()];

    for (ci, cluster) in deformer.clusters.iter().enumerate() {
        let Some(bone_node) = cluster.bone_node.as_deref() else {
            continue;
        };
        let Some(&joint_node_idx) = graph.node_id_to_index.get(&bone_node.element.typed_id) else {
            continue;
        };
        let inv = ufbx_matrix_to_cols_array_scaled(cluster.geometry_to_bone, scale);
        ensure(
            inv.into_iter().all(f32::is_finite),
            "non-finite FBX inverse bind matrix",
        )?;
        let joint_idx = joints.len() as u32;
        joints.push(joint_node_idx);
        inverse.push(inv);
        cluster_to_joint[ci] = Some(joint_idx);
    }

    if joints.is_empty() {
        return Ok(Vec::new());
    }

    let joint_set: BTreeSet<usize> = joints.iter().copied().collect();
    let skeleton_roots: Vec<usize> = joints
        .iter()
        .copied()
        .filter(|&j| {
            graph.rig_nodes[j]
                .parent
                .is_none_or(|p| !joint_set.contains(&p))
        })
        .collect();
    let skeleton = if skeleton_roots.len() == 1 {
        Some(skeleton_roots[0])
    } else {
        None
    };

    let skin_idx = graph.rig_skins.len();
    let joint_names: Vec<String> = joints
        .iter()
        .map(|&j| graph.rig_nodes[j].name.clone())
        .collect();
    graph.rig_skins.push(Skin {
        joints,
        skeleton,
        inverse,
    });

    for rig_node in &mut graph.rig_nodes {
        if rig_node.mesh == Some(mesh_index) {
            rig_node.skin = Some(skin_idx);
        }
    }

    let skin_name = if deformer.element.name.trim().is_empty() {
        format!("Skin_{skin_idx}")
    } else {
        deformer.element.name.trim().to_owned()
    };
    skin_infos.push(SkinInfo {
        name: skin_name,
        joints: joint_names,
        meshes: vec![mesh_name.to_owned()],
        inverse_bind_matrices: true,
        weighted_primitives: submesh_count,
    });

    let mut per_vertex: Vec<Vec<(u32, f32)>> = Vec::with_capacity(output_to_logical.len());
    let mut max_influences = 1usize;

    for &logical_v in output_to_logical {
        let mut infls: Vec<(u32, f32)> = Vec::new();
        if let Some(sv) = deformer.vertices.get(logical_v as usize) {
            let begin = sv.weight_begin as usize;
            let end = begin.saturating_add(sv.num_weights as usize);
            if let Some(slice) = deformer.weights.get(begin..end) {
                for sw in slice {
                    let w = sw.weight as f32;
                    if !w.is_finite() || w <= 0.0 {
                        continue;
                    }
                    if let Some(joint_idx) = cluster_to_joint
                        .get(sw.cluster_index as usize)
                        .copied()
                        .flatten()
                    {
                        if let Some(existing) = infls.iter_mut().find(|(j, _)| *j == joint_idx) {
                            existing.1 += w;
                        } else {
                            infls.push((joint_idx, w));
                        }
                    }
                }
            }
        }
        infls.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        max_influences = max_influences.max(infls.len());
        per_vertex.push(infls);
    }

    // Pack >4 influences per vertex into consecutive 4-influence `Weights` groups, matching `import_gltf.rs`.
    let stride = max_influences.div_ceil(4).max(1);
    ensure(
        output_to_logical.len().saturating_mul(stride) <= MAX_COOKED_ENTRY as usize / 32,
        "FBX skin weights exceed cooked entry limit",
    )?;

    let mut weights = vec![
        Weights {
            joints: [0; 4],
            weights: [0.0; 4],
        };
        output_to_logical.len() * stride
    ];

    for (v, infls) in per_vertex.into_iter().enumerate() {
        let sum: f32 = infls.iter().map(|&(_, w)| w).sum();
        if !sum.is_finite() || sum <= 0.0 {
            weights[v * stride] = Weights {
                joints: [0, 0, 0, 0],
                weights: [1.0, 0.0, 0.0, 0.0],
            };
            continue;
        }
        let inv_sum = 1.0 / sum;
        for (k, (joint_idx, w)) in infls.into_iter().enumerate() {
            let group = k / 4;
            let lane = k % 4;
            let slot = &mut weights[v * stride + group];
            slot.joints[lane] = joint_idx;
            slot.weights[lane] = w * inv_sum;
        }
    }

    Ok(weights)
}

#[derive(Clone, Debug)]
struct MorphChannelRef {
    channel_typed_id: u32,
    target_index: u32,
    target_name: String,
    default_weight: f32,
}

fn collect_mesh_morph_channels(ufbx_mesh: &ufbx::Mesh) -> Vec<MorphChannelRef> {
    let mut refs = Vec::new();
    let mut used_names: BTreeSet<String> = BTreeSet::new();

    for deformer in &ufbx_mesh.blend_deformers {
        for channel in &deformer.channels {
            let shape = channel
                .target_shape
                .as_deref()
                .or_else(|| channel.keyframes.last().map(|k| k.shape.as_ref()));
            let Some(shape) = shape else {
                continue;
            };
            let target_index = refs.len() as u32;
            let raw_name = if !channel.element.name.trim().is_empty() {
                channel.element.name.trim()
            } else if !shape.element.name.trim().is_empty() {
                shape.element.name.trim()
            } else {
                ""
            };
            let base = if raw_name.is_empty() {
                format!("morph_{target_index}")
            } else {
                raw_name.to_owned()
            };
            let target_name = if used_names.insert(base.clone()) {
                base
            } else {
                let disambiguated = format!("{base}_{target_index}");
                used_names.insert(disambiguated.clone());
                disambiguated
            };
            // `ufbx` already normalizes FBX `DeformPercent` (0..100) into [0..1].
            let raw_w = channel.weight as f32;
            let default_weight = if raw_w.is_finite() {
                raw_w.clamp(0.0, 1.0)
            } else {
                0.0
            };
            refs.push(MorphChannelRef {
                channel_typed_id: channel.element.typed_id,
                target_index,
                target_name,
                default_weight,
            });
        }
    }

    refs
}

fn extract_mesh_morphs(
    ufbx_mesh: &ufbx::Mesh,
    logical_to_output: &[Vec<u32>],
    scale: f32,
) -> (Option<RawFbxMorphSet>, Vec<MorphChannelRef>) {
    let channel_refs = collect_mesh_morph_channels(ufbx_mesh);
    if channel_refs.is_empty() {
        return (None, channel_refs);
    }

    let mut set = RawFbxMorphSet {
        names: Vec::with_capacity(channel_refs.len()),
        default_weights: Vec::with_capacity(channel_refs.len()),
        per_target: Vec::with_capacity(channel_refs.len()),
    };

    let mut ref_idx = 0usize;
    for deformer in &ufbx_mesh.blend_deformers {
        for channel in &deformer.channels {
            let shape = channel
                .target_shape
                .as_deref()
                .or_else(|| channel.keyframes.last().map(|k| k.shape.as_ref()));
            let Some(shape) = shape else {
                continue;
            };
            let meta = &channel_refs[ref_idx];
            ref_idx += 1;

            let mut by_output: BTreeMap<u32, ([f32; 3], [f32; 3])> = BTreeMap::new();
            for k in 0..shape.num_offsets {
                let Some(&logical_v) = shape.offset_vertices.get(k) else {
                    continue;
                };
                let Some(&pos_off) = shape.position_offsets.get(k) else {
                    continue;
                };
                let off_weight = shape.offset_weights.get(k).copied().unwrap_or(1.0) as f32;
                if !off_weight.is_finite() || off_weight == 0.0 {
                    continue;
                }
                let dp = [
                    pos_off.x as f32 * scale * off_weight,
                    pos_off.y as f32 * scale * off_weight,
                    pos_off.z as f32 * scale * off_weight,
                ];
                let dn = shape.normal_offsets.get(k).map_or([0.0; 3], |n| {
                    [
                        n.x as f32 * off_weight,
                        n.y as f32 * off_weight,
                        n.z as f32 * off_weight,
                    ]
                });
                if !dp.into_iter().chain(dn).all(f32::is_finite) {
                    continue;
                }
                let dp_len2 = dp[0] * dp[0] + dp[1] * dp[1] + dp[2] * dp[2];
                let dn_len2 = dn[0] * dn[0] + dn[1] * dn[1] + dn[2] * dn[2];
                if dp_len2 < 1e-14 && dn_len2 < 1e-14 {
                    continue;
                }
                if let Some(out_verts) = logical_to_output.get(logical_v as usize) {
                    for &vertex_index in out_verts {
                        let entry = by_output.entry(vertex_index).or_insert(([0.0; 3], [0.0; 3]));
                        for axis in 0..3 {
                            entry.0[axis] += dp[axis];
                            entry.1[axis] += dn[axis];
                        }
                    }
                }
            }

            let deltas: Vec<RawFbxMorphDelta> = by_output
                .into_iter()
                .filter_map(|(vertex_index, (dp, dn))| {
                    let dp_len2 = dp[0] * dp[0] + dp[1] * dp[1] + dp[2] * dp[2];
                    let dn_len2 = dn[0] * dn[0] + dn[1] * dn[1] + dn[2] * dn[2];
                    if dp_len2 < 1e-14 && dn_len2 < 1e-14 {
                        None
                    } else {
                        Some(RawFbxMorphDelta {
                            vertex_index,
                            dp,
                            dn,
                            dt: [0.0; 3],
                        })
                    }
                })
                .collect();

            set.names.push(meta.target_name.clone());
            set.default_weights.push(meta.default_weight);
            set.per_target.push(deltas);
        }
    }

    (Some(set), channel_refs)
}

#[derive(Clone, Debug)]
struct MorphTargetBinding {
    channel_typed_id: u32,
    node_index: usize,
    target_node: String,
    target_name: String,
    target_index: u32,
    default_weight: f32,
}

#[derive(Default)]
struct MorphBindingTable {
    bindings: Vec<MorphTargetBinding>,
}

impl MorphBindingTable {
    fn register_mesh(
        &mut self,
        mesh_index: usize,
        graph: &NodeGraph,
        channels: &[MorphChannelRef],
    ) {
        if channels.is_empty() {
            return;
        }
        for (node_index, node) in graph.gltf_nodes.iter().enumerate() {
            if node.mesh_index != Some(mesh_index) {
                continue;
            }
            for ch in channels {
                self.bindings.push(MorphTargetBinding {
                    channel_typed_id: ch.channel_typed_id,
                    node_index,
                    target_node: graph.node_paths[node_index].clone(),
                    target_name: ch.target_name.clone(),
                    target_index: ch.target_index,
                    default_weight: ch.default_weight,
                });
            }
        }
    }
}

fn determine_stack_time_range(stack: &ufbx::AnimStack) -> (f64, f64) {
    let mut t_begin = stack.time_begin;
    let mut t_end = stack.time_end;
    if !(t_begin.is_finite() && t_end.is_finite() && t_end > t_begin) {
        let mut min_t = f64::INFINITY;
        let mut max_t = f64::NEG_INFINITY;
        for layer in &stack.layers {
            for val in &layer.anim_values {
                for curve_opt in &val.curves {
                    if let Some(curve) = curve_opt.as_deref()
                        && !curve.keyframes.is_empty()
                    {
                        if curve.min_time.is_finite() {
                            min_t = min_t.min(curve.min_time);
                        }
                        if curve.max_time.is_finite() {
                            max_t = max_t.max(curve.max_time);
                        }
                    }
                }
            }
        }
        if min_t.is_finite() && max_t.is_finite() && max_t >= min_t {
            t_begin = min_t;
            t_end = max_t;
        } else {
            t_begin = 0.0;
            t_end = 0.0;
        }
    }
    (t_begin, t_end)
}

fn build_sample_times(scene: &ufbx::Scene, t_begin: f64, t_end: f64) -> (Vec<f64>, Vec<f32>) {
    let duration = (t_end - t_begin).max(0.0);
    if duration <= 1e-6 {
        return (vec![t_begin], vec![0.0]);
    }

    let scene_fps = scene.settings.frames_per_second;
    let fps = if scene_fps.is_finite() && scene_fps > DEFAULT_SAMPLE_FPS {
        scene_fps.min(MAX_SAMPLE_FPS)
    } else {
        DEFAULT_SAMPLE_FPS
    };

    let steps = ((duration * fps).ceil() as usize).clamp(1, MAX_BAKED_SAMPLES);
    let mut abs_times = Vec::with_capacity(steps + 1);
    let mut rel_times = Vec::with_capacity(steps + 1);

    for i in 0..=steps {
        let t = if i == steps {
            t_end
        } else {
            t_begin + (i as f64) * (duration / steps as f64)
        };
        let rel = if i == 0 {
            0.0f32
        } else if i == steps {
            duration as f32
        } else {
            (t - t_begin) as f32
        };
        if let Some(&prev) = rel_times.last()
            && rel <= prev
        {
            continue;
        }
        abs_times.push(t);
        rel_times.push(rel);
    }

    if abs_times.is_empty() {
        abs_times.push(t_begin);
        rel_times.push(0.0);
    }

    (abs_times, rel_times)
}

fn canonicalize_quat_sign(q: Quat) -> Quat {
    for c in [q.w, q.x, q.y, q.z] {
        if c != 0.0 {
            return if c < 0.0 { -q } else { q };
        }
    }
    q
}

fn vec3_channel_changed(samples: &[[f32; 4]], rest: [f32; 3]) -> bool {
    let Some(&first) = samples.first() else {
        return false;
    };
    let varies = samples.iter().any(|s| {
        (s[0] - first[0]).abs() > 1e-6
            || (s[1] - first[1]).abs() > 1e-6
            || (s[2] - first[2]).abs() > 1e-6
    });
    if varies {
        return true;
    }
    (first[0] - rest[0]).abs() > 1e-5
        || (first[1] - rest[1]).abs() > 1e-5
        || (first[2] - rest[2]).abs() > 1e-5
}

fn quat_channel_changed(samples: &[[f32; 4]], rest: [f32; 4]) -> bool {
    let Some(&first) = samples.first() else {
        return false;
    };
    let q0 = Quat::from_array(first).normalize();
    let varies = samples.iter().any(|s| {
        let q = Quat::from_array(*s).normalize();
        1.0 - q0.dot(q).abs() > 1e-6
    });
    if varies {
        return true;
    }
    let qr = Quat::from_array(rest).normalize();
    1.0 - q0.dot(qr).abs() > 1e-5
}

fn scalar_channel_changed(samples: &[f32], default_val: f32) -> bool {
    let Some(&first) = samples.first() else {
        return false;
    };
    if samples.iter().any(|&v| (v - first).abs() > 1e-6) {
        return true;
    }
    (first - default_val).abs() > 1e-5
}

fn bake_anim_stack(
    source_path: &str,
    scene: &ufbx::Scene,
    stack: &ufbx::AnimStack,
    index: usize,
    scale: f32,
    graph: &NodeGraph,
    morph_bindings: &MorphBindingTable,
) -> Result<(AnimationClipAsset, Vec<RawFbxMorphTrack>)> {
    let mut anim_t_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut anim_r_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut anim_s_nodes: BTreeSet<u32> = BTreeSet::new();
    let mut anim_channels: BTreeSet<u32> = BTreeSet::new();

    for layer in &stack.layers {
        for prop in &layer.anim_props {
            match prop.element.type_ {
                ufbx::ElementType::Node => {
                    let typed_id = prop.element.typed_id;
                    let pname: &str = &prop.prop_name;
                    match pname {
                        "Lcl Translation"
                        | "RotationPivot"
                        | "ScalingPivot"
                        | "RotationOffset"
                        | "ScalingOffset" => {
                            anim_t_nodes.insert(typed_id);
                        }
                        "Lcl Rotation" | "PreRotation" | "PostRotation" => {
                            anim_r_nodes.insert(typed_id);
                        }
                        "Lcl Scaling" => {
                            anim_s_nodes.insert(typed_id);
                        }
                        _ => {}
                    }
                }
                ufbx::ElementType::BlendChannel => {
                    anim_channels.insert(prop.element.typed_id);
                }
                _ => {}
            }
        }
    }

    let (t_begin, t_end) = determine_stack_time_range(stack);
    let (abs_times, rel_times) = build_sample_times(scene, t_begin, t_end);
    let sample_count = abs_times.len();

    let node_count = graph.rig_nodes.len();
    let mut node_translations: Vec<Vec<[f32; 4]>> =
        vec![Vec::with_capacity(sample_count); node_count];
    let mut node_rotations: Vec<Vec<[f32; 4]>> =
        vec![Vec::with_capacity(sample_count); node_count];
    let mut node_scales: Vec<Vec<[f32; 4]>> = vec![Vec::with_capacity(sample_count); node_count];
    let mut prev_quats: Vec<Option<Quat>> = vec![None; node_count];

    let mut morph_weights: Vec<Vec<f32>> =
        vec![Vec::with_capacity(sample_count); morph_bindings.bindings.len()];

    for &t in &abs_times {
        let eval = ufbx::evaluate_scene(scene, &stack.anim, t, ufbx::EvaluateOpts::default())
            .map_err(|e| {
                Error(format!(
                    "{source_path}: failed to evaluate FBX animation {index} at t={t}: {e:?}"
                ))
            })?;

        for (falx_idx, &typed_id) in graph.index_to_node_id.iter().enumerate() {
            let xf = eval
                .nodes
                .get(typed_id as usize)
                .map(|n| n.local_transform)
                .unwrap_or_else(ufbx::Transform::identity);
            let tr = ufbx_vec3_to_f32(xf.translation, scale, graph.rig_nodes[falx_idx].translation);
            let sc = ufbx_vec3_to_f32(xf.scale, 1.0, graph.rig_nodes[falx_idx].scale);
            let mut q = normalize_ufbx_quat(xf.rotation);
            if let Some(prev) = prev_quats[falx_idx] {
                if prev.dot(q) < 0.0 {
                    q = -q;
                }
            } else {
                q = canonicalize_quat_sign(q);
            }
            prev_quats[falx_idx] = Some(q);

            node_translations[falx_idx].push([tr[0], tr[1], tr[2], 0.0]);
            node_rotations[falx_idx].push(q.to_array());
            node_scales[falx_idx].push([sc[0], sc[1], sc[2], 0.0]);
        }

        for (bi, binding) in morph_bindings.bindings.iter().enumerate() {
            let raw_w = eval
                .blend_channels
                .get(binding.channel_typed_id as usize)
                .map_or(binding.default_weight, |ch| ch.weight as f32);
            morph_weights[bi].push(if raw_w.is_finite() { raw_w } else { 0.0 });
        }
    }

    let mut tracks = Vec::new();
    for (falx_idx, ((t_vals, r_vals), s_vals)) in node_translations
        .into_iter()
        .zip(node_rotations)
        .zip(node_scales)
        .enumerate()
    {
        let typed_id = graph.index_to_node_id[falx_idx];
        let rest = &graph.rig_nodes[falx_idx];
        let path = &graph.node_paths[falx_idx];

        if anim_t_nodes.contains(&typed_id) || vec3_channel_changed(&t_vals, rest.translation) {
            tracks.push(TransformTrack {
                node_index: Some(falx_idx as u32),
                interpolation: Interpolation::Linear,
                target_node: path.clone(),
                property: TrackProperty::Translation,
                times: rel_times.clone(),
                values: t_vals,
            });
        }

        if anim_r_nodes.contains(&typed_id) || quat_channel_changed(&r_vals, rest.rotation) {
            tracks.push(TransformTrack {
                node_index: Some(falx_idx as u32),
                interpolation: Interpolation::Linear,
                target_node: path.clone(),
                property: TrackProperty::RotationQuat,
                times: rel_times.clone(),
                values: r_vals,
            });
        }

        if anim_s_nodes.contains(&typed_id) || vec3_channel_changed(&s_vals, rest.scale) {
            tracks.push(TransformTrack {
                node_index: Some(falx_idx as u32),
                interpolation: Interpolation::Linear,
                target_node: path.clone(),
                property: TrackProperty::Scale,
                times: rel_times.clone(),
                values: s_vals,
            });
        }
    }

    let mut morph_tracks = Vec::new();
    for (binding, weights) in morph_bindings.bindings.iter().zip(morph_weights) {
        if anim_channels.contains(&binding.channel_typed_id)
            || scalar_channel_changed(&weights, binding.default_weight)
        {
            morph_tracks.push(RawFbxMorphTrack {
                target_node: binding.target_node.clone(),
                node_index: Some(binding.node_index as u32),
                target_name: binding.target_name.clone(),
                target_index: binding.target_index,
                times: rel_times.clone(),
                weights,
            });
        }
    }

    let fallback = format!("anim_{index}");
    let clip = AnimationClipAsset {
        name: sanitize_sub_name(&stack.element.name, &fallback),
        duration: rel_times.last().copied().unwrap_or(0.0).max(0.0),
        looping: true,
        tracks,
        compressed: None,
    };
    clip.validate()
        .map_err(|e| Error(format!("{source_path}: animation {index}: {e}")))?;

    Ok((clip, morph_tracks))
}

fn canonical_f32_bytes(v: f32) -> [u8; 4] {
    let clean = if v == 0.0 { 0.0 } else { v };
    clean.to_le_bytes()
}

/// Computes a deterministic, stack-order-independent content identity hash from all TRS and
/// morph tracks so `registry/animation.rs` 3-tier reimport matching behaves identically to `.glb`.
fn compute_clip_track_hash(
    clip: &AnimationClipAsset,
    morph_tracks: &[RawFbxMorphTrack],
) -> Option<String> {
    if clip.tracks.is_empty() && morph_tracks.is_empty() {
        return None;
    }

    let mut channel_digests: Vec<[u8; 32]> =
        Vec::with_capacity(clip.tracks.len() + morph_tracks.len());

    for track in &clip.tracks {
        let mut h = Sha256::new();
        h.update(b"trs\0");
        h.update(track.target_node.as_bytes());
        h.update(&[0u8, track.property as u8, track.interpolation as u8]);
        h.update(&(track.times.len() as u64).to_le_bytes());
        for &t in &track.times {
            h.update(&canonical_f32_bytes(t));
        }
        let width = if track.property == TrackProperty::RotationQuat {
            4
        } else {
            3
        };
        for val in &track.values {
            for &c in &val[..width] {
                h.update(&canonical_f32_bytes(c));
            }
        }
        channel_digests.push(h.finalize());
    }

    for morph in morph_tracks {
        let mut h = Sha256::new();
        h.update(b"morph\0");
        h.update(morph.target_node.as_bytes());
        h.update(b"\0");
        h.update(morph.target_name.as_bytes());
        h.update(&(morph.times.len() as u64).to_le_bytes());
        for &t in &morph.times {
            h.update(&canonical_f32_bytes(t));
        }
        for &w in &morph.weights {
            h.update(&canonical_f32_bytes(w));
        }
        channel_digests.push(h.finalize());
    }

    channel_digests.sort_unstable();
    let mut combined = Sha256::new();
    for digest in channel_digests {
        combined.update(&digest);
    }
    Some(hex_encode(&combined.finalize()[..16]))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::f32::consts::FRAC_PI_2;

    const FBX_HEADER_CM_Y_UP: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
	FBXVersion: 7400
}
GlobalSettings:  {
	Version: 1000
	Properties70:  {
		P: "UpAxis", "int", "Integer", "",1
		P: "UpAxisSign", "int", "Integer", "",1
		P: "FrontAxis", "int", "Integer", "",2
		P: "FrontAxisSign", "int", "Integer", "",1
		P: "CoordAxis", "int", "Integer", "",0
		P: "CoordAxisSign", "int", "Integer", "",1
		P: "UnitScaleFactor", "double", "Number", "",1.0
		P: "TimeMode", "enum", "", "",6
	}
}
Documents:  {
	Count: 1
	Document: 1000, "", "Scene" {
		RootNode: 0
	}
}
"#;

    const FBX_HEADER_CM_Z_UP: &str = r#"; FBX 7.4.0 project file
FBXHeaderExtension:  {
	FBXHeaderVersion: 1003
	FBXVersion: 7400
}
GlobalSettings:  {
	Version: 1000
	Properties70:  {
		P: "UpAxis", "int", "Integer", "",2
		P: "UpAxisSign", "int", "Integer", "",1
		P: "FrontAxis", "int", "Integer", "",1
		P: "FrontAxisSign", "int", "Integer", "",-1
		P: "CoordAxis", "int", "Integer", "",0
		P: "CoordAxisSign", "int", "Integer", "",1
		P: "UnitScaleFactor", "double", "Number", "",1.0
		P: "TimeMode", "enum", "", "",6
	}
}
Documents:  {
	Count: 1
	Document: 1000, "", "Scene" {
		RootNode: 0
	}
}
"#;

    fn assert_vec3_close(actual: [f32; 3], expected: [f32; 3], tol: f32) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() <= tol,
                "axis {i}: expected {}, got {} (actual={actual:?}, expected={expected:?})",
                expected[i],
                actual[i],
            );
        }
    }

    pub(crate) fn hybrid_sample() -> String {
        format!(
            r#"{FBX_HEADER_CM_Y_UP}
Objects:  {{
	Geometry: 200, "Geometry::TriMesh", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,200,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Model: 100, "Model::MeshNode", "Mesh" {{
		Version: 232
		Properties70:  {{
			P: "Lcl Translation", "Lcl Translation", "", "A",100,200,300
			P: "PreRotation", "Vector3D", "Vector", "",90,0,0
		}}
	}}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 200, 100
}}
"#
        )
    }

    #[test]
    fn fbx_axes_unit_scale_and_pre_rotation_normalize_to_meters_y_up() {
        assert!(is_fbx_path("models/hero.fbx"));
        assert!(is_fbx_path("C:\\Assets\\HERO.FBX"));
        assert!(!is_fbx_path("models/hero.glb"));
        assert!(!is_fbx_path("dir.fbx/hero.png"));

        // Case 1: Maya-style cm Y-up with PreRotation = [90, 0, 0] and Lcl Translation = [100, 200, 300] cm.
        let y_up_cm = hybrid_sample();

        let imported = import_fbx("pre_rot.fbx", y_up_cm.as_bytes(), 1.0, true).unwrap();
        assert_eq!(imported.model.meshes.len(), 1);
        assert_eq!(imported.mesh_morphs.len(), 1);
        assert!(imported.mesh_morphs[0].is_none());
        assert_eq!(imported.model.nodes.len(), 1);

        let mesh = &imported.model.meshes[0].mesh;
        assert_eq!(mesh.vertices.len(), 3);
        assert_vec3_close(mesh.vertices[0].position, [0.0, 0.0, 0.0], 1e-4);
        assert_vec3_close(mesh.vertices[1].position, [1.0, 0.0, 0.0], 1e-4);
        assert_vec3_close(mesh.vertices[2].position, [0.0, 2.0, 0.0], 1e-4);

        let node = &imported.model.nodes[0];
        assert_eq!(node.name, "MeshNode");
        assert_eq!(node.mesh_index, Some(0));
        assert_vec3_close(node.transform.translation, [1.0, 2.0, 3.0], 1e-4);

        let expected_q = Quat::from_rotation_x(FRAC_PI_2);
        let rig = &mesh.binding.as_ref().unwrap().rig;
        let actual_q = Quat::from_array(rig.nodes[0].rotation).normalize();
        assert!(
            actual_q.dot(expected_q).abs() > 0.9999,
            "expected PreRotation +90 deg X ({expected_q:?}), got {actual_q:?}"
        );
        let euler = node.transform.rotation;
        let roundtrip_q =
            Quat::from_euler(glam::EulerRot::XYZEx, euler[0], euler[1], euler[2]).normalize();
        assert!(roundtrip_q.dot(expected_q).abs() > 0.9999);

        // Case 2: Blender/3dsMax-style cm Z-up -> right-handed Y-up meters.
        let z_up_cm = format!(
            r#"{FBX_HEADER_CM_Z_UP}
Objects:  {{
	Geometry: 200, "Geometry::ZTri", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,0,200
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Model: 100, "Model::NodeZ", "Mesh" {{
		Version: 232
		Properties70:  {{
			P: "Lcl Translation", "Lcl Translation", "", "A",0,0,100
		}}
	}}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 200, 100
}}
"#
        );

        let imported_z = import_fbx("z_up.fbx", z_up_cm.as_bytes(), 1.0, false).unwrap();
        assert_eq!(imported_z.model.nodes.len(), 1);
        // (0, 0, 100) cm in Z-up maps to (0, 1, 0) m in Y-up.
        assert_vec3_close(
            imported_z.model.nodes[0].transform.translation,
            [0.0, 1.0, 0.0],
            1e-4,
        );
        // Local geometry is meter-scaled; transforming vertex 2 (0, 0, 2) m by NodeZ yields (0, 3, 0) m in Y-up world space.
        let rig_z = &imported_z.model.meshes[0].mesh.binding.as_ref().unwrap().rig;
        let q_z = Quat::from_array(rig_z.nodes[0].rotation).normalize();
        let t_z = Vec3::from_array(rig_z.nodes[0].translation);
        let v2_local = Vec3::from_array(imported_z.model.meshes[0].mesh.vertices[2].position);
        let v2_world = (q_z * v2_local + t_z).to_array();
        assert_vec3_close(v2_world, [0.0, 3.0, 0.0], 1e-4);
    }

    #[test]
    fn fbx_skinned_mesh_and_anim_stack_bake_valid_rig_and_clip() {
        let fbx = format!(
            r#"{FBX_HEADER_CM_Y_UP}
Objects:  {{
	Geometry: 200, "Geometry::BodyMesh", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,100,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Model: 100, "Model::Body", "Mesh" {{
		Version: 232
	}}
	Model: 101, "Model::BoneRoot", "LimbNode" {{
		Version: 232
		Properties70:  {{
			P: "Lcl Translation", "Lcl Translation", "", "A",0,0,0
		}}
	}}
	Model: 102, "Model::BoneChild", "LimbNode" {{
		Version: 232
		Properties70:  {{
			P: "Lcl Translation", "Lcl Translation", "", "A",0,100,0
			P: "Lcl Rotation", "Lcl Rotation", "", "A",0,0,0
		}}
	}}
	Deformer: 300, "Deformer::BodySkin", "Skin" {{
		Version: 101
		SkinningType: "Linear"
	}}
	Deformer: 301, "Deformer::ClusterRoot", "Cluster" {{
		Version: 100
		Indexes: *2 {{
			a: 0,1
		}}
		Weights: *2 {{
			a: 1.0,0.4
		}}
		Transform: *16 {{
			a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1
		}}
		TransformLink: *16 {{
			a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1
		}}
	}}
	Deformer: 302, "Deformer::ClusterChild", "Cluster" {{
		Version: 100
		Indexes: *2 {{
			a: 1,2
		}}
		Weights: *2 {{
			a: 0.6,1.0
		}}
		Transform: *16 {{
			a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,-100,0,1
		}}
		TransformLink: *16 {{
			a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,100,0,1
		}}
	}}
	AnimationStack: 500, "AnimStack::Wave", "" {{
		Properties70:  {{
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}}
	}}
	AnimationLayer: 501, "AnimLayer::BaseLayer", "" {{
	}}
	AnimationCurveNode: 502, "AnimCurveNode::R", "" {{
		Properties70:  {{
			P: "d|X", "Number", "", "A",0
			P: "d|Y", "Number", "", "A",0
			P: "d|Z", "Number", "", "A",0
		}}
	}}
	AnimationCurve: 503, "AnimCurve::", "" {{
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {{
			a: 0,46186158000
		}}
		KeyValueFloat: *2 {{
			a: 0.0,90.0
		}}
		KeyAttrFlags: *1 {{
			a: 4
		}}
		KeyAttrDataFloat: *4 {{
			a: 0,0,0,0
		}}
		KeyAttrRefCount: *1 {{
			a: 2
		}}
	}}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 101, 0
	C: "OO", 102, 101
	C: "OO", 200, 100
	C: "OO", 300, 200
	C: "OO", 301, 300
	C: "OO", 302, 300
	C: "OO", 101, 301
	C: "OO", 102, 302
	C: "OO", 501, 500
	C: "OO", 502, 501
	C: "OP", 502, 102, "Lcl Rotation"
	C: "OP", 503, 502, "d|Z"
}}
"#
        );

        let imported = import_fbx("skinned.fbx", fbx.as_bytes(), 1.0, true).unwrap();
        assert_eq!(imported.model.meshes.len(), 1);
        assert_eq!(imported.model.info.skins.len(), 1);
        assert_eq!(imported.model.info.skins[0].joints, ["BoneRoot", "BoneChild"]);
        assert_eq!(imported.model.animation_names, ["wave"]);
        assert_eq!(imported.model.info.animations.len(), 1);
        assert!(imported.model.info.animations[0].track_hash.is_some());

        let mesh = &imported.model.meshes[0].mesh;
        let binding = mesh.binding.as_ref().unwrap();
        assert!(binding.rig.order().is_ok());
        assert_eq!(binding.rig.skins.len(), 1);
        assert_eq!(binding.rig.skins[0].joints.len(), 2);
        // Inverse bind translation of BoneChild (-100 cm) is normalized to -1.0 m.
        assert!((binding.rig.skins[0].inverse[1][13] - (-1.0)).abs() < 1e-4);

        assert_eq!(binding.weights.len(), mesh.vertices.len());
        for w in &binding.weights {
            let sum: f32 = w.weights.iter().sum();
            assert!((sum - 1.0).abs() < 1e-5, "weight sum not normalized: {sum}");
        }
        // Vertex 1 has 0.6 on joint 1 (sorted first) and 0.4 on joint 0.
        assert_eq!(binding.weights[1].joints[0], 1);
        assert!((binding.weights[1].weights[0] - 0.6).abs() < 1e-5);
        assert_eq!(binding.weights[1].joints[1], 0);
        assert!((binding.weights[1].weights[1] - 0.4).abs() < 1e-5);

        let (clip, morph_tracks, rest_rig) =
            import_fbx_clip_with_rest_rig("skinned.fbx", fbx.as_bytes(), 1.0, 0).unwrap();
        assert!(morph_tracks.is_empty());
        assert!(clip.validate().is_ok());
        assert!((clip.duration - 1.0).abs() < 1e-4);

        let rot_track = clip
            .tracks
            .iter()
            .find(|t| {
                t.target_node == "BoneRoot/BoneChild" && t.property == TrackProperty::RotationQuat
            })
            .expect("expected animated rotation track for BoneRoot/BoneChild");
        assert!(rot_track.times.len() >= 2);
        let q_start = Quat::from_array(rot_track.sample(0.0)).normalize();
        let q_end = Quat::from_array(rot_track.sample(clip.duration)).normalize();
        let expected_end = Quat::from_rotation_z(FRAC_PI_2);
        assert!(q_start.dot(Quat::IDENTITY).abs() > 0.9999);
        assert!(
            q_end.dot(expected_end).abs() > 0.999,
            "expected +90 deg Z at clip end ({expected_end:?}), got {q_end:?}"
        );

        let pose_end = rest_rig.sample(Some(&clip), clip.duration).unwrap();
        let child_idx = rest_rig
            .nodes
            .iter()
            .position(|n| n.name == "BoneChild")
            .unwrap();
        assert!(pose_end.local[child_idx].rotation.dot(expected_end).abs() > 0.999);
    }

    #[test]
    fn fbx_blendshape_deformer_extracts_sparse_morph_targets_and_weight_curve() {
        let fbx = format!(
            r#"{FBX_HEADER_CM_Y_UP}
Objects:  {{
	Geometry: 200, "Geometry::FaceMesh", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,100,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Geometry: 201, "Geometry::SmileShape", "Shape" {{
		Indexes: *1 {{
			a: 2
		}}
		Vertices: *3 {{
			a: 0,50,0
		}}
		Normals: *3 {{
			a: 0,0,0
		}}
	}}
	Model: 100, "Model::Face", "Mesh" {{
		Version: 232
	}}
	Deformer: 400, "Deformer::FaceBlend", "BlendShape" {{
		Version: 100
	}}
	Deformer: 401, "Deformer::Smile", "BlendShapeChannel" {{
		Version: 100
		FullWeights: *1 {{
			a: 100.0
		}}
		Properties70:  {{
			P: "DeformPercent", "Number", "", "A",25.0
		}}
	}}
	AnimationStack: 500, "AnimStack::Expression", "" {{
		Properties70:  {{
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}}
	}}
	AnimationLayer: 501, "AnimLayer::BaseLayer", "" {{
	}}
	AnimationCurveNode: 502, "AnimCurveNode::DeformPercent", "" {{
		Properties70:  {{
			P: "d|DeformPercent", "Number", "", "A",0
		}}
	}}
	AnimationCurve: 503, "AnimCurve::", "" {{
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {{
			a: 0,46186158000
		}}
		KeyValueFloat: *2 {{
			a: 0.0,100.0
		}}
		KeyAttrFlags: *1 {{
			a: 4
		}}
		KeyAttrDataFloat: *4 {{
			a: 0,0,0,0
		}}
		KeyAttrRefCount: *1 {{
			a: 2
		}}
	}}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 200, 100
	C: "OO", 400, 200
	C: "OO", 401, 400
	C: "OO", 201, 401
	C: "OO", 501, 500
	C: "OO", 502, 501
	C: "OP", 502, 401, "DeformPercent"
	C: "OP", 503, 502, "d|DeformPercent"
}}
"#
        );

        let imported = import_fbx("morph.fbx", fbx.as_bytes(), 1.0, false).unwrap();
        assert_eq!(imported.mesh_morphs.len(), 1);
        let morph = imported.mesh_morphs[0]
            .as_ref()
            .expect("expected RawFbxMorphSet for FaceMesh");
        assert_eq!(morph.names, ["Smile"]);
        assert!((morph.default_weights[0] - 0.25).abs() < 1e-5);
        assert_eq!(morph.per_target.len(), 1);
        assert_eq!(morph.per_target[0].len(), 1);
        assert_eq!(morph.per_target[0][0].vertex_index, 2);
        // 50 cm delta -> 0.5 m delta after UnitScaleFactor=1.0 normalization.
        assert_vec3_close(morph.per_target[0][0].dp, [0.0, 0.5, 0.0], 1e-4);

        let (clip, morph_tracks, _rig) =
            import_fbx_clip_with_rest_rig("morph.fbx", fbx.as_bytes(), 1.0, 0).unwrap();
        assert!(clip.validate().is_ok());
        assert_eq!(morph_tracks.len(), 1);
        let track = &morph_tracks[0];
        assert_eq!(track.target_node, "Face");
        assert_eq!(track.node_index, Some(0));
        assert_eq!(track.target_name, "Smile");
        assert_eq!(track.target_index, 0);
        assert_eq!(track.times.len(), track.weights.len());
        assert!((track.weights[0] - 0.0).abs() < 1e-5);
        assert!((*track.weights.last().unwrap() - 1.0).abs() < 1e-5);
    }

    fn build_two_stack_fbx(swap_stacks: bool) -> String {
        let stack_a = r#"	AnimationStack: 500, "AnimStack::Idle", "" {
		Properties70:  {
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}
	}
	AnimationLayer: 501, "AnimLayer::IdleLayer", "" {
	}
	AnimationCurveNode: 502, "AnimCurveNode::T", "" {
		Properties70:  {
			P: "d|X", "Number", "", "A",0
			P: "d|Y", "Number", "", "A",0
			P: "d|Z", "Number", "", "A",0
		}
	}
	AnimationCurve: 503, "AnimCurve::", "" {
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {
			a: 0,46186158000
		}
		KeyValueFloat: *2 {
			a: 0.0,100.0
		}
		KeyAttrFlags: *1 {
			a: 4
		}
		KeyAttrDataFloat: *4 {
			a: 0,0,0,0
		}
		KeyAttrRefCount: *1 {
			a: 2
		}
	}"#;

        let stack_b = r#"	AnimationStack: 600, "AnimStack::Run", "" {
		Properties70:  {
			P: "LocalStart", "KTime", "Time", "",0
			P: "LocalStop", "KTime", "Time", "",46186158000
		}
	}
	AnimationLayer: 601, "AnimLayer::RunLayer", "" {
	}
	AnimationCurveNode: 602, "AnimCurveNode::T", "" {
		Properties70:  {
			P: "d|X", "Number", "", "A",0
			P: "d|Y", "Number", "", "A",0
			P: "d|Z", "Number", "", "A",0
		}
	}
	AnimationCurve: 603, "AnimCurve::", "" {
		Default: 0
		KeyVer: 4008
		KeyTime: *2 {
			a: 0,46186158000
		}
		KeyValueFloat: *2 {
			a: 0.0,300.0
		}
		KeyAttrFlags: *1 {
			a: 4
		}
		KeyAttrDataFloat: *4 {
			a: 0,0,0,0
		}
		KeyAttrRefCount: *1 {
			a: 2
		}
	}"#;

        let (first, second) = if swap_stacks {
            (stack_b, stack_a)
        } else {
            (stack_a, stack_b)
        };

        format!(
            r#"{FBX_HEADER_CM_Y_UP}
Objects:  {{
	Geometry: 200, "Geometry::MoverMesh", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,100,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Model: 100, "Model::Mover", "Mesh" {{
		Version: 232
		Properties70:  {{
			P: "Lcl Translation", "Lcl Translation", "", "A",0,0,0
		}}
	}}
{first}
{second}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 200, 100
	C: "OO", 501, 500
	C: "OO", 502, 501
	C: "OP", 502, 100, "Lcl Translation"
	C: "OP", 503, 502, "d|X"
	C: "OO", 601, 600
	C: "OO", 602, 601
	C: "OP", 602, 100, "Lcl Translation"
	C: "OP", 603, 602, "d|Y"
}}
"#
        )
    }

    #[test]
    fn fbx_multi_stack_track_hash_survives_reorder_and_corrupt_input_rejected() {
        let original = import_fbx(
            "multi_a.fbx",
            build_two_stack_fbx(false).as_bytes(),
            1.0,
            false,
        )
        .unwrap();
        let reordered = import_fbx(
            "multi_b.fbx",
            build_two_stack_fbx(true).as_bytes(),
            1.0,
            false,
        )
        .unwrap();

        assert_eq!(original.model.info.animations.len(), 2);
        assert_eq!(reordered.model.info.animations.len(), 2);
        assert_eq!(original.model.animation_names, ["idle", "run"]);
        assert_eq!(reordered.model.animation_names, ["run", "idle"]);

        let orig_idle_hash = original.model.info.animations[0].track_hash.as_deref();
        let orig_run_hash = original.model.info.animations[1].track_hash.as_deref();
        let reord_run_hash = reordered.model.info.animations[0].track_hash.as_deref();
        let reord_idle_hash = reordered.model.info.animations[1].track_hash.as_deref();

        assert!(orig_idle_hash.is_some());
        assert!(orig_run_hash.is_some());
        assert_ne!(orig_idle_hash, orig_run_hash);
        assert_eq!(orig_idle_hash, reord_idle_hash);
        assert_eq!(orig_run_hash, reord_run_hash);

        // Corrupt / garbage inputs and truncated Binary FBX header must cleanly return Err without panicking.
        assert!(import_fbx("empty.fbx", b"", 1.0, false).is_err());
        assert!(import_fbx("garbage.fbx", b"not a valid fbx payload at all", 1.0, false).is_err());
        let truncated_binary = b"Kaydara FBX Binary  \0\x1a\0";
        assert!(import_fbx("truncated.fbx", truncated_binary, 1.0, false).is_err());
        assert!(import_fbx_clip_with_rest_rig("truncated.fbx", truncated_binary, 1.0, 0).is_err());
    }

    #[test]
    fn fbx_more_than_four_skin_influences_pack_consecutive_groups_and_normalize() {
        let fbx = format!(
            r#"{FBX_HEADER_CM_Y_UP}
Objects:  {{
	Geometry: 200, "Geometry::MultiBoneMesh", "Mesh" {{
		Vertices: *9 {{
			a: 0,0,0, 100,0,0, 0,100,0
		}}
		PolygonVertexIndex: *3 {{
			a: 0,1,-3
		}}
	}}
	Model: 100, "Model::SkinMesh", "Mesh" {{ Version: 232 }}
	Model: 101, "Model::B0", "LimbNode" {{ Version: 232 }}
	Model: 102, "Model::B1", "LimbNode" {{ Version: 232 }}
	Model: 103, "Model::B2", "LimbNode" {{ Version: 232 }}
	Model: 104, "Model::B3", "LimbNode" {{ Version: 232 }}
	Model: 105, "Model::B4", "LimbNode" {{ Version: 232 }}
	Deformer: 300, "Deformer::Skin5", "Skin" {{
		Version: 101
		SkinningType: "Linear"
	}}
	Deformer: 301, "Deformer::C0", "Cluster" {{
		Version: 100
		Indexes: *3 {{ a: 0,1,2 }}
		Weights: *3 {{ a: 0.5,1.0,1.0 }}
		Transform: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
		TransformLink: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
	}}
	Deformer: 302, "Deformer::C1", "Cluster" {{
		Version: 100
		Indexes: *1 {{ a: 0 }}
		Weights: *1 {{ a: 0.4 }}
		Transform: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
		TransformLink: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
	}}
	Deformer: 303, "Deformer::C2", "Cluster" {{
		Version: 100
		Indexes: *1 {{ a: 0 }}
		Weights: *1 {{ a: 0.3 }}
		Transform: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
		TransformLink: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
	}}
	Deformer: 304, "Deformer::C3", "Cluster" {{
		Version: 100
		Indexes: *1 {{ a: 0 }}
		Weights: *1 {{ a: 0.2 }}
		Transform: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
		TransformLink: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
	}}
	Deformer: 305, "Deformer::C4", "Cluster" {{
		Version: 100
		Indexes: *1 {{ a: 0 }}
		Weights: *1 {{ a: 0.1 }}
		Transform: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
		TransformLink: *16 {{ a: 1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1 }}
	}}
}}
Connections:  {{
	C: "OO", 100, 0
	C: "OO", 101, 0
	C: "OO", 102, 101
	C: "OO", 103, 102
	C: "OO", 104, 103
	C: "OO", 105, 104
	C: "OO", 200, 100
	C: "OO", 300, 200
	C: "OO", 301, 300
	C: "OO", 302, 300
	C: "OO", 303, 300
	C: "OO", 304, 300
	C: "OO", 305, 300
	C: "OO", 101, 301
	C: "OO", 102, 302
	C: "OO", 103, 303
	C: "OO", 104, 304
	C: "OO", 105, 305
}}
"#
        );

        let imported = import_fbx("skin5.fbx", fbx.as_bytes(), 1.0, false).unwrap();
        let mesh = &imported.model.meshes[0].mesh;
        let binding = mesh.binding.as_ref().unwrap();
        // 5 influences on vertex 0 -> stride = 2 consecutive Weights groups per vertex (3 * 2 = 6).
        assert_eq!(binding.weights.len(), mesh.vertices.len() * 2);
        for row in binding.weights.chunks_exact(2) {
            let sum: f32 = row.iter().flat_map(|w| w.weights).sum();
            assert!((sum - 1.0).abs() < 1e-5, "5-bone row sum != 1.0: {sum}");
        }
        // Vertex 0 has 5 non-zero weights (0.5, 0.4, 0.3, 0.2, 0.1 -> sum 1.5), with 5th influence in group 1 lane 0.
        assert!((binding.weights[1].weights[0] - (0.1 / 1.5)).abs() < 1e-5);
        assert_eq!(binding.weights[1].joints[0], 4);
    }
}
