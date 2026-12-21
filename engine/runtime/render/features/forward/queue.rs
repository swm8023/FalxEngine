//! One scene walk per view for mesh variants, shadow casters, lens apertures, and PassTag prewarming.
//! Prewarm and RendererList preparation consume the same view-local decisions.
use super::*;
use crate::render::features::{
    DEPTH, OFFSCREEN, PbrShaders, SCENE_COLOR, ShaderIndex, primary_scene_color_format,
    tiles::LightingPath,
};
use crate::render::scene_draw::PassTag;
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
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<Self> {
        let mut features = Self::default();
        cache.skinning.begin();
        let caps = device.capabilities();
        let primary_scene_fmt = primary_scene_color_format(&caps);
        if let Some(k) = shader_index.skybox(primary_scene_fmt) {
            keys.insert(k);
        }
        if primary_scene_fmt != SCENE_COLOR
            && let Some(k) = shader_index.skybox(SCENE_COLOR)
        {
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
        // Physical BasePass bandwidth is 20 B/px primary (24 B/px planar/fallback), while WebGPU
        // bills each Rg11b10/Rgba16F/Rgb10a2/Rgba8 color attachment at 8 B/sample (5 * 8 = 40).
        let can_defer = tiled
            && preferred.deferred()
            && caps.max_color_attachments >= 5
            && caps.max_color_attachment_bytes_per_sample >= 40
            && caps.max_sampled_textures_per_shader_stage >= 16
            && shader_index.has_builtin("tiled_lighting")
            && shader_index.has_builtin("deferred");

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
            let mut has_deferred = false;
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
                plan.warm(shader_index, format, primary_scene_fmt, keys)?;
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
            let mut base_fwd = shader_index.forward(
                builtin_uids::lit_shader(),
                false,
                AlphaMode::Opaque,
                false,
                false,
            )?;
            base_fwd.color = Some(primary_scene_fmt);
            keys.insert(base_fwd);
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
                    let has_deferred_pass =
                        shader_index.has_deferred_for(summary.shader_uid, summary.alpha_mode);
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        view.materials.entry(mat_uid)
                    {
                        entry.insert(summary);
                        if matches!(summary.alpha_mode, AlphaMode::Opaque | AlphaMode::Mask) {
                            if !is_builtin_lit
                                && !has_deferred_pass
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
                                // Route materials without a deferred entry or built-in materials with
                                // mutually exclusive multi-lobe combinations per-draw to ForwardOpaqueExtras.
                                if summary.transmissive
                                    || !has_deferred_pass
                                    || (is_builtin_lit && !mat.deferred_compatible)
                                {
                                    view.forward_only.insert(mat_uid);
                                } else {
                                    has_deferred = true;
                                }
                            }
                        }
                    }
                    static_vertices &= is_builtin_lit;
                    standard_vertices &= is_builtin_lit
                        || has_deferred_pass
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
            let captures = full && (mirrors || !view.lenses.is_empty());
            if view.custom_vertices {
                view.lighting = LightingPath::Forward;
                if !pass.post_process.enabled() {
                    view.post = None;
                }
            } else if view.lighting.deferred() {
                if !has_deferred {
                    view.lighting = LightingPath::TiledForward;
                } else {
                    keys.insert(shader_index.post_key(
                        "tiled_lighting",
                        primary_scene_fmt,
                        false,
                    )?);
                    if captures
                        && view.lighting == LightingPath::Deferred
                        && primary_scene_fmt != SCENE_COLOR
                    {
                        keys.insert(shader_index.post_key(
                            "tiled_lighting",
                            SCENE_COLOR,
                            false,
                        )?);
                    }
                }
            }
            // Select the opaque path after checking the entire view. Prewarm once
            // per material rather than per instance and skip unused Forward PSOs.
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
                let mut warm = |tag, reuse, color_fmt| -> Result<()> {
                    if let Some(key) = shader_index.resolve_pass(
                        mat.shader_uid,
                        tag,
                        mat.use_base_color_texture,
                        mat.alpha_mode,
                        mat.double_sided,
                        reuse,
                        color_fmt,
                        None,
                        false,
                    )? {
                        keys.insert(key);
                    }
                    Ok(())
                };
                if !opaque {
                    warm(PassTag::Forward, false, Some(primary_scene_fmt))?;
                    if captures && primary_scene_fmt != SCENE_COLOR {
                        warm(PassTag::Forward, false, Some(SCENE_COLOR))?;
                    }
                    continue;
                }
                if let Some(tag) = pre_tag {
                    warm(tag, false, None)?;
                }
                let forward_only = view.forward_only.contains(uid);
                if view.lighting.deferred() && !forward_only {
                    warm(PassTag::Deferred, true, Some(primary_scene_fmt))?;
                    if captures
                        && view.lighting == LightingPath::Deferred
                        && primary_scene_fmt != SCENE_COLOR
                    {
                        warm(PassTag::Deferred, true, Some(SCENE_COLOR))?;
                    }
                }
                if need_forward || forward_only {
                    if !view.lighting.tiled() {
                        warm(PassTag::Forward, false, Some(primary_scene_fmt))?;
                        if captures && primary_scene_fmt != SCENE_COLOR {
                            warm(PassTag::Forward, false, Some(SCENE_COLOR))?;
                        }
                    }
                    if full
                        && (pre_tag.is_some() || mirrors)
                        && (!view.custom_vertices || mat.shader_uid == builtin_uids::lit_shader())
                    {
                        warm(PassTag::Forward, true, Some(primary_scene_fmt))?;
                        if captures && primary_scene_fmt != SCENE_COLOR {
                            warm(PassTag::Forward, true, Some(SCENE_COLOR))?;
                        }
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
                        Some(SCENE_COLOR),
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
