//! One scene walk per view for mesh variants, shadow casters and lens apertures.
//! Prewarm and preparation consume the same plan and the same view-local decisions.
use super::*;
use crate::render::features::OFFSCREEN;
use crate::render::{Frame, TargetKind};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct ViewQueue {
    pub post: Option<post::Plan>,
    pub transmitting: bool,
    pub custom_vertices: bool,
    pub lenses: Vec<planar::optics::Lens>,
    pub casters: Vec<shadow::Caster>,
}

#[derive(Default)]
pub(crate) struct FrameQueue {
    pub views: Vec<ViewQueue>,
}

impl FrameQueue {
    pub(crate) fn collect(
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        cache: &mut GpuResourceCache,
        frame: &Frame,
        present_format: Option<gfx::Format>,
        full: bool,
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<Self> {
        let mut features = Self::default();
        if let Some(k) = shaders.skybox() {
            keys.insert(k);
        }
        for pass in &frame.pbr_passes {
            let mut view = ViewQueue::default();
            let format = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            if full && pass.post_process.enabled() {
                let plan =
                    post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height]);
                plan.warm(shaders, format, keys)?;
                view.post = Some(plan);
            } else {
                keys.insert(shaders.tone_map(format)?);
            }
            let mirrors = full
                && pass
                    .objects
                    .iter()
                    .any(|obj| obj.reflection_plane.is_some());
            keys.insert(shaders.forward(
                builtin_uids::lit_shader(),
                false,
                AlphaMode::Opaque,
                false,
            )?);
            for obj in &pass.objects {
                let mesh = cache.mesh(device, &pass.assets, obj.mesh)?;
                let mesh_version = mesh.version;
                let sub_mats: Vec<_> = mesh
                    .submeshes
                    .iter()
                    .enumerate()
                    .map(|(i, sub)| {
                        let uid = obj
                            .materials
                            .get(i)
                            .and_then(|o| *o)
                            .map(|h| h.uid)
                            .or(sub.default_material)
                            .unwrap_or_else(builtin_uids::default_material);
                        (uid, sub.aabb_min, sub.aabb_max)
                    })
                    .collect();
                for (i, (mat_uid, min, max)) in sub_mats.into_iter().enumerate() {
                    let mat = cache.material(device, &pass.assets, mat_uid)?;
                    if obj.cast_shadow
                        && !matches!(mat.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                    {
                        let mask = (mat.alpha_mode == AlphaMode::Mask).then(|| {
                            (
                                mat_uid,
                                mat.version,
                                mat.base_color_tex
                                    .and_then(|id| pass.assets.get_texture_by_uid(id))
                                    .map(|a| a.0),
                            )
                        });
                        view.casters.push(shadow::Caster {
                            model: obj.model,
                            mesh: obj.mesh.uid,
                            version: mesh_version,
                            submesh: i,
                            both: mat.double_sided,
                            mask,
                        });
                    }
                    if full && mat.transmissive {
                        if let Some((_, source)) = pass.assets.get_material_by_uid(mat_uid)
                            && let Some(glass) = source.transmission
                            && glass.lens_radius > 0.
                            && mat.shader_uid == builtin_uids::lit_shader()
                        {
                            view.lenses.push(planar::optics::Lens {
                                slot: (obj.object_key, i),
                                model: obj.model,
                                min,
                                max,
                                glass,
                            });
                        }
                        view.transmitting = true;
                        keys.insert(shaders.opaque_snapshot()?);
                    }
                    let forward = shaders.forward(
                        mat.shader_uid,
                        mat.use_base_color_texture,
                        mat.alpha_mode,
                        mat.double_sided,
                    )?;
                    keys.insert(forward);
                    if forward.blend == gfx::Blend::Replace {
                        if mat.shader_uid != builtin_uids::lit_shader() {
                            view.custom_vertices = true;
                        } else if full && (pass.post_process.enabled() || mirrors) {
                            keys.insert(PipelineKey {
                                reuse_depth: true,
                                ..forward
                            });
                            if let Some(clip) = shaders.shadow(true, mat.double_sided) {
                                keys.insert(clip);
                            }
                        }
                    }
                    if obj.cast_shadow
                        && let Some(k) =
                            shaders.shadow(mat.alpha_mode == AlphaMode::Mask, mat.double_sided)
                    {
                        keys.insert(k);
                    }
                }
            }

            features.views.push(view);
        }
        Ok(features)
    }
}
