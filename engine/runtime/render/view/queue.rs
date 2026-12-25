//! One scene walk per view for Shader 2.0 variants, shadow casters, lens apertures, and PassTag prewarming.
//! Prewarm and RendererList preparation consume the same view-local decisions.

use super::PreparedMesh;
use crate::fileloader::{
    cooked::AlphaMode,
    material_v2::MaterialRenderState,
    shader::VariantValue,
    shader_v2::ShaderCapabilities,
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::Result;
use crate::foundation::math::Vec3;
use crate::render::features::{
    DEPTH, OFFSCREEN, SCENE_COLOR, planar, post, primary_scene_color_format, shadow, tiles,
    tiles::LightingPath,
};
use crate::render::resource::GpuResourceCache;
use crate::render::scene_draw::PassTag;
use crate::render::shader::{PbrShaders, PipelineKey, ShaderIndex};
use crate::render::{DebugViewMode, Frame, TargetKind};
use crate::rhi::{gfx, gpu};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

#[derive(Clone, Debug)]
pub(crate) struct MaterialSummary {
    pub shader_uid: AssetUid,
    pub keywords: BTreeMap<String, VariantValue>,
    pub render_state: MaterialRenderState,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub transmissive: bool,
    pub capabilities: ShaderCapabilities,
    pub extra_pass_count: u16,
}

#[derive(Default)]
pub(crate) struct ViewQueue {
    pub lighting: LightingPath,
    pub forward_only: HashSet<AssetUid>,
    pub skinning: Vec<crate::render::skinning::Dispatch>,
    pub post: Option<post::Plan>,
    pub transmitting: bool,
    pub max_extra_passes: u16,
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
        debug_view_mode: DebugViewMode,
        animation_seconds: f32,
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
        if let Some(k) = shader_index.shadow_default_key(false) {
            keys.insert(k);
        }

        let tiled = full
            && preferred.tiled()
            && shader_index.has_builtin("build_light_tiles")
            && shader_index.has_builtin("velocity_opaque")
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
            keys.insert(shader_index.default_forward_key(primary_scene_fmt)?);

            let mut skinned_materials: HashSet<AssetUid> = HashSet::new();
            let mut meshes = Vec::with_capacity(pass.objects.len());
            for (obj_idx, obj) in pass.objects.iter().enumerate() {
                let Some(mesh) = cache
                    .try_shared_mesh(device, &pass.assets, obj.mesh)?
                    .cloned()
                else {
                    meshes.push(None);
                    continue;
                };
                let is_skinned = obj.skin.is_some();
                let mut static_vertices = !is_skinned;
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
                    let (_resolved_uid, mat_ver, mat) =
                        GpuResourceCache::resolve_material_asset(&pass.assets, mat_uid)?;
                    if is_skinned {
                        skinned_materials.insert(mat_uid);
                    }
                    let summary = if let Some(existing) = view.materials.get(&mat_uid) {
                        existing.clone()
                    } else {
                        let mat_caps = shader_index.capabilities_for(
                            mat.shader_uid,
                            &mat.keywords,
                            mat.render_state,
                        );
                        let extra_pass_count = shader_index.extra_pass_count(mat.shader_uid);
                        view.max_extra_passes = view.max_extra_passes.max(extra_pass_count);
                        let alpha_mode = mat.alpha_mode();
                        let transmissive = mat.is_transmissive();
                        let s = MaterialSummary {
                            shader_uid: mat.shader_uid,
                            keywords: mat.keywords.clone(),
                            render_state: mat.render_state,
                            alpha_mode,
                            double_sided: mat.is_double_sided(),
                            transmissive,
                            capabilities: mat_caps,
                            extra_pass_count,
                        };
                        if matches!(alpha_mode, AlphaMode::Opaque | AlphaMode::Mask)
                            && view.lighting.deferred()
                        {
                            // Route transmissive or non-deferred (e.g. CustomForward) materials
                            // per-draw to ForwardOpaqueExtras without downgrading Deferred.
                            if transmissive || !s.capabilities.supports_deferred {
                                view.forward_only.insert(mat_uid);
                            } else {
                                has_deferred = true;
                            }
                        }
                        view.materials.insert(mat_uid, s.clone());
                        s
                    };

                    if summary.capabilities.has_wpo {
                        static_vertices = false;
                        standard_vertices = false;
                    }

                    if obj.cast_shadow && !summary.render_state.blend.is_transparent() {
                        let dynamic_stamp = if summary.capabilities.has_wpo
                            || summary.capabilities.has_alpha_clip
                            || summary.capabilities.has_pdo
                        {
                            let mut h = DefaultHasher::new();
                            mat_uid.hash(&mut h);
                            mat_ver.hash(&mut h);
                            if summary.capabilities.has_wpo {
                                animation_seconds.to_bits().hash(&mut h);
                                for f in pass.global_params.wind {
                                    f.to_bits().hash(&mut h);
                                }
                            }
                            if summary.capabilities.has_alpha_clip {
                                for (name, tex_opt) in &mat.textures {
                                    name.hash(&mut h);
                                    tex_opt.hash(&mut h);
                                    if let Some(tex_uid) = tex_opt {
                                        pass.assets.texture_version(*tex_uid).hash(&mut h);
                                    }
                                }
                            }
                            Some(h.finish())
                        } else {
                            None
                        };
                        view.casters.push(shadow::Caster {
                            model: obj.model,
                            mesh: obj.mesh.uid,
                            version: mesh.version,
                            skin: obj.skin.clone(),
                            submesh: i,
                            both: summary.double_sided,
                            dynamic_stamp,
                        });
                        if let Some(sk) = shader_index.resolve_pass_v2(
                            summary.shader_uid,
                            PassTag::ShadowDepth,
                            &summary.keywords,
                            summary.render_state,
                            is_skinned,
                            false,
                            None,
                            None,
                            false,
                        )? {
                            keys.insert(sk);
                        }
                    }

                    if summary.transmissive && full {
                        if let Some(glass) = mat.optical_lens() {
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
            if view.lighting.deferred() {
                if !has_deferred {
                    view.lighting = LightingPath::TiledForward;
                } else {
                    keys.insert(
                        shader_index.tiled_lighting_key(primary_scene_fmt, debug_view_mode)?,
                    );
                    if captures
                        && view.lighting == LightingPath::Deferred
                        && primary_scene_fmt != SCENE_COLOR
                    {
                        keys.insert(
                            shader_index.tiled_lighting_key(SCENE_COLOR, DebugViewMode::Lit)?,
                        );
                    }
                }
            }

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
                let opaque = !mat.render_state.blend.is_transparent();
                let is_skinned = skinned_materials.contains(uid);
                let mut warm = |tag, skinned, reuse, color_fmt| -> Result<()> {
                    if let Some(key) = shader_index.resolve_pass_v2(
                        mat.shader_uid,
                        tag,
                        &mat.keywords,
                        mat.render_state,
                        skinned,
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
                    warm(PassTag::Forward, false, false, Some(primary_scene_fmt))?;
                    if captures && primary_scene_fmt != SCENE_COLOR {
                        warm(PassTag::Forward, false, false, Some(SCENE_COLOR))?;
                    }
                    continue;
                }
                if let Some(tag) = pre_tag {
                    warm(tag, false, false, None)?;
                    if is_skinned {
                        warm(tag, true, false, None)?;
                    }
                }
                let forward_only = view.forward_only.contains(uid);
                if view.lighting.deferred() && !forward_only {
                    warm(PassTag::Deferred, false, true, Some(primary_scene_fmt))?;
                    if captures
                        && view.lighting == LightingPath::Deferred
                        && primary_scene_fmt != SCENE_COLOR
                    {
                        warm(PassTag::Deferred, false, true, Some(SCENE_COLOR))?;
                    }
                }
                if need_forward || forward_only {
                    if !view.lighting.tiled() {
                        warm(PassTag::Forward, false, false, Some(primary_scene_fmt))?;
                        if captures && primary_scene_fmt != SCENE_COLOR {
                            warm(PassTag::Forward, false, false, Some(SCENE_COLOR))?;
                        }
                    }
                    if full && (pre_tag.is_some() || mirrors) {
                        warm(PassTag::Forward, false, true, Some(primary_scene_fmt))?;
                        if captures && primary_scene_fmt != SCENE_COLOR {
                            warm(PassTag::Forward, false, true, Some(SCENE_COLOR))?;
                        }
                    }
                }
                for extra_idx in 0..mat.extra_pass_count {
                    warm(
                        PassTag::ExtraPass(extra_idx),
                        false,
                        false,
                        Some(primary_scene_fmt),
                    )?;
                }
            }

            if captures {
                let planar_depth = shader_index
                    .planar_depth_key()
                    .filter(|_| pass.post_process.enabled() || mirrors || view.lighting.tiled());
                if let Some(key) = planar_depth {
                    keys.insert(key);
                }
                for summary in view.materials.values() {
                    if planar_depth.is_some()
                        && !summary.render_state.blend.is_transparent()
                        && let Some(clip) = shader_index.resolve_pass_v2(
                            summary.shader_uid,
                            PassTag::PlanarDepth,
                            &summary.keywords,
                            summary.render_state,
                            false,
                            false,
                            None,
                            None,
                            false,
                        )?
                    {
                        keys.insert(clip);
                        if pass.post_process.enabled()
                            || view.lighting.tiled()
                            || view.lenses.is_empty()
                        {
                            continue;
                        }
                    }
                    if let Some(planar_fwd) = shader_index.resolve_pass_v2(
                        summary.shader_uid,
                        PassTag::Forward,
                        &summary.keywords,
                        summary.render_state,
                        false,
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
