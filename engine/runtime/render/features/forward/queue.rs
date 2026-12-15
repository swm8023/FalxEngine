//! One scene walk per view for mesh variants, shadow casters and lens apertures.
//! Prewarm and preparation consume the same plan and the same view-local decisions.
use super::*;
use crate::render::features::OFFSCREEN;
use crate::render::{Frame, TargetKind};
use std::collections::HashSet;

#[derive(Default)]
pub(crate) struct ViewQueue {
    pub skinning: Vec<crate::render::skinning::Dispatch>,
    pub post: Option<post::Plan>,
    pub transmitting: bool,
    pub custom_vertices: bool,
    pub lenses: Vec<planar::optics::Lens>,
    pub casters: Vec<shadow::Caster>,
    pub meshes: Vec<Option<PreparedMesh>>,
}

#[derive(Default)]
pub(crate) struct FrameQueue {
    pub views: Vec<ViewQueue>,
    pub forward_keys: ForwardKeys,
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
        cache.skinning.begin();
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
            let mut meshes = Vec::with_capacity(pass.objects.len());
            for obj in &pass.objects {
                let Some(mesh) = cache
                    .try_shared_mesh(device, &pass.assets, obj.mesh)?
                    .cloned()
                else {
                    meshes.push(None);
                    continue;
                };
                let mut static_vertices = obj.skin.is_none();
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
                    static_vertices &= mat.shader_uid == builtin_uids::lit_shader();
                    if obj.cast_shadow
                        && !matches!(mat.alpha_mode, AlphaMode::Blend | AlphaMode::Additive)
                    {
                        let mask = (mat.alpha_mode == AlphaMode::Mask).then(|| {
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
                            both: mat.double_sided,
                            mask,
                        });
                    }
                    if mat.transmissive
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
                            && mat.shader_uid == builtin_uids::lit_shader()
                        {
                            view.lenses.push(planar::optics::Lens {
                                slot: (obj.object_key, i),
                                model: obj.model,
                                min: sub.aabb_min,
                                max: sub.aabb_max,
                                glass,
                            });
                        }
                        view.transmitting = true;
                        keys.insert(shaders.opaque_snapshot()?);
                    }
                    let forward = features.forward_keys.lookup(shaders, mat)?;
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
                meshes.push(Some(PreparedMesh::new(mesh, obj.model, static_vertices)));
            }
            view.meshes = meshes;

            features.views.push(view);
        }
        Ok(features)
    }
}
