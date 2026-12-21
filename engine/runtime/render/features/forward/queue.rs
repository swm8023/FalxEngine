//! One scene walk per view for mesh variants, shadow casters, lens apertures, and PassTag prewarming.
//! Prewarm and RendererList preparation consume the same view-local decisions.
use super::*;
use crate::render::features::{
    DEPTH, OFFSCREEN, PbrShaders, SCENE_COLOR, ShaderIndex,
    tiles::{INDEX_LIMIT, LightingPath},
};
use crate::render::scene_draw::{PassTag, PersistentObjectStorage};
use crate::render::{Frame, TargetKind};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug)]
pub(crate) struct MaterialSummary {
    pub shader_uid: AssetUid,
    pub use_base_color_texture: bool,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub transmissive: bool,
}

#[derive(Default)]
pub(crate) struct ViewQueue {
    pub lighting: LightingPath,
    pub forward_only: HashSet<AssetUid>,
    pub layered: HashSet<AssetUid>,
    pub skinning: Vec<crate::render::skinning::Dispatch>,
    pub post: Option<post::Plan>,
    pub transmitting: bool,
    pub custom_vertices: bool,
    pub lenses: Vec<planar::optics::Lens>,
    pub casters: Vec<shadow::Caster>,
    pub meshes: Vec<Option<PreparedMesh>>,
    pub materials: HashMap<AssetUid, MaterialSummary>,
}

#[derive(Default)]
pub(crate) struct FrameQueue {
    pub views: Vec<ViewQueue>,
}

impl FrameQueue {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn collect(
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        shader_index: &ShaderIndex,
        cache: &mut GpuResourceCache,
        frame: &Frame,
        present_format: Option<gfx::Format>,
        full: bool,
        preferred: LightingPath,
        storages: &HashMap<u64, PersistentObjectStorage>,
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<Self> {
        let mut features = Self::default();
        cache.skinning.begin();
        if let Some(k) = shader_index.skybox() {
            keys.insert(k);
        }
        if let Some(k) = shader_index.shadow(false, false) {
            keys.insert(k);
        }
        if let Some(k) = shader_index.shadow(true, false) {
            keys.insert(k);
        }

        let tiled = full
            && preferred.tiled()
            && shader_index.has_builtin("build_light_tiles")
            && shader_index.has_builtin("velocity_opaque")
            && shader_index.has_builtin("velocity_mask")
            && device.supports_texture(
                DEPTH,
                gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
            );
        let caps = device.capabilities();
        let can_defer = tiled
            && preferred.deferred()
            && caps.max_color_attachments >= 4
            && caps.max_color_attachment_bytes_per_sample >= 32
            && shader_index.has_builtin("tiled_lighting")
            && shader_index.has_builtin("deferred");
        let can_layer = can_defer
            && caps.max_color_attachments >= 6
            && caps.max_color_attachment_bytes_per_sample >= 48
            && caps.max_sampled_textures_per_shader_stage >= 18
            && shader_index.has_builtin("tiled_lighting_layered")
            && shader_index.has_deferred(AlphaMode::Opaque, true)
            && (!shader_index.has_deferred(AlphaMode::Mask, false)
                || shader_index.has_deferred(AlphaMode::Mask, true));

        for pass in &frame.pbr_passes {
            let mut view = ViewQueue {
                lighting: if can_defer {
                    preferred
                } else if tiled {
                    LightingPath::TiledForward
                } else {
                    LightingPath::Forward
                },
                ..Default::default()
            };
            // Persistent slots can outlive invisible objects. Reserve a conservative
            // bound for the ordinary object key and its per-receiver submesh keys.
            let mut has_deferred = false;
            let storage = storages.get(&pass.view_key);
            let mut slot_bound = storage.map_or(0, |s| s.allocated_slot_count());
            let format = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            if !full || !pass.post_process.enabled() {
                keys.insert(shader_index.tone_map(format)?);
            }
            let pre_tag = if full && (pass.post_process.enabled() || tiled) {
                let mut plan =
                    post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height]);
                if tiled {
                    plan.geometry = Some("velocity");
                }
                plan.warm(shader_index, format, keys)?;
                let tag = plan.geometry.map(|role| {
                    if role == "velocity" {
                        PassTag::Velocity
                    } else {
                        PassTag::PreDepth
                    }
                });
                view.post = Some(plan);
                tag
            } else {
                None
            };
            let mirrors = full
                && pass
                    .objects
                    .iter()
                    .any(|obj| obj.reflection_plane.is_some());
            keys.insert(shader_index.forward(
                builtin_uids::lit_shader(),
                false,
                AlphaMode::Opaque,
                false,
                false,
            )?);
            let mut meshes = Vec::with_capacity(pass.objects.len());
            for (obj_idx, obj) in pass.objects.iter().enumerate() {
                let Some(mesh) = cache
                    .try_shared_mesh(device, &pass.assets, obj.mesh)?
                    .cloned()
                else {
                    meshes.push(None);
                    continue;
                };
                let mut static_vertices = obj.skin.is_none();
                let mut standard_vertices = true;
                let mesh = if let Some(pose) = &obj.skin {
                    let (geometry, job) = cache.skinning.prepare(
                        device,
                        shaders,
                        (pass.view_key, obj.object_key),
                        obj.mesh.uid,
                        &mesh,
                        pose,
                    )?;
                    view.skinning.push(job);
                    geometry
                } else {
                    mesh
                };
                for (i, sub) in mesh.submeshes.iter().enumerate() {
                    let mat_uid = obj
                        .materials
                        .get(i)
                        .and_then(|o| *o)
                        .map(|h| h.uid)
                        .or(sub.default_material)
                        .unwrap_or_else(builtin_uids::default_material);
                    let mat = cache.material(device, &pass.assets, mat_uid)?;
                    let summary = MaterialSummary {
                        shader_uid: mat.shader_uid,
                        use_base_color_texture: mat.use_base_color_texture,
                        alpha_mode: mat.alpha_mode,
                        double_sided: mat.double_sided,
                        transmissive: mat.transmissive,
                    };
                    let is_builtin_lit = summary.shader_uid == builtin_uids::lit_shader();
                    if view.lighting.deferred()
                        && (obj.reflection_plane.is_some() || summary.transmissive)
                    {
                        slot_bound = slot_bound.saturating_add(1);
                    }
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        view.materials.entry(mat_uid)
                    {
                        entry.insert(summary);
                        if matches!(summary.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask) {
                            if !is_builtin_lit
                                && !pre_tag.is_some_and(|tag| {
                                    let role = if tag == PassTag::Velocity {
                                        "velocity"
                                    } else {
                                        "pre_depth"
                                    };
                                    shader_index.has_custom_pass(summary.shader_uid, role)
                                })
                            {
                                view.custom_vertices = true;
                            }
                            if view.lighting.deferred() {
                                // Keep unsupported BRDFs out of the common GBuffer without
                                // downgrading the rest of a mixed scene.
                                if !is_builtin_lit
                                    || summary.transmissive
                                    || (mat.storage_slot as usize) >= INDEX_LIMIT
                                    || !shader_index.has_deferred(summary.alpha_mode, false)
                                    || mat.layered_gbuffer && !can_layer
                                {
                                    view.forward_only.insert(mat_uid);
                                } else {
                                    has_deferred = true;
                                    if mat.layered_gbuffer {
                                        view.layered.insert(mat_uid);
                                    }
                                }
                            }
                        }
                    }
                    static_vertices &= is_builtin_lit;
                    standard_vertices &= is_builtin_lit
                        || shader_index.has_custom_pass(summary.shader_uid, "velocity");

                    if obj.cast_shadow
                        && !matches!(summary.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                    {
                        let mask = (summary.alpha_mode == AlphaMode::Mask).then(|| {
                            (
                                mat_uid,
                                mat.version,
                                mat.base_color_tex
                                    .and_then(|id| pass.assets.texture_version(id)),
                            )
                        });
                        view.casters.push(shadow::Caster {
                            model: obj.model,
                            mesh: obj.mesh.uid,
                            version: mesh.version,
                            skin: obj.skin.clone(),
                            submesh: i,
                            both: summary.double_sided,
                            mask,
                        });
                    }
                    if summary.transmissive
                        && (full
                            || pass
                                .assets
                                .get_material_by_uid(mat_uid)
                                .is_some_and(|(_, m)| {
                                    m.pbr.as_ref().is_some_and(|p| p.transmission > 0.)
                                }))
                    {
                        if let Some((_, source)) = pass.assets.get_material_by_uid(mat_uid)
                            && let Some(glass) = source.transmission
                            && glass.lens_radius > 0.
                            && is_builtin_lit
                        {
                            view.lenses.push(planar::optics::Lens {
                                object_index: obj_idx as u32,
                                slot: (obj.object_key, i),
                                model: obj.model,
                                min: sub.aabb_min,
                                max: sub.aabb_max,
                                glass,
                            });
                        }
                        view.transmitting = true;
                        keys.insert(shader_index.opaque_snapshot()?);
                    }

                    if obj.cast_shadow
                        && !matches!(summary.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                        && let Some(sk) = shader_index.resolve_pass(
                            summary.shader_uid,
                            PassTag::ShadowDepth,
                            summary.use_base_color_texture,
                            summary.alpha_mode,
                            summary.double_sided,
                            false,
                            None,
                            None,
                            false,
                        )?
                    {
                        keys.insert(sk);
                    }
                }
                let cached_bounds = obj.bounds_valid.then_some((
                    Vec3::from_array(obj.world_center),
                    Vec3::from_array(obj.world_extent),
                ));
                meshes.push(Some(PreparedMesh::new(
                    mesh,
                    obj.model,
                    cached_bounds,
                    static_vertices,
                    standard_vertices,
                )));
            }
            if view.custom_vertices {
                view.lighting = LightingPath::Forward;
                if !pass.post_process.enabled() {
                    view.post = None;
                }
            } else if view.lighting.deferred() {
                // Avoid rescan on small scenes and avoid double-counting persistent
                // slots on large ones. Reclaimed slots make this bound conservative.
                if slot_bound.saturating_add(pass.objects.len()) > INDEX_LIMIT {
                    slot_bound = slot_bound.saturating_add(
                        pass.objects
                            .iter()
                            .filter(|obj| {
                                storage.is_none_or(|s| s.slot_of((obj.object_key, None)).is_none())
                            })
                            .count(),
                    );
                }
                if !has_deferred || slot_bound > INDEX_LIMIT {
                    view.lighting = LightingPath::TiledForward;
                } else {
                    keys.insert(shader_index.post_key("tiled_lighting", SCENE_COLOR, false)?);
                    if !view.layered.is_empty() {
                        keys.insert(shader_index.post_key(
                            "tiled_lighting_layered",
                            SCENE_COLOR,
                            false,
                        )?);
                    }
                }
            }
            // Select the opaque path after checking the entire view. Prewarm once
            // per material rather than per instance and skip unused Forward PSOs.
            let captures = full && (mirrors || !view.lenses.is_empty());
            let need_forward = view.lighting != LightingPath::Deferred
                || shader_index.planar_depth_key().is_none() && captures
                || pass
                    .objects
                    .iter()
                    .filter(|obj| obj.reflection_plane.is_some())
                    .take(tiles::MAX_MIRRORS + 1)
                    .count()
                    > tiles::MAX_MIRRORS;
            for (uid, mat) in &view.materials {
                let opaque = matches!(mat.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask);
                let mut warm = |tag, reuse| -> Result<()> {
                    if let Some(key) = shader_index.resolve_pass(
                        mat.shader_uid,
                        tag,
                        mat.use_base_color_texture,
                        mat.alpha_mode,
                        mat.double_sided,
                        reuse,
                        None,
                        None,
                        false,
                    )? {
                        keys.insert(key);
                    }
                    Ok(())
                };
                if !opaque {
                    warm(PassTag::Forward, false)?;
                    continue;
                }
                if let Some(tag) = pre_tag {
                    warm(tag, false)?;
                }
                let forward_only = view.forward_only.contains(uid);
                if view.lighting.deferred() && !forward_only {
                    warm(PassTag::Deferred { layered: false }, true)?;
                    if !view.layered.is_empty() {
                        warm(PassTag::Deferred { layered: true }, true)?;
                    }
                }
                if need_forward || forward_only {
                    if !view.lighting.tiled() {
                        warm(PassTag::Forward, false)?;
                    }
                    if full
                        && (pre_tag.is_some() || mirrors)
                        && (!view.custom_vertices || mat.shader_uid == builtin_uids::lit_shader())
                    {
                        warm(PassTag::Forward, true)?;
                    }
                }
            }
            if captures {
                let planar_depth = shader_index.planar_depth_key().filter(|_| {
                    !view.custom_vertices
                        && (pass.post_process.enabled() || mirrors || view.lighting.tiled())
                });
                if let Some(key) = planar_depth {
                    keys.insert(key);
                }
                for summary in view.materials.values() {
                    if planar_depth.is_some()
                        && !matches!(summary.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                        && let Some(clip) = shader_index.resolve_pass(
                            summary.shader_uid,
                            PassTag::PlanarDepth,
                            summary.use_base_color_texture,
                            summary.alpha_mode,
                            summary.double_sided,
                            false,
                            None,
                            None,
                            false,
                        )?
                    {
                        keys.insert(clip);
                        // Without post-processing a lens may outlive all visible mirrors
                        // after culling. Only that case also needs the Forward fallback.
                        if pass.post_process.enabled()
                            || view.lighting.tiled()
                            || view.lenses.is_empty()
                        {
                            continue;
                        }
                    }
                    // Transparent captures and captures without a prepass clip in Forward.
                    if let Some(planar_fwd) = shader_index.resolve_pass(
                        summary.shader_uid,
                        PassTag::Forward,
                        summary.use_base_color_texture,
                        summary.alpha_mode,
                        summary.double_sided,
                        false,
                        None,
                        None,
                        true,
                    )? {
                        keys.insert(planar_fwd);
                    }
                }
            }
            view.meshes = meshes;
            features.views.push(view);
        }
        Ok(features)
    }
}
