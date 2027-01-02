use crate::legacy_v1_toml::{LEGACY_IDENTITY_UV, LegacyMapSlot as MapSlot, LegacyMaterialV1Data};
use crate::meta::{ModelInfo, SkinInfo, TextureType};
use base64::Engine as _;
#[path = "gltf_material.rs"]
mod gltf_material;
use falx_runtime::{
    fileloader::{
        cooked::{
            AlphaMode, AnimationClipAsset, MeshAsset, MeshVertex, MorphDelta, MorphTargets, SubMesh,
        },
        uid::{AssetUid, builtin_uids},
    },
    foundation::{Error, Result, Transform, ensure},
};
use glam::{Mat4, Quat, Vec2, Vec3, Vec4};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Clone, Debug)]
pub struct ImportedGltfMesh {
    pub name: String,
    pub mesh: MeshAsset,
    pub material_slots: Vec<Option<usize>>,
    pub variants: Vec<BTreeMap<usize, usize>>,
}

#[derive(Clone, Debug)]
pub struct ImportedGltfMaterial {
    pub name: String,
    pub material: LegacyMaterialV1Data,
    pub images: BTreeMap<MapSlot, usize>,
}

#[derive(Clone, Debug)]
pub struct ImportedGltfImage {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct ImportedGltfNode {
    pub name: String,
    pub parent: Option<usize>,
    pub transform: Transform,
    pub mesh_index: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct ImportedGltf {
    pub info: ModelInfo,
    pub meshes: Vec<ImportedGltfMesh>,
    pub materials: Vec<ImportedGltfMaterial>,
    pub images: Vec<ImportedGltfImage>,
    pub animation_names: Vec<String>,
    pub nodes: Vec<ImportedGltfNode>,
}

/// Lightweight glTF/GLB material header parser (skips geometry & image decoding) for
/// Shader 2.0 variant collection across embedded model sub-materials.
pub fn import_gltf_materials_only(
    source_path: &str,
    bytes: &[u8],
) -> Result<Vec<ImportedGltfMaterial>> {
    let json = if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
        parse_glb(bytes)?.0
    } else {
        serde_json::from_slice(bytes)
            .map_err(|e| Error(format!("{source_path}: invalid glTF JSON: {e}")))?
    };
    parse_gltf_materials(&json)
}

fn parse_gltf_materials(json: &Value) -> Result<Vec<ImportedGltfMaterial>> {
    let mut materials = Vec::new();
    if let Some(mat_arr) = json["materials"].as_array() {
        for (i, m) in mat_arr.iter().enumerate() {
            let name = sanitize_sub_name(
                m["name"].as_str().unwrap_or(&format!("mat_{i}")),
                &format!("mat_{i}"),
            );
            let pbr = &m["pbrMetallicRoughness"];
            let base_color =
                read_f32_array4(&pbr["baseColorFactor"]).unwrap_or([1.0, 1.0, 1.0, 1.0]);
            let metallic = pbr["metallicFactor"]
                .as_f64()
                .unwrap_or(1.0)
                .clamp(0.0, 1.0) as f32;
            let roughness = pbr["roughnessFactor"]
                .as_f64()
                .unwrap_or(1.0)
                .clamp(0.0, 1.0) as f32;
            let emissive_factor = read_f32_array3(&m["emissiveFactor"]).unwrap_or([0.0, 0.0, 0.0]);
            let normal_scale = m["normalTexture"]["scale"].as_f64().unwrap_or(1.0) as f32;
            let occlusion_strength = m["occlusionTexture"]["strength"]
                .as_f64()
                .unwrap_or(1.0)
                .clamp(0.0, 1.0) as f32;
            let alpha_mode = match m["alphaMode"].as_str().unwrap_or("OPAQUE") {
                "MASK" => AlphaMode::Mask,
                "BLEND" => AlphaMode::Blend,
                _ => AlphaMode::Opaque,
            };
            let alpha_cutoff = m["alphaCutoff"].as_f64().unwrap_or(0.5) as f32;
            let double_sided = m["doubleSided"].as_bool().unwrap_or(false);

            let (features, images) = gltf_material::features(json, m)?;
            materials.push(ImportedGltfMaterial {
                name,
                images,
                material: LegacyMaterialV1Data {
                    pbr: Some(Box::new(features)),
                    shader: builtin_uids::lit_shader(),
                    base_color,
                    emissive_factor,
                    metallic,
                    roughness,
                    normal_scale,
                    occlusion_strength,
                    alpha_mode,
                    alpha_cutoff,
                    double_sided,
                    uv_transform: LEGACY_IDENTITY_UV,
                    sheen: 0.,
                    translucency: 0.,
                    clearcoat: m["extensions"]["KHR_materials_clearcoat"]["clearcoatFactor"]
                        .as_f64()
                        .unwrap_or(0.0)
                        .clamp(0.0, 1.0) as f32,
                    coat_roughness:
                        m["extensions"]["KHR_materials_clearcoat"]["clearcoatRoughnessFactor"]
                            .as_f64()
                            .unwrap_or(if m["extensions"]["KHR_materials_clearcoat"].is_object() {
                                0.
                            } else {
                                0.22
                            })
                            .clamp(0.0, 1.0) as f32,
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
    }
    validate_layer_maps(&materials)?;
    Ok(materials)
}

// The header-only variant collector and the full importer must agree before
// image indices are replaced by project UIDs. One image has one Cook colour space.
fn validate_layer_maps(materials: &[ImportedGltfMaterial]) -> Result<()> {
    use MapSlot::*;
    let incompatible: std::collections::BTreeSet<_> = materials
        .iter()
        .flat_map(|m| {
            [
                Base,
                Emissive,
                Normal,
                CoatNormal,
                SpecularColor,
                SheenColor,
            ]
            .into_iter()
            .filter_map(|slot| m.images.get(&slot).copied())
        })
        .collect();
    for m in materials {
        let active = crate::material_v2::check_layer_sources(&m.material, true)
            .map_err(|e| Error(format!("{}: {e}", m.name)))?;
        for slot in &active {
            let index = m.images[slot];
            ensure(
                !incompatible.contains(&index),
                &format!(
                    "{}: {slot:?} image {index} cannot share a colour or normal texture",
                    m.name
                ),
            )?;
        }
        if !active.is_empty() {
            // Preserve image aliasing, notably packed AO/metallic-roughness.
            let resolved = m.resolve(|i| Some(AssetUid::from_bytes((i as u128 + 1).to_le_bytes())));
            crate::material_v2::validate_lit_layers(&resolved)
                .map_err(|e| Error(format!("{}: {e}", m.name)))?;
        }
    }
    Ok(())
}

pub fn import_gltf(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    generate_tangents: bool,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<ImportedGltf> {
    let (json, glb_bin) = if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
        parse_glb(bytes)?
    } else {
        let v: Value = serde_json::from_slice(bytes)
            .map_err(|e| Error(format!("{source_path}: invalid glTF JSON: {e}")))?;
        (v, None)
    };

    let parent_dir = source_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");

    let buffers = load_buffers(&json, glb_bin.as_deref(), parent_dir, resolve_external)?;
    let views = json["bufferViews"].as_array().cloned().unwrap_or_default();
    let accessors = json["accessors"].as_array().cloned().unwrap_or_default();

    // Load images
    let mut images = Vec::new();
    if let Some(img_arr) = json["images"].as_array() {
        for (i, img) in img_arr.iter().enumerate() {
            let name = sanitize_sub_name(
                img["name"].as_str().unwrap_or(&format!("tex_{i}")),
                &format!("tex_{i}"),
            );
            let mime = img["mimeType"].as_str().unwrap_or("image/png").to_owned();
            let data = if let Some(bv_idx) = img["bufferView"].as_u64() {
                slice_buffer_view(&buffers, &views, bv_idx as usize)?.to_vec()
            } else if let Some(uri) = img["uri"].as_str() {
                load_uri(uri, parent_dir, resolve_external)?
            } else {
                return Err(Error(format!("{source_path}: image {i} missing data")));
            };
            images.push(ImportedGltfImage {
                name,
                mime_type: mime,
                bytes: data,
            });
        }
    }

    let variants: Vec<String> = json["extensions"]["KHR_materials_variants"]["variants"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .map(|(i, v)| {
            v["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Variant {i}"))
        })
        .collect();

    // Load materials
    let materials = parse_gltf_materials(&json)?;

    // Load meshes
    let mut meshes = Vec::new();
    if let Some(mesh_arr) = json["meshes"].as_array() {
        for (mi, mesh_json) in mesh_arr.iter().enumerate() {
            let mesh_name = sanitize_sub_name(
                mesh_json["name"].as_str().unwrap_or(&format!("mesh_{mi}")),
                &format!("mesh_{mi}"),
            );
            let prims = mesh_json["primitives"]
                .as_array()
                .ok_or_else(|| Error(format!("{source_path}: mesh {mi} missing primitives")))?;
            let mut all_verts = Vec::new();
            let mut all_indices = Vec::new();
            let mut submeshes = Vec::new();
            let mut material_slots = Vec::new();
            let mut variant_slots = Vec::new();
            let mut mesh_min = [f32::INFINITY; 3];
            let mut mesh_max = [f32::NEG_INFINITY; 3];
            let morph_target_count = prims
                .iter()
                .filter_map(|p| p["targets"].as_array().map(Vec::len))
                .max()
                .unwrap_or(0);
            let mut per_target_deltas: Vec<Vec<MorphDelta>> = vec![Vec::new(); morph_target_count];

            for (pi, prim) in prims.iter().enumerate() {
                let attrs = &prim["attributes"];
                let pos_acc = attrs["POSITION"]
                    .as_u64()
                    .ok_or_else(|| Error(format!("{source_path}: primitive missing POSITION")))?
                    as usize;
                let mut positions = read_vec3_accessor(&buffers, &views, &accessors, pos_acc)?;
                if (scale - 1.0).abs() > 1e-6 {
                    for p in &mut positions {
                        *p = [p[0] * scale, p[1] * scale, p[2] * scale];
                    }
                }
                let vcount = positions.len();
                let indices: Vec<u32> = if let Some(idx_acc) = prim["indices"].as_u64() {
                    read_index_accessor(&buffers, &views, &accessors, idx_acc as usize)?
                } else {
                    (0..vcount as u32).collect()
                };
                let normals = if let Some(n_acc) = attrs["NORMAL"].as_u64() {
                    read_vec3_accessor(&buffers, &views, &accessors, n_acc as usize)?
                } else {
                    compute_vertex_normals(&positions, &indices)
                };
                let uvs = if let Some(uv_acc) = attrs["TEXCOORD_0"].as_u64() {
                    read_vec2_accessor(&buffers, &views, &accessors, uv_acc as usize)?
                } else {
                    vec![[0.0, 0.0]; vcount]
                };
                ensure(uvs.len() == vcount, "TEXCOORD_0 count mismatch")?;
                let lightmap_uvs = if let Some(uv_acc) = attrs["TEXCOORD_1"].as_u64() {
                    let values = read_vec2_accessor(&buffers, &views, &accessors, uv_acc as usize)?;
                    ensure(values.len() == vcount, "TEXCOORD_1 count mismatch")?;
                    values
                } else {
                    Vec::new()
                };
                let extra = |name: &str| -> Result<Vec<[f32; 2]>> {
                    let Some(id) = attrs[name].as_u64() else {
                        return Ok(Vec::new());
                    };
                    let values = read_vec2_accessor(&buffers, &views, &accessors, id as usize)?;
                    ensure(values.len() == vcount, "additional UV count mismatch")?;
                    Ok(values)
                };
                let uv2 = extra("TEXCOORD_2")?;
                let uv3 = extra("TEXCOORD_3")?;
                let colors = if let Some(id) = attrs["COLOR_0"].as_u64() {
                    let values = read_colors(&buffers, &views, &accessors, id as usize)?;
                    ensure(values.len() == vcount, "COLOR_0 count mismatch")?;
                    values
                } else {
                    Vec::new()
                };
                let tangents = if let Some(t_acc) = attrs["TANGENT"].as_u64() {
                    read_vec4_accessor(&buffers, &views, &accessors, t_acc as usize)?
                } else if generate_tangents {
                    compute_vertex_tangents(&positions, &normals, &uvs, &indices)
                } else {
                    vec![[1.0, 0.0, 0.0, 1.0]; vcount]
                };

                let base_vertex = all_verts.len() as u32;
                let first_index = all_indices.len() as u32;
                let mut s_min = [f32::INFINITY; 3];
                let mut s_max = [f32::NEG_INFINITY; 3];
                for (i, &p) in positions.iter().enumerate() {
                    for k in 0..3 {
                        s_min[k] = s_min[k].min(p[k]);
                        s_max[k] = s_max[k].max(p[k]);
                        mesh_min[k] = mesh_min[k].min(p[k]);
                        mesh_max[k] = mesh_max[k].max(p[k]);
                    }
                    all_verts.push(MeshVertex {
                        color: colors.get(i).copied().unwrap_or([1.; 4]),
                        extra_uv: {
                            let [u, v] = uv2.get(i).copied().unwrap_or_default();
                            let [s, t] = uv3.get(i).copied().unwrap_or_default();
                            [u, v, s, t]
                        },
                        position: p,
                        normal: *normals.get(i).unwrap_or(&[0.0, 1.0, 0.0]),
                        tangent: *tangents.get(i).unwrap_or(&[1.0, 0.0, 0.0, 1.0]),
                        uv: *uvs.get(i).unwrap_or(&[0.0, 0.0]),
                        lightmap_uv: lightmap_uvs.get(i).copied().unwrap_or_default(),
                    });
                }
                for idx in &indices {
                    all_indices.push(base_vertex + *idx);
                }
                if let Some(targets_arr) = prim["targets"].as_array() {
                    for (ti, target_obj) in targets_arr.iter().enumerate() {
                        if ti >= per_target_deltas.len() {
                            break;
                        }
                        let dp_list = if let Some(acc) = target_obj["POSITION"].as_u64() {
                            let mut vals =
                                read_vec3_accessor(&buffers, &views, &accessors, acc as usize)?;
                            ensure(vals.len() == vcount, "morph POSITION count mismatch")?;
                            if (scale - 1.0).abs() > 1e-6 {
                                for p in &mut vals {
                                    *p = [p[0] * scale, p[1] * scale, p[2] * scale];
                                }
                            }
                            Some(vals)
                        } else {
                            None
                        };
                        let dn_list = if let Some(acc) = target_obj["NORMAL"].as_u64() {
                            let vals =
                                read_vec3_accessor(&buffers, &views, &accessors, acc as usize)?;
                            ensure(vals.len() == vcount, "morph NORMAL count mismatch")?;
                            Some(vals)
                        } else {
                            None
                        };
                        let dt_list = if let Some(acc) = target_obj["TANGENT"].as_u64() {
                            let vals =
                                read_vec3_accessor(&buffers, &views, &accessors, acc as usize)?;
                            ensure(vals.len() == vcount, "morph TANGENT count mismatch")?;
                            Some(vals)
                        } else {
                            None
                        };
                        let dst = &mut per_target_deltas[ti];
                        for i in 0..vcount {
                            let dp = dp_list.as_ref().map_or([0.0; 3], |v| v[i]);
                            let dn = dn_list.as_ref().map_or([0.0; 3], |v| v[i]);
                            let dt = dt_list.as_ref().map_or([0.0; 3], |v| v[i]);
                            if dp != [0.0; 3] || dn != [0.0; 3] || dt != [0.0; 3] {
                                dst.push(MorphDelta {
                                    vertex_index: base_vertex + i as u32,
                                    dp,
                                    dn,
                                    dt,
                                });
                            }
                        }
                    }
                }
                let mat_slot = prim.get("material").map(|v| {
                    v.as_u64().and_then(|n| usize::try_from(n).ok())
                        .filter(|&n| n < materials.len())
                        .ok_or_else(|| Error(format!("{source_path}: mesh {mi} primitives[{pi}].material index out of range")))
                }).transpose()?;
                material_slots.push(mat_slot);
                let mut bindings = BTreeMap::new();
                for binding in prim["extensions"]["KHR_materials_variants"]["mappings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let mat = binding["material"]
                        .as_u64()
                        .ok_or_else(|| Error("missing variant material".into()))?
                        as usize;
                    ensure(mat < materials.len(), "variant material index out of range")?;
                    for id in binding["variants"].as_array().into_iter().flatten() {
                        let id = id
                            .as_u64()
                            .ok_or_else(|| Error("invalid variant index".into()))?
                            as usize;
                        ensure(
                            id < variants.len() && bindings.insert(id, mat).is_none(),
                            "invalid or duplicate material variant",
                        )?;
                    }
                }
                variant_slots.push(bindings);
                // The same explicit id can be used in separately authored LOD files.
                // A missing id is assigned from the source material's stable metadata UID at cook.
                let slot_id = match prim["extras"]
                    .get("falx_slot")
                    .or_else(|| json["materials"][mat_slot?]["extras"].get("falx_slot"))
                {
                    None => String::new(),
                    Some(Value::String(id)) if !id.trim().is_empty() && id.len() <= 256 => {
                        id.clone()
                    }
                    Some(value) if value.is_u64() => value.to_string(),
                    _ => {
                        return Err(Error(format!(
                            "{source_path}: mesh {mi} primitives[{pi}].extras.falx_slot must be a nonempty string (<=256 bytes) or unsigned integer"
                        )));
                    }
                };
                submeshes.push(SubMesh {
                    slot_id,
                    name: format!("slot_{pi}"),
                    first_index,
                    index_count: indices.len() as u32,
                    base_vertex: 0,
                    default_material: None,
                    aabb_min: s_min,
                    aabb_max: s_max,
                });
            }

            let morph_targets = if morph_target_count > 0 {
                let raw_names = mesh_json["extras"]["targetNames"].as_array();
                let raw_weights = mesh_json["weights"].as_array();
                let mut names = Vec::with_capacity(morph_target_count);
                let mut default_weights = Vec::with_capacity(morph_target_count);
                for ti in 0..morph_target_count {
                    let name = raw_names
                        .and_then(|arr| arr.get(ti))
                        .and_then(Value::as_str)
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| format!("target_{ti}"));
                    let weight = raw_weights
                        .and_then(|arr| arr.get(ti))
                        .and_then(Value::as_f64)
                        .map(|w| w as f32)
                        .unwrap_or(0.0);
                    names.push(name);
                    default_weights.push(weight);
                }
                Some(MorphTargets::build_sparse(
                    names,
                    default_weights,
                    per_target_deltas,
                    1e-6,
                )?)
            } else {
                None
            };

            let mesh = MeshAsset {
                hybrid: None,
                binding: None,
                morph_targets,
                vertices: all_verts,
                indices: all_indices,
                submeshes,
                aabb_min: mesh_min,
                aabb_max: mesh_max,
            };
            mesh.validate()?;
            meshes.push(ImportedGltfMesh {
                name: mesh_name,
                mesh,
                material_slots,
                variants: variant_slots,
            });
        }
    }

    let nodes = read_nodes(&json, scale).map_err(|e| Error(format!("{source_path}: {e}")))?;
    let (animation_names, clip_info) =
        gltf_animation::catalog(&json, &nodes, &buffers, &views, &accessors)
            .map_err(|e| Error(format!("{source_path}: {e}")))?;
    if !nodes.is_empty() {
        let built = bindings(&json, &nodes, &meshes, &buffers, &views, &accessors, scale);
        match built {
            Ok(bindings) => {
                for (mesh, binding) in meshes.iter_mut().zip(bindings) {
                    mesh.mesh.binding = Some(Box::new(binding));
                }
            }
            Err(e) => {
                for mesh in &mut meshes {
                    mesh.mesh.binding = Some(Box::new(Binding {
                        rig: Rig {
                            diagnostic: Some(e.to_string()),
                            ..Default::default()
                        },
                        ..Default::default()
                    }));
                }
            }
        }
    }

    Ok(ImportedGltf {
        info: ModelInfo {
            variants,
            material_version: 1,
            skins: skin_info(&json, &nodes).unwrap_or_default(),
            texture_types: images
                .iter()
                .enumerate()
                .map(|(i, img)| {
                    use MapSlot::*;
                    let used = |k| materials.iter().any(|m| m.images.get(&k) == Some(&i));
                    if used(Normal) || used(CoatNormal) {
                        TextureType::Normal
                    } else if used(MetalRough) {
                        TextureType::Masks
                    } else if used(Base)
                        || used(Emissive)
                        || used(SheenColor)
                        || used(SpecularColor)
                    {
                        TextureType::Color
                    } else if MapSlot::ALL.into_iter().skip(5).any(used) {
                        TextureType::Masks
                    } else if used(Occlusion) {
                        TextureType::Grayscale
                    } else {
                        TextureType::infer(&img.name)
                    }
                })
                .collect(),
            animations: clip_info,
        },
        meshes,
        materials,
        images,
        animation_names,
        nodes,
    })
}

use falx_runtime::rig::{Binding, Node, Rig, Skin, Weights};
#[path = "gltf_animation.rs"]
mod gltf_animation;

fn read_nodes(json: &Value, scale: f32) -> Result<Vec<ImportedGltfNode>> {
    let Some(raw) = json["nodes"].as_array() else {
        return Ok(Vec::new());
    };
    let mut nodes: Vec<_> = raw
        .iter()
        .enumerate()
        .map(|(i, n)| ImportedGltfNode {
            name: n["name"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Node_{i}")),
            transform: read_node_transform(n, scale),
            mesh_index: n["mesh"].as_u64().map(|v| v as usize),
            parent: None,
        })
        .collect();
    for (i, n) in raw.iter().enumerate() {
        for child in n["children"].as_array().into_iter().flatten() {
            let node = child
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|n| nodes.get_mut(n))
                .ok_or_else(|| Error(format!("node {i}: invalid child {child}")))?;
            if let Some(previous) = node.parent.replace(i) {
                return Err(Error(format!(
                    "ambiguous parents {previous} and {i} for node {child}"
                )));
            }
        }
    }
    Ok(nodes)
}

#[cfg(test)]
thread_local! {static CURVES:std::cell::Cell<usize>=const {std::cell::Cell::new(0)};}
#[cfg(test)]
pub(crate) fn import_clip(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    index: usize,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<AnimationClipAsset> {
    import_clip_with_rest_rig(source_path, bytes, scale, index, resolve_external)
        .map(|(clip, _)| clip)
}

pub(crate) fn import_clip_with_rest_rig(
    source_path: &str,
    bytes: &[u8],
    scale: f32,
    index: usize,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<(AnimationClipAsset, falx_runtime::rig::Rig)> {
    let (json, glb_bin) = if bytes.len() >= 12 && &bytes[0..4] == b"glTF" {
        parse_glb(bytes)?
    } else {
        let v: Value = serde_json::from_slice(bytes)
            .map_err(|e| Error(format!("{source_path}: invalid glTF JSON: {e}")))?;
        (v, None)
    };

    let parent_dir = source_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");

    let buffers = load_buffers(&json, glb_bin.as_deref(), parent_dir, resolve_external)?;
    let views = json["bufferViews"].as_array().cloned().unwrap_or_default();
    let accessors = json["accessors"].as_array().cloned().unwrap_or_default();

    let nodes = read_nodes(&json, scale)?;
    let clip = gltf_animation::clip(&json, &nodes, &buffers, &views, &accessors, index, scale)
        .map_err(|e| Error(format!("{source_path}: animation {index}: {e}")))?;
    let rig_nodes = nodes
        .iter()
        .map(|n| {
            let t = n.transform;
            Node {
                name: n.name.clone(),
                parent: n.parent,
                mesh: n.mesh_index,
                skin: None,
                translation: t.translation,
                rotation: Quat::from_euler(
                    glam::EulerRot::XYZEx,
                    t.rotation[0],
                    t.rotation[1],
                    t.rotation[2],
                )
                .to_array(),
                scale: t.scale,
            }
        })
        .collect();
    let roots = nodes
        .iter()
        .enumerate()
        .filter_map(|(i, n)| n.parent.is_none().then_some(i))
        .collect();
    let rest_rig = falx_runtime::rig::Rig {
        nodes: rig_nodes,
        skins: Vec::new(),
        roots,
        diagnostic: None,
    };
    Ok((clip, rest_rig))
}

fn skin_info(json: &Value, nodes: &[ImportedGltfNode]) -> Result<Vec<SkinInfo>> {
    let mut skins = Vec::new();
    for (i, skin) in json["skins"].as_array().into_iter().flatten().enumerate() {
        let mut joints = Vec::new();
        for joint in skin["joints"].as_array().into_iter().flatten() {
            let node = joint
                .as_u64()
                .and_then(|id| nodes.get(id as usize))
                .ok_or_else(|| Error(format!("skin {i}: invalid joint {joint}")))?;
            joints.push(node.name.clone());
        }
        let mut meshes = Vec::new();
        let mut weighted_primitives = 0;
        for (id, node) in nodes.iter().enumerate() {
            if json["nodes"][id]["skin"].as_u64() != Some(i as u64) {
                continue;
            }
            let Some(index) = node.mesh_index else {
                continue;
            };
            let mesh = &json["meshes"][index];
            meshes.push(mesh["name"].as_str().unwrap_or(&node.name).to_owned());
            weighted_primitives += mesh["primitives"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|p| {
                    p["attributes"]["JOINTS_0"].is_u64() && p["attributes"]["WEIGHTS_0"].is_u64()
                })
                .count();
        }
        skins.push(SkinInfo {
            name: skin["name"]
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| format!("Skin_{i}")),
            joints,
            meshes,
            inverse_bind_matrices: skin["inverseBindMatrices"].is_u64(),
            weighted_primitives,
        });
    }
    Ok(skins)
}

pub fn sanitize_sub_name(raw: &str, fallback: &str) -> String {
    let mut s = String::new();
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            s.push(ch.to_ascii_lowercase());
        } else if !s.ends_with('_') {
            s.push('_');
        }
    }
    let trimmed = s.trim_matches('_');
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn parse_glb(bytes: &[u8]) -> Result<(Value, Option<Vec<u8>>)> {
    ensure(bytes.len() >= 20, "truncated GLB header")?;
    let version = u32::from_le_bytes(bytes[4..8].try_into().unwrap());
    ensure(version == 2, "unsupported GLB version")?;
    let total_len = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
    ensure(total_len <= bytes.len(), "truncated GLB payload")?;
    let mut pos = 12_usize;
    let mut json_val: Option<Value> = None;
    let mut bin_chunk: Option<Vec<u8>> = None;
    while pos + 8 <= total_len {
        let chunk_len = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
        let chunk_type = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap());
        pos += 8;
        ensure(pos + chunk_len <= total_len, "truncated GLB chunk")?;
        let data = &bytes[pos..pos + chunk_len];
        pos += chunk_len;
        if chunk_type == 0x4E4F_534A {
            json_val = Some(
                serde_json::from_slice(data)
                    .map_err(|e| Error(format!("invalid GLB JSON chunk: {e}")))?,
            );
        } else if chunk_type == 0x004E_4942 {
            bin_chunk = Some(data.to_vec());
        }
    }
    let json = json_val.ok_or_else(|| Error("GLB missing JSON chunk".into()))?;
    Ok((json, bin_chunk))
}

fn load_buffers(
    json: &Value,
    glb_bin: Option<&[u8]>,
    parent_dir: &str,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Vec<Vec<u8>>> {
    let mut out = Vec::new();
    let Some(arr) = json["buffers"].as_array() else {
        return Ok(out);
    };
    for (i, buf) in arr.iter().enumerate() {
        if let Some(uri) = buf["uri"].as_str() {
            out.push(load_uri(uri, parent_dir, resolve_external)?);
        } else if i == 0
            && let Some(bin) = glb_bin
        {
            out.push(bin.to_vec());
        } else {
            return Err(Error(format!(
                "glTF buffer {i} has no uri or GLB bin chunk"
            )));
        }
    }
    Ok(out)
}

fn load_uri(
    uri: &str,
    parent_dir: &str,
    resolve_external: &dyn Fn(&str) -> Option<Vec<u8>>,
) -> Result<Vec<u8>> {
    if let Some(rest) = uri.strip_prefix("data:") {
        let (_, b64) = rest
            .split_once(";base64,")
            .ok_or_else(|| Error("unsupported non-base64 data URI in glTF".into()))?;
        return base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|e| Error(format!("invalid glTF base64 URI: {e}")));
    }
    let rel = if parent_dir.is_empty() {
        uri.to_owned()
    } else {
        format!("{parent_dir}/{uri}")
    };
    resolve_external(&rel).ok_or_else(|| Error(format!("missing external glTF resource {rel}")))
}

fn slice_buffer_view<'a>(buffers: &'a [Vec<u8>], views: &[Value], idx: usize) -> Result<&'a [u8]> {
    let view = views
        .get(idx)
        .ok_or_else(|| Error(format!("invalid bufferView {idx}")))?;
    let buf_idx = view["buffer"].as_u64().unwrap_or(0) as usize;
    let offset = view["byteOffset"].as_u64().unwrap_or(0) as usize;
    let length = view["byteLength"].as_u64().unwrap_or(0) as usize;
    let buf = buffers
        .get(buf_idx)
        .ok_or_else(|| Error(format!("invalid buffer {buf_idx}")))?;
    buf.get(offset..)
        .and_then(|bytes| bytes.get(..length))
        .ok_or_else(|| Error("bufferView range out of bounds".into()))
}

fn accessor_slice<'a>(
    buffers: &'a [Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<(&'a [u8], usize, usize, u64)> {
    let acc = accessors
        .get(idx)
        .ok_or_else(|| Error(format!("invalid accessor {idx}")))?;
    let view_idx = acc["bufferView"]
        .as_u64()
        .ok_or_else(|| Error("accessor missing bufferView".into()))? as usize;
    let base = slice_buffer_view(buffers, views, view_idx)?;
    let view = &views[view_idx];
    let acc_off = acc["byteOffset"].as_u64().unwrap_or(0) as usize;
    let count = acc["count"].as_u64().unwrap_or(0) as usize;
    let comp_type = acc["componentType"].as_u64().unwrap_or(0);
    let stride = view["byteStride"].as_u64().unwrap_or(0) as usize;
    let data = base
        .get(acc_off..)
        .ok_or_else(|| Error("accessor byteOffset out of bounds".into()))?;
    Ok((data, count, stride, comp_type))
}

fn read_f32_accessor(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<f32>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    ensure(comp == 5126, "expected f32 accessor")?;
    let step = if stride == 0 { 4 } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * step;
        let b = data
            .get(off..off + 4)
            .ok_or_else(|| Error("truncated f32 accessor".into()))?;
        out.push(f32::from_le_bytes(b.try_into().unwrap()));
    }
    Ok(out)
}

fn read_colors(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<[f32; 4]>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    let n = match accessors[idx]["type"].as_str() {
        Some("VEC3") => 3,
        Some("VEC4") => 4,
        _ => return Err(Error("expected VEC3/VEC4 colors".into())),
    };
    let bytes = match (
        comp,
        accessors[idx]["normalized"].as_bool().unwrap_or(false),
    ) {
        (5126, false) => 4,
        (5123, true) => 2,
        (5121, true) => 1,
        _ => return Err(Error("invalid COLOR_0 component".into())),
    };
    let width = n * bytes;
    let step = if stride == 0 { width } else { stride };
    ensure(
        step >= width
            && (count == 0 || (data.len() >= width && count - 1 <= (data.len() - width) / step)),
        "truncated COLOR_0",
    )?;
    Ok((0..count)
        .map(|i| {
            let mut color = [1.; 4];
            for (value, b) in color
                .iter_mut()
                .zip(data[i * step..i * step + width].chunks_exact(bytes))
            {
                *value = match bytes {
                    1 => b[0] as f32 / 255.,
                    2 => u16::from_le_bytes(b.try_into().unwrap()) as f32 / 65535.,
                    _ => f32::from_le_bytes(b.try_into().unwrap()),
                };
            }
            color
        })
        .collect())
}

fn read_vec2_accessor(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<[f32; 2]>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    ensure(
        accessors[idx]["type"] == "VEC2",
        "expected VEC2 UV accessor",
    )?;
    let normalized = accessors[idx]["normalized"].as_bool().unwrap_or(false);
    let width = match (comp, normalized) {
        (5126, false) => 8,
        (5123, true) => 4,
        (5121, true) => 2,
        _ => {
            return Err(Error(format!(
                "UV accessor {idx}: expected float or normalized unsigned byte/short, got {comp}"
            )));
        }
    };
    let step = if stride == 0 { width } else { stride };
    ensure(step >= width, "UV stride smaller than VEC2")?;
    ensure(
        count == 0 || (data.len() >= width && (count - 1) <= (data.len() - width) / step),
        "truncated UV accessor",
    )?;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * step;
        let b = &data[off..off + width];
        out.push(match comp {
            5121 => [b[0] as f32 / 255., b[1] as f32 / 255.],
            5123 => [
                u16::from_le_bytes([b[0], b[1]]) as f32 / 65535.,
                u16::from_le_bytes([b[2], b[3]]) as f32 / 65535.,
            ],
            _ => [
                f32::from_le_bytes(b[0..4].try_into().unwrap()),
                f32::from_le_bytes(b[4..8].try_into().unwrap()),
            ],
        });
    }
    Ok(out)
}

fn read_vec3_accessor(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<[f32; 3]>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    ensure(comp == 5126, "expected vec3 f32 accessor")?;
    let step = if stride == 0 { 12 } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * step;
        let b = data
            .get(off..off + 12)
            .ok_or_else(|| Error("truncated vec3 accessor".into()))?;
        out.push([
            f32::from_le_bytes(b[0..4].try_into().unwrap()),
            f32::from_le_bytes(b[4..8].try_into().unwrap()),
            f32::from_le_bytes(b[8..12].try_into().unwrap()),
        ]);
    }
    Ok(out)
}

fn read_vec4_accessor(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<[f32; 4]>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    ensure(comp == 5126, "expected vec4 f32 accessor")?;
    let step = if stride == 0 { 16 } else { stride };
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let off = i * step;
        let b = data
            .get(off..off + 16)
            .ok_or_else(|| Error("truncated vec4 accessor".into()))?;
        out.push([
            f32::from_le_bytes(b[0..4].try_into().unwrap()),
            f32::from_le_bytes(b[4..8].try_into().unwrap()),
            f32::from_le_bytes(b[8..12].try_into().unwrap()),
            f32::from_le_bytes(b[12..16].try_into().unwrap()),
        ]);
    }
    Ok(out)
}

fn read_index_accessor(
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    idx: usize,
) -> Result<Vec<u32>> {
    let (data, count, stride, comp) = accessor_slice(buffers, views, accessors, idx)?;
    let mut out = Vec::with_capacity(count);
    match comp {
        5121 => {
            let step = if stride == 0 { 1 } else { stride };
            for i in 0..count {
                out.push(
                    *data
                        .get(i * step)
                        .ok_or_else(|| Error("truncated u8 index".into()))?
                        as u32,
                );
            }
        }
        5123 => {
            let step = if stride == 0 { 2 } else { stride };
            for i in 0..count {
                let off = i * step;
                let b = data
                    .get(off..off + 2)
                    .ok_or_else(|| Error("truncated u16 index".into()))?;
                out.push(u16::from_le_bytes(b.try_into().unwrap()) as u32);
            }
        }
        5125 => {
            let step = if stride == 0 { 4 } else { stride };
            for i in 0..count {
                let off = i * step;
                let b = data
                    .get(off..off + 4)
                    .ok_or_else(|| Error("truncated u32 index".into()))?;
                out.push(u32::from_le_bytes(b.try_into().unwrap()));
            }
        }
        _ => return Err(Error(format!("unsupported index component type {comp}"))),
    }
    Ok(out)
}

fn read_f32_array3(v: &Value) -> Option<[f32; 3]> {
    let a = v.as_array()?;
    if a.len() < 3 {
        return None;
    }
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
    ])
}

fn read_f32_array4(v: &Value) -> Option<[f32; 4]> {
    let a = v.as_array()?;
    if a.len() < 4 {
        return None;
    }
    Some([
        a[0].as_f64()? as f32,
        a[1].as_f64()? as f32,
        a[2].as_f64()? as f32,
        a[3].as_f64()? as f32,
    ])
}

fn read_node_transform(node: &Value, scale_factor: f32) -> Transform {
    if let Some(m) = node["matrix"].as_array()
        && m.len() == 16
    {
        let cols: [f32; 16] = std::array::from_fn(|i| m[i].as_f64().unwrap_or(0.0) as f32);
        let mat = Mat4::from_cols_array(&cols);
        let (s, q, t) = mat.to_scale_rotation_translation();
        let (rz, ry, rx) = q.to_euler(glam::EulerRot::ZYX);
        return Transform {
            translation: (t * scale_factor).to_array(),
            rotation: [rx, ry, rz],
            scale: s.to_array(),
        };
    }
    let translation = read_f32_array3(&node["translation"]).unwrap_or([0.0, 0.0, 0.0]);
    let rotation = if let Some(q) = read_f32_array4(&node["rotation"]) {
        let quat = Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize();
        let (rz, ry, rx) = quat.to_euler(glam::EulerRot::ZYX);
        [rx, ry, rz]
    } else {
        [0.0, 0.0, 0.0]
    };
    let scale = read_f32_array3(&node["scale"]).unwrap_or([1.0, 1.0, 1.0]);
    Transform {
        translation: [
            translation[0] * scale_factor,
            translation[1] * scale_factor,
            translation[2] * scale_factor,
        ],
        rotation,
        scale,
    }
}

fn compute_vertex_normals(positions: &[[f32; 3]], indices: &[u32]) -> Vec<[f32; 3]> {
    let mut acc = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
            continue;
        }
        let p0 = Vec3::from_array(positions[i0]);
        let p1 = Vec3::from_array(positions[i1]);
        let p2 = Vec3::from_array(positions[i2]);
        let n = (p1 - p0).cross(p2 - p0);
        acc[i0] += n;
        acc[i1] += n;
        acc[i2] += n;
    }
    acc.into_iter()
        .map(|n| n.try_normalize().unwrap_or(Vec3::Y).to_array())
        .collect()
}

pub fn compute_vertex_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Vec<[f32; 4]> {
    let mut tan1 = vec![Vec3::ZERO; positions.len()];
    let mut tan2 = vec![Vec3::ZERO; positions.len()];
    for tri in indices.as_chunks::<3>().0 {
        let (i0, i1, i2) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
        if i0 >= positions.len() || i1 >= positions.len() || i2 >= positions.len() {
            continue;
        }
        let p0 = Vec3::from_array(positions[i0]);
        let p1 = Vec3::from_array(positions[i1]);
        let p2 = Vec3::from_array(positions[i2]);
        let uv0 = Vec2::from_array(*uvs.get(i0).unwrap_or(&[0.0, 0.0]));
        let uv1 = Vec2::from_array(*uvs.get(i1).unwrap_or(&[0.0, 0.0]));
        let uv2 = Vec2::from_array(*uvs.get(i2).unwrap_or(&[0.0, 0.0]));
        let e1 = p1 - p0;
        let e2 = p2 - p0;
        let duv1 = uv1 - uv0;
        let duv2 = uv2 - uv0;
        let det = duv1.x * duv2.y - duv2.x * duv1.y;
        if det.abs() < 1e-8 {
            continue;
        }
        let r = 1.0 / det;
        let sdir = (e1 * duv2.y - e2 * duv1.y) * r;
        let tdir = (e2 * duv1.x - e1 * duv2.x) * r;
        for i in [i0, i1, i2] {
            tan1[i] += sdir;
            tan2[i] += tdir;
        }
    }
    let mut out = Vec::with_capacity(positions.len());
    for i in 0..positions.len() {
        let n = Vec3::from_array(*normals.get(i).unwrap_or(&[0.0, 1.0, 0.0]))
            .try_normalize()
            .unwrap_or(Vec3::Y);
        let t = tan1[i];
        let ortho = (t - n * n.dot(t)).try_normalize().unwrap_or_else(|| {
            let up = if n.y.abs() < 0.99 { Vec3::Y } else { Vec3::X };
            up.cross(n).normalize()
        });
        let handed = if n.cross(t).dot(tan2[i]) < 0.0 {
            -1.0
        } else {
            1.0
        };
        out.push(Vec4::new(ortho.x, ortho.y, ortho.z, handed).to_array());
    }
    out
}

/// Built-in procedural cube, plane, and UV sphere meshes (with tangents and AABBs).
pub fn builtin_cube_mesh() -> MeshAsset {
    let faces: [([f32; 3], [[f32; 3]; 4]); 6] = [
        (
            [0., 0., 1.],
            [
                [-0.5, -0.5, 0.5],
                [0.5, -0.5, 0.5],
                [0.5, 0.5, 0.5],
                [-0.5, 0.5, 0.5],
            ],
        ),
        (
            [0., 0., -1.],
            [
                [0.5, -0.5, -0.5],
                [-0.5, -0.5, -0.5],
                [-0.5, 0.5, -0.5],
                [0.5, 0.5, -0.5],
            ],
        ),
        (
            [1., 0., 0.],
            [
                [0.5, -0.5, 0.5],
                [0.5, -0.5, -0.5],
                [0.5, 0.5, -0.5],
                [0.5, 0.5, 0.5],
            ],
        ),
        (
            [-1., 0., 0.],
            [
                [-0.5, -0.5, -0.5],
                [-0.5, -0.5, 0.5],
                [-0.5, 0.5, 0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0., 1., 0.],
            [
                [-0.5, 0.5, 0.5],
                [0.5, 0.5, 0.5],
                [0.5, 0.5, -0.5],
                [-0.5, 0.5, -0.5],
            ],
        ),
        (
            [0., -1., 0.],
            [
                [-0.5, -0.5, -0.5],
                [0.5, -0.5, -0.5],
                [0.5, -0.5, 0.5],
                [-0.5, -0.5, 0.5],
            ],
        ),
    ];
    build_quad_mesh(
        "cube",
        &faces,
        [-0.5; 3],
        [0.5; 3],
        Some(builtin_uids::default_material()),
    )
}

pub fn builtin_plane_mesh() -> MeshAsset {
    let faces = [(
        [0., 1., 0.],
        [
            [-0.5, 0., -0.5],
            [-0.5, 0., 0.5],
            [0.5, 0., 0.5],
            [0.5, 0., -0.5],
        ],
    )];
    build_quad_mesh(
        "plane",
        &faces,
        [-0.5, 0.0, -0.5],
        [0.5, 0.0, 0.5],
        Some(builtin_uids::default_material()),
    )
}

pub fn builtin_sphere_mesh(rings: u32, sectors: u32) -> MeshAsset {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let theta = v * std::f32::consts::PI;
        let (st, ct) = theta.sin_cos();
        for s in 0..=sectors {
            let u = s as f32 / sectors as f32;
            let phi = u * std::f32::consts::TAU;
            let (sp, cp) = phi.sin_cos();
            let n = [st * cp, ct, st * sp];
            positions.push([n[0] * 0.5, n[1] * 0.5, n[2] * 0.5]);
            normals.push(n);
            uvs.push([u, v]);
        }
    }
    let stride = sectors + 1;
    for r in 0..rings {
        for s in 0..sectors {
            let a = r * stride + s;
            let b = (r + 1) * stride + s;
            let c = b + 1;
            let d = a + 1;
            indices.extend_from_slice(&[a, d, b, d, c, b]);
        }
    }
    let tangents = compute_vertex_tangents(&positions, &normals, &uvs, &indices);
    let vertices = (0..positions.len())
        .map(|i| MeshVertex {
            color: [1.; 4],
            extra_uv: [0.; 4],
            position: positions[i],
            normal: normals[i],
            tangent: tangents[i],
            uv: uvs[i],
            lightmap_uv: [0.; 2],
        })
        .collect();
    MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
            slot_id: "main".into(),
            name: "sphere".into(),
            first_index: 0,
            index_count: indices.len() as u32,
            base_vertex: 0,
            default_material: Some(builtin_uids::default_material()),
            aabb_min: [-0.5; 3],
            aabb_max: [0.5; 3],
        }],
        aabb_min: [-0.5; 3],
        aabb_max: [0.5; 3],
    }
}

fn build_quad_mesh(
    name: &str,
    faces: &[([f32; 3], [[f32; 3]; 4])],
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
    default_material: Option<AssetUid>,
) -> MeshAsset {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    let mut indices = Vec::new();
    let uv = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
    for (fi, (n, corners)) in faces.iter().enumerate() {
        for (p, t) in corners.iter().zip(uv) {
            positions.push(*p);
            normals.push(*n);
            uvs.push(t);
        }
        let base = fi as u32 * 4;
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let tangents = compute_vertex_tangents(&positions, &normals, &uvs, &indices);
    let vertices = (0..positions.len())
        .map(|i| MeshVertex {
            color: [1.; 4],
            extra_uv: [0.; 4],
            position: positions[i],
            normal: normals[i],
            tangent: tangents[i],
            uv: uvs[i],
            lightmap_uv: [0.; 2],
        })
        .collect();
    MeshAsset {
        hybrid: None,
        binding: None,
        morph_targets: None,
        vertices,
        indices: indices.clone(),
        submeshes: vec![SubMesh {
            slot_id: "main".into(),
            name: name.into(),
            first_index: 0,
            index_count: indices.len() as u32,
            base_vertex: 0,
            default_material,
            aabb_min,
            aabb_max,
        }],
        aabb_min,
        aabb_max,
    }
}

/// Helper to build a valid GLB binary with multiple meshes, materials, and a TRS spin animation
/// (used for deterministic unit tests and generating `examples/small-scene/` models).
pub fn build_sample_glb(
    meshes: &[(&str, &MeshAsset, Option<usize>)],
    materials: &[(&str, [f32; 4], f32, f32)],
    spin_node_index: Option<usize>,
) -> Vec<u8> {
    let mut bin = Vec::<u8>::new();
    let mut views = Vec::<Value>::new();
    let mut accessors = Vec::<Value>::new();

    let push_bytes = |bin: &mut Vec<u8>, views: &mut Vec<Value>, data: &[u8]| -> usize {
        while !bin.len().is_multiple_of(4) {
            bin.push(0);
        }
        let offset = bin.len();
        bin.extend_from_slice(data);
        let idx = views.len();
        views.push(serde_json::json!({
            "buffer": 0,
            "byteOffset": offset,
            "byteLength": data.len()
        }));
        idx
    };

    let mut mesh_json = Vec::new();
    let mut node_json = Vec::new();
    for (mi, (name, mesh, mat_idx)) in meshes.iter().enumerate() {
        let mut pos_bytes = Vec::new();
        let mut norm_bytes = Vec::new();
        let mut uv_bytes = Vec::new();
        for v in &mesh.vertices {
            for f in v.position {
                pos_bytes.extend_from_slice(&f.to_le_bytes());
            }
            for f in v.normal {
                norm_bytes.extend_from_slice(&f.to_le_bytes());
            }
            for f in v.uv {
                uv_bytes.extend_from_slice(&f.to_le_bytes());
            }
        }
        let pos_bv = push_bytes(&mut bin, &mut views, &pos_bytes);
        let norm_bv = push_bytes(&mut bin, &mut views, &norm_bytes);
        let uv_bv = push_bytes(&mut bin, &mut views, &uv_bytes);

        let pos_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": pos_bv,
            "componentType": 5126,
            "count": mesh.vertices.len(),
            "type": "VEC3",
            "min": mesh.aabb_min,
            "max": mesh.aabb_max
        }));
        let norm_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": norm_bv,
            "componentType": 5126,
            "count": mesh.vertices.len(),
            "type": "VEC3"
        }));
        let uv_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": uv_bv,
            "componentType": 5126,
            "count": mesh.vertices.len(),
            "type": "VEC2"
        }));

        let mut prims = Vec::new();
        for sub in &mesh.submeshes {
            let mut idx_bytes = Vec::new();
            let start = sub.first_index as usize;
            let end = start + sub.index_count as usize;
            for &idx in &mesh.indices[start..end] {
                idx_bytes.extend_from_slice(&idx.to_le_bytes());
            }
            let idx_bv = push_bytes(&mut bin, &mut views, &idx_bytes);
            let idx_acc = accessors.len();
            accessors.push(serde_json::json!({
                "bufferView": idx_bv,
                "componentType": 5125,
                "count": sub.index_count,
                "type": "SCALAR"
            }));
            let mut p = serde_json::json!({
                "attributes": { "POSITION": pos_acc, "NORMAL": norm_acc, "TEXCOORD_0": uv_acc },
                "indices": idx_acc
            });
            if let Some(m) = mat_idx {
                p["material"] = serde_json::json!(m);
            }
            prims.push(p);
        }
        mesh_json.push(serde_json::json!({
            "name": name,
            "primitives": prims
        }));
        node_json.push(serde_json::json!({
            "name": name,
            "mesh": mi
        }));
    }

    let mat_json: Vec<Value> = materials
        .iter()
        .map(|(name, color, metallic, roughness)| {
            serde_json::json!({
                "name": name,
                "pbrMetallicRoughness": {
                    "baseColorFactor": color,
                    "metallicFactor": metallic,
                    "roughnessFactor": roughness
                }
            })
        })
        .collect();

    let mut animations_json = Vec::new();
    if let Some(target_node) = spin_node_index {
        let times: [f32; 5] = [0.0, 1.5, 3.0, 4.5, 6.0];
        let quats: [[f32; 4]; 5] = std::array::from_fn(|i| {
            let angle = (i as f32) * std::f32::consts::FRAC_PI_2;
            Quat::from_rotation_y(angle).to_array()
        });
        let t_bytes: Vec<u8> = times.iter().flat_map(|v| v.to_le_bytes()).collect();
        let q_bytes: Vec<u8> = quats
            .iter()
            .flat_map(|q| q.iter().flat_map(|v| v.to_le_bytes()))
            .collect();
        let t_bv = push_bytes(&mut bin, &mut views, &t_bytes);
        let q_bv = push_bytes(&mut bin, &mut views, &q_bytes);
        let t_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": t_bv,
            "componentType": 5126,
            "count": 5,
            "type": "SCALAR",
            "min": [0.0],
            "max": [6.0]
        }));
        let q_acc = accessors.len();
        accessors.push(serde_json::json!({
            "bufferView": q_bv,
            "componentType": 5126,
            "count": 5,
            "type": "VEC4"
        }));
        animations_json.push(serde_json::json!({
            "name": "turntable",
            "samplers": [{ "input": t_acc, "output": q_acc, "interpolation": "LINEAR" }],
            "channels": [{ "sampler": 0, "target": { "node": target_node, "path": "rotation" } }]
        }));
    }

    while !bin.len().is_multiple_of(4) {
        bin.push(0);
    }

    let mut root = serde_json::json!({
        "asset": { "version": "2.0", "generator": "FalxEngine" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": views,
        "accessors": accessors,
        "meshes": mesh_json,
        "nodes": node_json,
        "materials": mat_json
    });
    if !animations_json.is_empty() {
        root["animations"] = Value::Array(animations_json);
    }
    let mut json_bytes = serde_json::to_vec(&root).unwrap();
    while !json_bytes.len().is_multiple_of(4) {
        json_bytes.push(b' ');
    }

    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut glb = Vec::with_capacity(total_len);
    glb.extend_from_slice(b"glTF");
    glb.extend_from_slice(&2_u32.to_le_bytes());
    glb.extend_from_slice(&(total_len as u32).to_le_bytes());
    glb.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x4E4F_534A_u32.to_le_bytes());
    glb.extend_from_slice(&json_bytes);
    glb.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    glb.extend_from_slice(&0x004E_4942_u32.to_le_bytes());
    glb.extend_from_slice(&bin);
    glb
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tower_named_model_and_scene_toml_roundtrip() {
        use crate::project::SceneToml;
        use falx_runtime::scene::components::{MeshDefinition, MeshRendererSpec};
        let uid = |s: &str| AssetUid::deterministic("tower", s);
        let geometry = ["G0", "G1", "G2", "G3"].map(uid);
        let g1 = geometry[1];
        let model_id = uid("tower");
        let source = format!(
            r#"
format="falx.ecs"
version=2
kind="scene"
name="Tower"
uid="{}"
next_id=43
[[entities]]
id=42
[entities.components]
"falx.name"={{value="Tower"}}
"falx.transform"={{}}
"falx.hierarchy"={{order=0}}
"falx.mesh_renderer"={{mesh="{model_id}"}}
"#,
            uid("scene")
        );
        let mut scene = SceneToml::parse("tower.scene.toml", source.as_bytes()).unwrap();
        let mut infos = BTreeMap::new();
        for (id, slots) in geometry.into_iter().zip(["10 20 10", "20 10", "10", "10"]) {
            let mut mesh = builtin_plane_mesh();
            let range = mesh.submeshes[0].clone();
            mesh.submeshes = slots
                .split_whitespace()
                .map(|slot| SubMesh {
                    slot_id: slot.into(),
                    default_material: Some(uid(if slot == "10" {
                        "stone"
                    } else if id == g1 {
                        "frost"
                    } else {
                        "glass"
                    })),
                    ..range.clone()
                })
                .collect();
            infos.insert(id, mesh.geometry_info());
        }
        let lod = serde_json::from_value(json!({
            "lod_range":300, "levels":[{"threshold":30},{"threshold":80},{"threshold":160},{"threshold":300}]
        })).unwrap();
        let model = MeshDefinition::from_geometries(
            "tower.scene.toml",
            42,
            model_id,
            &geometry,
            Some(&lod),
            |id| infos.get(&id),
        )
        .unwrap();
        let mut renderer = scene.entities[0].require::<MeshRendererSpec>().unwrap();
        renderer.set_material("10", None, Some(uid("red")));
        scene.entities[0].put(renderer.clone());
        let saved = scene.to_toml_bytes().unwrap();
        let reopened = SceneToml::parse("new.scene.toml", &saved).unwrap();
        assert_eq!(reopened.to_toml_bytes().unwrap(), saved);
        let current = reopened.entities[0].require::<MeshRendererSpec>().unwrap();
        let bytes = crate::mesh_source::encode_model(&model).unwrap();
        let loaded =
            crate::mesh_source::parse_model(&crate::mesh_source::model_path(model_id), &bytes)
                .unwrap();
        assert_eq!(loaded, model);
        assert_eq!(current, renderer);
        for i in 0..4 {
            assert_eq!(
                loaded.resolve(i, &current, &[]).unwrap(),
                model.resolve(i, &renderer, &[]).unwrap()
            );
        }
    }

    #[test]
    fn tower_reimport_preserves_explicit_slots() {
        let glb = build_sample_glb(&[("tower", &builtin_plane_mesh(), None)], &[], None);
        let (mut doc, bin) = parse_glb(&glb).unwrap();
        doc["buffers"][0]["uri"] = json!("tower.bin");
        let mut stone = doc["meshes"][0]["primitives"][0].clone();
        stone["extras"] = json!({"falx_slot":10});
        let mut glass = stone.clone();
        glass["extras"]["falx_slot"] = json!("20");
        let read = |value: &Value| {
            import_gltf(
                "tower.gltf",
                &serde_json::to_vec(value).unwrap(),
                1.,
                false,
                &|_| bin.clone(),
            )
        };
        for (prims, expected) in [
            (json!([stone, glass, stone]), vec!["10", "20", "10"]),
            (json!([glass, stone]), vec!["20", "10"]),
            (json!([stone]), vec!["10"]),
        ] {
            doc["meshes"][0]["primitives"] = prims;
            let src = read(&doc).unwrap();
            let mesh = MeshAsset::decode(&src.meshes[0].mesh.encode().unwrap()).unwrap();
            assert_eq!(
                mesh.submeshes
                    .iter()
                    .map(|s| s.slot_id.as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        doc["meshes"][0]["primitives"][0]["extras"]["falx_slot"] = json!(-1);
        assert!(read(&doc).unwrap_err().0.contains("falx_slot"));
    }

    #[test]
    fn preview_spheres_have_outward_winding_for_single_sided_materials() {
        for mesh in [
            builtin_sphere_mesh(24, 32),
            falx_runtime::scene::assets::fallback_sphere_mesh(),
        ] {
            for face in mesh.indices.chunks_exact(3) {
                let [a, b, c] = [face[0], face[1], face[2]]
                    .map(|i| Vec3::from_array(mesh.vertices[i as usize].position));
                let n = (b - a).cross(c - a);
                if n.length_squared() > 1e-12 {
                    assert!(n.dot(a) > 0., "preview sphere faces inward");
                }
            }
        }
    }

    #[test]
    fn gltf_material_features_survive_cook_and_extraction() {
        use falx_runtime::fileloader::material_v2::{MaterialRenderState, ResolvedMaterialV2};
        let doc = json!({"materials":[
            {"extensions":{"KHR_materials_unlit":{}}},
            {"emissiveFactor":[1,0.5,0.25],"extensions":{
                "KHR_materials_emissive_strength":{"emissiveStrength":18},
                "KHR_materials_specular":{"specularFactor":0.66},
                "KHR_materials_clearcoat":{"clearcoatFactor":0.4},
                "KHR_materials_ior":{"ior":1.7},
                "KHR_materials_volume":{"thicknessFactor":0.25},
                "KHR_materials_transmission":{"transmissionFactor":0.8}
            }}
        ]});
        let src =
            import_gltf("test.gltf", doc.to_string().as_bytes(), 1., true, &|_| None).unwrap();
        let saved = src
            .materials
            .iter()
            .map(|entry| {
                let m = entry.resolve(|_| None);
                assert_eq!(ResolvedMaterialV2::decode(&m.encode().unwrap()).unwrap(), m);
                let file = entry.resolve_v2_toml(builtin_uids::default_material(), |_| None);
                let bytes = file.to_toml_bytes().unwrap();
                let parsed = crate::material_v2::MaterialTomlV2::parse("test.material.toml", &bytes)
                    .unwrap();
                let asset = parsed.to_asset();
                let roundtrip = ResolvedMaterialV2::resolve_chain(
                    builtin_uids::default_material(),
                    MaterialRenderState::default(),
                    |_| Ok(&asset),
                )
                .unwrap();
                assert_eq!(roundtrip, m);
                String::from_utf8(bytes).unwrap()
            })
            .collect::<Vec<_>>();
        assert!(saved[0].contains(&builtin_uids::unlit_shader().to_canonical()));
        assert!(saved[1].contains("emissive_strength"));
        assert!(saved[1].contains("specular_color"));
        assert!(saved[1].contains("ior"));
        assert!(saved[1].contains("optics_params"));
        assert!(saved[1].contains("transmission"));
        assert!(saved[1].contains("coat_weight"));
    }

    #[test]
    fn all_material_maps_resolve_by_image_and_keep_independent_uvs() {
        use falx_runtime::fileloader::{
            cooked::{FilterMode, WrapMode},
            material_v2::{MaterialBlendMode, MaterialRenderState, ParamValue, ResolvedMaterialV2},
        };
        let map = |i: usize| {
            json!({
                "index": i, "texCoord": 1,
                "extensions": {"KHR_texture_transform": {
                    "texCoord": i % 4, "rotation": i, "offset": [0.1,0.2], "scale": [2,3]
                }}
            })
        };
        let doc = json!({
            "images": (0..18).map(|_|json!({"uri":"image.png"})).collect::<Vec<_>>(),
            "samplers": [{"wrapS":33071, "wrapT":33648, "magFilter":9728,"minFilter":9986}],
            "textures": (0..18).map(|i|json!({"source":17-i,"sampler":0})).collect::<Vec<_>>(),
            "materials": [{
                "pbrMetallicRoughness":{"baseColorTexture":map(0),"metallicRoughnessTexture":map(2)},
                "normalTexture":map(1),"occlusionTexture":map(3),"emissiveTexture":map(4),
                "alphaMode":"MASK","alphaCutoff":1.2,
                "extensions":{
                    "KHR_materials_clearcoat":{"clearcoatTexture":map(5),"clearcoatRoughnessTexture":map(6),"clearcoatNormalTexture":map(7)},
                    "KHR_materials_specular":{"specularTexture":map(8),"specularColorTexture":map(9)},
                    "KHR_materials_sheen":{"sheenColorTexture":map(10),"sheenRoughnessTexture":map(11)},
                    "KHR_materials_transmission":{"transmissionTexture":map(12)},
                    "KHR_materials_volume":{"thicknessTexture":map(13)},
                    "KHR_materials_iridescence":{"iridescenceTexture":map(14),"iridescenceThicknessTexture":map(15)},
                    "KHR_materials_anisotropy":{"anisotropyTexture":map(16)},
                    "KHR_materials_retroreflection":{"retroreflectionTexture":map(17)}
                }
            }]
        });
        let mut doc = doc;
        doc["materials"][0]["normalTexture"]["scale"] = json!(-0.5);
        let src = import_gltf("test.gltf", doc.to_string().as_bytes(), 1., true, &|_| {
            Some(vec![1])
        })
        .unwrap();
        let uid = |i: usize| AssetUid::deterministic("test", &format!("texture_{i}"));
        let m = src.materials[0].resolve(|i| Some(uid(i)));
        assert_eq!(m.params.get("normal_scale"), Some(&ParamValue::F32(-0.5)));
        assert_eq!(m.params.get("alpha_cutoff"), Some(&ParamValue::F32(1.2)));
        assert_eq!(m.render_state.blend, MaterialBlendMode::Mask);
        assert_eq!(m.params.get("uv_transform"), Some(&ParamValue::Vec4([2.0, 3.0, 0.1, 0.2])));
        assert_eq!(m.textures.len(), 18);
        assert_eq!(m.dependencies().len(), 18, "18 textures");
        assert_eq!(m.textures.get("base_color_map"), Some(&Some(uid(17))));
        assert_eq!(m.textures.get("normal_map"), Some(&Some(uid(16))));
        assert_eq!(m.textures.get("metallic_roughness_map"), Some(&Some(uid(15))));
        assert_eq!(m.textures.get("occlusion_map"), Some(&Some(uid(14))));
        assert_eq!(m.textures.get("emissive_map"), Some(&Some(uid(13))));
        let sampler = m.samplers.get("base_color_map_sampler").unwrap();
        assert_eq!(sampler.wrap_u, WrapMode::ClampToEdge);
        assert_eq!(sampler.wrap_v, WrapMode::MirrorRepeat);
        assert_eq!(sampler.mag_filter, FilterMode::Nearest);
        assert_eq!(sampler.min_filter, FilterMode::Nearest);
        assert_eq!(ResolvedMaterialV2::decode(&m.encode().unwrap()).unwrap(), m);
        let file = src.materials[0].resolve_v2_toml(builtin_uids::default_material(), |i| Some(uid(i)));
        assert_eq!(file.referenced_uids().len(), 19);
        let saved = file.to_toml_bytes().unwrap();
        let parsed = crate::material_v2::MaterialTomlV2::parse("test.material.toml", &saved).unwrap();
        let asset = parsed.to_asset();
        let roundtrip = ResolvedMaterialV2::resolve_chain(
            builtin_uids::default_material(),
            MaterialRenderState::default(),
            |_| Ok(&asset),
        )
        .unwrap();
        assert_eq!(roundtrip, m);
    }

    #[test]
    fn skin_summary_follows_joint_order_and_mesh_bindings() {
        let doc = json!({
            "nodes": [{"name":"Hip"}, {"name":"Leg"}, {"mesh":0,"skin":0}],
            "skins": [{"name":"Rig","joints":[1,0],"inverseBindMatrices":3}],
            "meshes": [{"name":"Body","primitives":[
                {"attributes":{"JOINTS_0":0,"WEIGHTS_0":1}},
                {"attributes":{"POSITION":2}}
            ]}]
        });
        let nodes: Vec<_> = doc["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| ImportedGltfNode {
                name: n["name"].as_str().unwrap_or_default().into(),
                parent: None,
                transform: Transform::default(),
                mesh_index: n["mesh"].as_u64().map(|v| v as usize),
            })
            .collect();
        let skins = skin_info(&doc, &nodes).unwrap();
        assert_eq!(skins[0].joints, ["Leg", "Hip"]);
        assert_eq!(skins[0].meshes, ["Body"]);
        assert_eq!(skins[0].weighted_primitives, 1);
        assert!(skins[0].inverse_bind_matrices);
        assert!(skin_info(&doc, &nodes[..1]).is_err());
    }

    #[test]
    fn normalized_uv_offsets_stride_and_bounds() {
        let buffers = [vec![99, 0, 255, 99, 99, 128, 64]];
        let views = [json!({"buffer":0,"byteLength":7,"byteStride":4})];
        let mut acc = [
            json!({"bufferView":0,"byteOffset":1,"type":"VEC2","count":2,
                             "componentType":5121,"normalized":true}),
        ];
        let uv = read_vec2_accessor(&buffers, &views, &acc, 0).unwrap();
        assert_eq!(uv, [[0., 1.], [128. / 255., 64. / 255.]]);
        acc[0]["componentType"] = json!(5123);
        assert!(read_vec2_accessor(&buffers, &views, &acc, 0).is_err());
        let buffers = [vec![0, 0, 0, 255, 255, 0, 128, 1, 0]];
        let views = [json!({"buffer":0,"byteLength":9})];
        let uv = read_vec2_accessor(&buffers, &views, &acc, 0).unwrap();
        assert_eq!(uv, [[0., 1.], [32768. / 65535., 1. / 65535.]]);
        acc[0]["normalized"] = json!(false);
        assert!(read_vec2_accessor(&buffers, &views, &acc, 0).is_err());
    }
}

#[test]
fn pioneer_rig() {
    let Ok(path) = std::env::var("FALX_PIONEER") else {
        return;
    };
    let data = std::fs::read(path).unwrap();
    let model = import_gltf("Pioneer.glb", &data, 1., true, &|_| None).unwrap();
    assert_eq!(model.info.animations.len(), 187);
    assert_eq!(
        model
            .info
            .animations
            .iter()
            .filter(|c| c.name.to_lowercase().contains("walk"))
            .count(),
        64
    );
    assert_eq!(model.meshes.len(), 4);
    assert_eq!(model.animation_names.len(), 187);
    assert_eq!(CURVES.with(|v| v.get()), 0);
    let mesh = &model.meshes[0].mesh;
    let decoded = MeshAsset::decode(&mesh.encode().unwrap()).unwrap();
    let binding = decoded.binding.as_ref().unwrap();
    let rig = &binding.rig;
    assert_eq!(rig.diagnostic, None);
    assert_eq!(rig.motion_root(), Some(49));
    assert_eq!(rig.skins[0].joints.len(), 50);
    assert_eq!(binding.weights.len(), mesh.vertices.len());
    for (name, dist) in [("Walk_F", 0.), ("RM_Walk_F", 1.399)] {
        let id = model
            .info
            .animations
            .iter()
            .position(|c| c.name == name)
            .unwrap();
        let clip = import_clip("Pioneer.glb", &data, 1., id, &|_| None).unwrap();
        assert_eq!(CURVES.with(|v| v.replace(0)), clip.tracks.len());
        let clip = AnimationClipAsset::decode(&clip.encode().unwrap()).unwrap();
        let pose = rig.sample(Some(&clip), clip.duration).unwrap();
        let start = rig.sample(Some(&clip), 0.).unwrap();
        assert!((pose.local[49].translation.z - start.local[49].translation.z - dist).abs() < 1e-4);
        assert_eq!(pose.palette(&rig.skins[0]).len(), 50);
        for (child, parent) in [(52, 38), (53, 33), (54, 53)] {
            assert_eq!(rig.nodes[child].parent, Some(parent));
        }
    }
}

fn bindings(
    json: &Value,
    source: &[ImportedGltfNode],
    meshes: &[ImportedGltfMesh],
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    scale: f32,
) -> Result<Vec<Binding>> {
    let id = |v: &Value| v.as_u64().map(|x| x as usize);
    let required = |v: &Value| id(v).ok_or_else(|| Error("missing skin index".into()));
    let nodes = source
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let t = n.transform;
            Node {
                name: n.name.clone(),
                parent: n.parent,
                mesh: n.mesh_index,
                skin: id(&json["nodes"][i]["skin"]),
                translation: t.translation,
                scale: t.scale,
                rotation: Quat::from_euler(
                    glam::EulerRot::XYZEx,
                    t.rotation[0],
                    t.rotation[1],
                    t.rotation[2],
                )
                .to_array(),
            }
        })
        .collect::<Vec<_>>();
    let roots = if let Some(scenes) = json["scenes"].as_array() {
        let scene = scenes
            .get(id(&json["scene"]).unwrap_or(0))
            .ok_or_else(|| Error("invalid scene".into()))?;
        scene["nodes"]
            .as_array()
            .into_iter()
            .flatten()
            .map(required)
            .collect::<Result<Vec<_>>>()?
    } else {
        nodes
            .iter()
            .enumerate()
            .filter_map(|(i, n)| n.parent.is_none().then_some(i))
            .collect()
    };
    let mut skins = vec![];
    for s in json["skins"].as_array().into_iter().flatten() {
        let joints = s["joints"]
            .as_array()
            .into_iter()
            .flatten()
            .map(required)
            .collect::<Result<Vec<_>>>()?;
        let mut inverse = vec![Mat4::IDENTITY.to_cols_array(); joints.len()];
        if let Some(idx) = id(&s["inverseBindMatrices"]) {
            let (data, count, stride, ty) = accessor_slice(buffers, views, accessors, idx)?;
            ensure(
                ty == 5126 && count >= joints.len() && accessors[idx]["type"] == "MAT4",
                "invalid inverse bind accessor",
            )?;
            for (i, m) in inverse.iter_mut().enumerate() {
                let bytes = data
                    .get(i * stride.max(64)..)
                    .and_then(|v| v.get(..64))
                    .ok_or_else(|| Error("missing inverse bind".into()))?;
                for (k, b) in bytes.chunks_exact(4).enumerate() {
                    m[k] = f32::from_le_bytes(b.try_into().unwrap());
                }
                for t in &mut m[12..15] {
                    *t *= scale;
                }
            }
        }
        skins.push(Skin {
            joints,
            inverse,
            skeleton: id(&s["skeleton"]),
        });
    }
    let rig = Rig {
        nodes,
        roots,
        skins,
        diagnostic: None,
    };
    rig.order()?;
    ensure(
        rig.nodes
            .iter()
            .all(|n| n.mesh.is_none_or(|i| i < meshes.len())),
        "invalid mesh reference",
    )?;
    let mut out = Vec::new();
    for (mi, m) in meshes.iter().enumerate() {
        let mut weights = vec![];
        let mut model = rig.clone();
        let read = |idx: usize, count: usize, joint: bool| -> Result<Vec<[f32; 4]>> {
            let (data, n, stride, ty) = accessor_slice(buffers, views, accessors, idx)?;
            let norm = accessors[idx]["normalized"].as_bool().unwrap_or(false);
            ensure(
                n == count
                    && accessors[idx]["type"] == "VEC4"
                    && match ty {
                        5121 | 5123 => norm != joint,
                        5126 => !joint && !norm,
                        _ => false,
                    },
                "invalid JOINTS or WEIGHTS accessor",
            )?;
            let width = match ty {
                5121 => 1,
                5123 => 2,
                _ => 4,
            };
            let mut rows = Vec::new();
            for i in 0..n {
                let row = data
                    .get(i * stride.max(width * 4)..)
                    .and_then(|d| d.get(..width * 4))
                    .ok_or_else(|| Error("truncated skin data".into()))?;
                let mut values = [0.; 4];
                for (dst, b) in values.iter_mut().zip(row.chunks_exact(width)) {
                    *dst = match width {
                        1 => b[0] as f32 / if norm { 255. } else { 1. },
                        2 => {
                            u16::from_le_bytes(b.try_into().unwrap()) as f32
                                / if norm { 65535. } else { 1. }
                        }
                        _ => f32::from_le_bytes(b.try_into().unwrap()),
                    };
                }
                rows.push(values);
            }
            Ok(rows)
        };
        if let Some(limit) = rig
            .nodes
            .iter()
            .filter(|n| n.mesh == Some(mi))
            .filter_map(|n| n.skin)
            .map(|i| rig.skins[i].joints.len())
            .min()
        {
            let result = (|| -> Result<()> {
                let primitives = json["meshes"][mi]["primitives"]
                    .as_array()
                    .ok_or_else(|| Error("missing primitives".into()))?;
                // glTF stores influences as consecutive groups of four. Pad primitives to a
                // common stride so one compute invocation can read all groups for its vertex.
                let groups = |p: &Value| {
                    p["attributes"].as_object().map_or(0, |a| {
                        a.keys().filter(|name| name.starts_with("JOINTS_")).count()
                    })
                };
                let stride = primitives.iter().map(groups).max().unwrap_or(0);
                ensure(
                    stride > 0
                        && m.mesh.vertices.len().saturating_mul(stride)
                            <= falx_runtime::fileloader::cooked::MAX_COOKED_ENTRY as usize / 32,
                    "missing or oversized skin data",
                )?;
                for p in primitives {
                    let a = &p["attributes"];
                    let count = required(&accessors[required(&a["POSITION"])?]["count"])?;
                    let start = weights.len();
                    weights.resize(
                        start + count * stride,
                        Weights {
                            joints: [0; 4],
                            weights: [0.; 4],
                        },
                    );
                    for set in 0..groups(p) {
                        let js = read(required(&a[format!("JOINTS_{set}")])?, count, true)?;
                        let ws = read(required(&a[format!("WEIGHTS_{set}")])?, count, false)?;
                        for (i, (j, w)) in js.into_iter().zip(ws).enumerate() {
                            ensure(
                                j.iter().all(|&id| (id as usize) < limit)
                                    && w.iter().all(|&x| x >= 0.),
                                "invalid joints or weights",
                            )?;
                            weights[start + i * stride + set] = Weights {
                                joints: j.map(|x| x as u32),
                                weights: w,
                            };
                        }
                    }
                    for row in weights[start..].chunks_exact_mut(stride) {
                        let sum = row.iter().flat_map(|w| w.weights).sum::<f32>();
                        ensure(sum.is_finite() && sum > 0., "invalid skin weight sum")?;
                        for w in row {
                            w.weights = w.weights.map(|x| x / sum);
                        }
                    }
                }
                ensure(
                    weights.len() == m.mesh.vertices.len() * stride,
                    "missing skin data",
                )
            })();
            if let Err(e) = result {
                model.diagnostic = Some(e.to_string());
                weights.clear();
            }
        }
        out.push(Binding {
            rig: model,
            weights,
        });
    }
    Ok(out)
}
