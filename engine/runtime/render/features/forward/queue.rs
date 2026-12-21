//! One scene walk per view for mesh variants, shadow casters, lens apertures, and PassTag prewarming.
//! Prewarm and RendererList preparation consume the same view-local decisions.
use super::*;
use crate::render::features::{OFFSCREEN, PbrShaders, ShaderIndex};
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

        for pass in &frame.pbr_passes {
            let mut view = ViewQueue::default();
            let format = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            let pre_tag = if full && pass.post_process.enabled() {
                let plan =
                    post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height]);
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
                keys.insert(shader_index.tone_map(format)?);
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
                    view.materials.entry(mat_uid).or_insert(summary);
                    let is_builtin_lit = summary.shader_uid == builtin_uids::lit_shader();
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

                    if let Some(forward) = shader_index.resolve_pass(
                        summary.shader_uid,
                        PassTag::Forward,
                        summary.use_base_color_texture,
                        summary.alpha_mode,
                        summary.double_sided,
                        false,
                        None,
                        None,
                        false,
                    )? {
                        keys.insert(forward);
                        if forward.blend == gfx::Blend::Replace {
                            if !is_builtin_lit
                                && !pre_tag.is_some_and(|t| {
                                    let r = if t == PassTag::Velocity {
                                        "velocity"
                                    } else {
                                        "pre_depth"
                                    };
                                    shader_index.has_custom_pass(summary.shader_uid, r)
                                })
                            {
                                view.custom_vertices = true;
                            } else if full && (pass.post_process.enabled() || mirrors) {
                                keys.insert(PipelineKey {
                                    reuse_depth: true,
                                    ..forward
                                });
                            }
                            if let Some(ptag) = pre_tag
                                && let Some(pk) = shader_index.resolve_pass(
                                    summary.shader_uid,
                                    ptag,
                                    summary.use_base_color_texture,
                                    summary.alpha_mode,
                                    summary.double_sided,
                                    false,
                                    None,
                                    None,
                                    false,
                                )?
                            {
                                keys.insert(pk);
                            }
                        }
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
            if full && (mirrors || !view.lenses.is_empty()) {
                let planar_depth = shader_index
                    .planar_depth_key()
                    .filter(|_| !view.custom_vertices && (pass.post_process.enabled() || mirrors));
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
                        if pass.post_process.enabled() || view.lenses.is_empty() {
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
