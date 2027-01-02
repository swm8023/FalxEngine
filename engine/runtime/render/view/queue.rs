//! Per-view resource and visibility inputs. Only system passes are prewarmed;
//! material programs and PSOs are requested by surviving renderer lists.

use super::PreparedMesh;
use crate::fileloader::{
    cooked::AlphaMode,
    material_v2::MaterialRenderState,
    uid::{AssetUid, builtin_uids},
};
use crate::foundation::Result;
use crate::foundation::math::Vec3;
use crate::render::features::{
    DEPTH, OFFSCREEN, SCENE_COLOR, planar, post, primary_scene_color_format, shadow,
    tiles::LightingPath,
};
use crate::render::resource::GpuResourceCache;
use crate::render::scene_draw::RenderQueueRange;
use crate::render::shader::index::MaterialVariants;
use crate::render::shader::{PbrShaders, PipelineKey, ShaderIndex};
use crate::render::{DebugViewMode, Frame, TargetKind};
use crate::rhi::{gfx, gpu};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) struct MaterialSummary {
    pub variants: Arc<MaterialVariants>,
    pub render_state: MaterialRenderState,
    pub alpha_mode: AlphaMode,
    pub double_sided: bool,
    pub transmissive: bool,
    pub extra_pass_count: u16,
}

impl MaterialSummary {
    fn in_opaque_queue(&self) -> bool {
        RenderQueueRange::OpaqueAndAlphaTest.matches_surface(self.alpha_mode, self.transmissive)
    }
}

/// A mesh handle or material version change invalidates all affected summaries.
/// Retain only camera-independent rigid data, never a skin job or view uniform.
pub(crate) struct RigidTemplate {
    pub(crate) validated: Option<ValidatedPoses>,
    poses: PoseHistory,
    source: Arc<[crate::render::pbr::PbrDrawItem]>,
    versions: crate::scene::assets::BindingCursor,
    signature: Option<[u8; 32]>,
    layers: u32,
    lighting: LightingPath,
    meshes: Arc<[Option<PreparedMesh>]>,
    casters: Arc<[shadow::Caster]>,
    materials: HashMap<AssetUid, MaterialSummary>,
    forward_only: HashSet<AssetUid>,
    deferred: bool,
    models: u8,
}

pub(crate) type ValidatedPoses = (
    std::sync::Weak<[crate::render::pbr::PbrDrawItem]>,
    std::sync::Weak<[crate::render::pbr::PbrDrawItem]>,
    Arc<[usize]>,
);

/// Retain edits for the native in-flight slots. An older skipped slot
/// falls back to a fresh recording if any revision is unavailable.
#[derive(Default, Clone)]
pub(crate) struct PoseHistory {
    pub token: Arc<()>,
    pub revision: u64,
    edits: std::collections::VecDeque<Arc<[usize]>>,
}
impl PoseHistory {
    fn push(&mut self, items: Arc<[usize]>) {
        if items.is_empty() && self.edits.back().is_none_or(|p| p.is_empty()) {
            return;
        }
        self.revision += 1;
        self.edits.push_back(items);
        if self.edits.len() > crate::rhi::gpu::MAX_ACTIVE_FRAMES + 1 {
            self.edits.pop_front();
        }
    }
    pub fn changes(&self, prior: &Self, velocity: bool) -> Option<Vec<usize>> {
        if !Arc::ptr_eq(&self.token, &prior.token) {
            return None;
        }
        let count = self.revision.checked_sub(prior.revision)? as usize;
        if count == 0 {
            return Some(Vec::new());
        }
        let need = count + usize::from(velocity && prior.revision != 0);
        if need > self.edits.len() {
            return None;
        }
        let mut changed: Vec<_> = self
            .edits
            .iter()
            .rev()
            .take(need)
            .flat_map(|e| e.iter().copied())
            .collect();
        changed.sort_unstable();
        changed.dedup();
        Some(changed)
    }
}

#[derive(Default)]
pub(crate) struct ViewQueue {
    pub template_hit: bool,
    pub poses: PoseHistory,
    pub lighting: LightingPath,
    pub forward_only: HashSet<AssetUid>,
    /// Slots of the frame's shared deformation jobs consumed by this view.
    pub skinning: Vec<usize>,
    pub post: Option<post::Plan>,
    pub transmitting: bool,
    pub max_extra_passes: u16,
    pub lenses: Vec<planar::optics::Lens>,
    pub casters: Arc<[shadow::Caster]>,
    pub shadow_clear: Option<PipelineKey>,
    pub meshes: Arc<[Option<PreparedMesh>]>,
    pub materials: HashMap<AssetUid, MaterialSummary>,
}

#[derive(Default)]
pub(crate) struct FrameQueue {
    pub views: Vec<ViewQueue>,
    pub skinning: crate::render::skinning::SkinFrame,
}

impl FrameQueue {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn collect(
        device: &dyn gpu::Device,
        _shaders: PbrShaders<'_>,
        shader_index: &mut ShaderIndex,
        cache: &mut GpuResourceCache,
        frame: &Frame,
        present_format: Option<gfx::Format>,
        full: bool,
        preferred: LightingPath,
        debug_view_mode: DebugViewMode,
        reuse: bool,
        shadow_times: [f32; 2],
        keys: &mut HashSet<PipelineKey>,
    ) -> Result<Self> {
        let mut features = Self::default();
        features.skinning.begin_frame(&cache.skinning, frame);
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

        let sampled_target = gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED;
        let sampled_depth = full && device.supports_texture(DEPTH, sampled_target);
        let sampled_hdr = full && device.supports_texture(SCENE_COLOR, sampled_target);
        let can_snapshot = sampled_hdr && sampled_depth && shader_index.has_role("opaque_snapshot");
        let tiled = sampled_depth
            && preferred.tiled()
            && shader_index.has_builtin("build_light_tiles")
            && shader_index.has_builtin("velocity_opaque");
        // Physical BasePass bandwidth is 20 B/px primary (24 B/px planar/fallback), while WebGPU
        // bills each Rg11b10/Rgba16F/Rgb10a2/Rgba8 color attachment at 8 B/sample (5 * 8 = 40).
        let can_defer = tiled
            && preferred.deferred()
            && caps.max_color_attachments >= 5
            && caps.max_color_attachment_bytes_per_sample >= 40
            && caps.max_sampled_textures_per_shader_stage >= 16
            && shader_index.has_builtin("tiled_lighting")
            && shader_index.has_builtin("deferred");

        cache
            .rigid_templates
            .retain(|&k, _| reuse && frame.pbr_passes.iter().any(|p| p.view_key == k));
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
            // Even a single cube may keep clean faces when a rigid caster moves.
            if pass.lights.iter().any(|l| {
                use crate::fileloader::cooked::LightKind;
                l.data.cast_shadow && matches!(l.data.kind, LightKind::Point | LightKind::Spot)
            }) {
                view.shadow_clear = shadow::clear_key(shader_index);
            }
            let shadow_globals = crate::render::features::pack_user_globals(
                shadow_times[0],
                shadow_times[1],
                pass.dt,
                frame.number,
                &pass.global_params,
            );
            let mut has_deferred = false;
            let mut active_deferred_models = 0u8;
            let format = match pass.target.kind {
                TargetKind::Present => present_format.unwrap_or(OFFSCREEN),
                TargetKind::Texture => OFFSCREEN,
            };
            // Prewarm active programmable `eval_post` custom post-process materials and collect
            // their optional depth/velocity requirements so PrePass schedules automatically.
            let mut custom_post_needs_depth = false;
            let mut custom_post_needs_velocity = false;
            let mut custom_after_tonemap_count = 0usize;
            if full {
                use crate::fileloader::shader_v2::PostStage;
                let mut stage_entries: [Vec<(
                    std::sync::Arc<crate::fileloader::cooked::ResolvedMaterialV2>,
                    i32,
                    usize,
                )>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                for (idx, cp) in pass.custom_post_passes.iter().enumerate() {
                    if cp.material.is_nil() || !cp.weight.is_finite() || cp.weight <= 0.0 {
                        continue;
                    }
                    let Ok((_, _, mat)) =
                        GpuResourceCache::resolve_material_asset(&pass.assets, cp.material)
                    else {
                        continue;
                    };
                    if let Some((_, stage, order)) =
                        shader_index.custom_post_entry(&mat, SCENE_COLOR)
                    {
                        stage_entries[stage as usize].push((mat, order, idx));
                    }
                }
                for list in &mut stage_entries {
                    list.sort_by_key(|(_, order, idx)| (*order, *idx));
                }
                custom_after_tonemap_count = stage_entries[PostStage::AfterTonemap as usize].len();
                let post_enabled = pass.post_process.enabled();
                for (stage_idx, list) in stage_entries.iter().enumerate() {
                    let stage_len = list.len();
                    for (i, (mat, _, _)) in list.iter().enumerate() {
                        let target_fmt = match stage_idx {
                            0 => primary_scene_fmt,
                            1 => {
                                if post_enabled {
                                    SCENE_COLOR
                                } else {
                                    primary_scene_fmt
                                }
                            }
                            _ => {
                                if post_enabled {
                                    SCENE_COLOR
                                } else if i + 1 == stage_len {
                                    format
                                } else {
                                    OFFSCREEN
                                }
                            }
                        };
                        if let Some((key, _, _)) = shader_index.custom_post_entry(mat, target_fmt) {
                            let req = shader_index.custom_post_requirements(_shaders.library, key);
                            custom_post_needs_depth |= req.needs_depth;
                            custom_post_needs_velocity |= req.needs_velocity;
                            keys.insert(key);
                        }
                    }
                }
            }
            if !full || !pass.post_process.enabled() {
                if full && custom_after_tonemap_count > 0 {
                    keys.insert(shader_index.tone_map(OFFSCREEN)?);
                } else {
                    keys.insert(shader_index.tone_map(format)?);
                }
            }
            let need_debug_velocity = debug_view_mode == DebugViewMode::Velocity
                && shader_index.has_role("post_debug_velocity");
            if need_debug_velocity {
                keys.insert(shader_index.fullscreen_key(
                    "post_debug_velocity",
                    primary_scene_fmt,
                    &[],
                )?);
            }
            let need_custom_velocity = custom_post_needs_velocity
                && sampled_depth
                && shader_index.has_builtin("velocity_opaque");
            let need_custom_depth = custom_post_needs_depth
                && sampled_depth
                && shader_index.has_builtin("pre_depth_opaque");
            if full
                && (pass.post_process.enabled()
                    || tiled
                    || need_custom_velocity
                    || need_custom_depth
                    || (need_debug_velocity
                        && sampled_depth
                        && shader_index.has_builtin("velocity_opaque")))
            {
                let mut plan =
                    post::Plan::new(&pass.post_process, [pass.target.width, pass.target.height]);
                if tiled || need_debug_velocity || need_custom_velocity {
                    plan.geometry = Some("velocity");
                } else if need_custom_depth && plan.geometry.is_none() {
                    plan.geometry = Some("pre_depth");
                }
                plan.warm(pass, shader_index, format, primary_scene_fmt, keys)?;
                view.post = Some(plan);
            }
            let mut versions = crate::scene::assets::BindingCursor::default();
            pass.assets.binding_changes(&mut versions, |_, _| {});
            let template = cache
                .rigid_templates
                .get_mut(&pass.view_key)
                .filter(|t| {
                    reuse
                        && t.layers == pass.view_layers.shadow
                        && t.lighting == view.lighting
                        && t.signature == shader_index.signature()
                        && t.versions == versions
                })
                .and_then(|t| {
                    let mut edits: Arc<[usize]> = Arc::default();
                    if !Arc::ptr_eq(&t.source, &pass.objects) {
                        let changed = if let Some((from, to, delta)) = t.validated.take()
                            && std::ptr::eq(from.as_ptr(), Arc::as_ptr(&t.source))
                            && std::ptr::eq(to.as_ptr(), Arc::as_ptr(&pass.objects))
                        {
                            delta
                        } else {
                            crate::render::pbr::direct_pose_changes(&t.source, &pass.objects)?
                                .into()
                        };
                        // Caster signatures include the pose. Rebuild them on
                        // movement instead of reusing an old Atlas decision.
                        if changed.iter().any(|&i| {
                            pass.objects[i].cast_shadow
                                || (t.source[i].model.determinant() < 0.)
                                    != (pass.objects[i].model.determinant() < 0.)
                        }) {
                            return None;
                        }
                        if !changed.is_empty() {
                            edits = changed.clone();
                            let meshes = Arc::make_mut(&mut t.meshes);
                            for &i in changed.iter() {
                                if let Some(m) = &mut meshes[i] {
                                    let item = &pass.objects[i];
                                    (m.world_center, m.world_extent) = if item.bounds_valid {
                                        (item.world_center.into(), item.world_extent.into())
                                    } else {
                                        super::world_bounds(
                                            item.model,
                                            m.mesh.aabb_min,
                                            m.mesh.aabb_max,
                                        )
                                    };
                                }
                            }
                        }
                        t.source = pass.objects.clone();
                    }
                    t.poses.push(edits);
                    view.poses = t.poses.clone();
                    Some(t)
                });
            let mirrors;
            if let Some(t) = template {
                view.meshes = t.meshes.clone();
                view.casters = t.casters.clone();
                view.materials.clone_from(&t.materials);
                view.forward_only.clone_from(&t.forward_only);
                view.template_hit = true;
                has_deferred = t.deferred;
                active_deferred_models = t.models;
                mirrors = false;
            } else {
                let mut casters = Vec::new();
                let mut reusable = reuse && shader_index.signature().is_some();
                mirrors = full
                    && pass
                        .objects
                        .iter()
                        .any(|obj| obj.reflection_plane.is_some());
                let mut meshes = Vec::with_capacity(pass.objects.len());
                for (obj_idx, obj) in pass.objects.iter().enumerate() {
                    reusable &=
                        obj.skin.is_none() && obj.morph.is_none() && obj.reflection_plane.is_none();
                    let Some(mesh) = cache
                        .try_shared_mesh(device, &pass.assets, obj.mesh)?
                        .cloned()
                    else {
                        reusable = false;
                        meshes.push(None);
                        continue;
                    };
                    // Gameplay can select a rigid mesh or a different rig before
                    // sampling its first pose. Draw the bind pose for that interval.
                    let skin = obj.skin.as_ref().filter(|p| {
                        mesh.weights
                            .as_ref()
                            .is_some_and(|(_, limit, _)| p.0.len() > *limit)
                    });
                    let morph = obj.morph.as_ref().filter(|w| {
                        mesh.morph
                            .as_ref()
                            .is_some_and(|m| m.target_count > 0 && w.has_nonzero())
                    });
                    let mut cullable = true;
                    let mut standard_vertices = true;
                    let mut skin_history_reset = false;
                    let (mesh, cached_bounds) = if skin.is_some() || morph.is_some() {
                        let prepared = features.skinning.prepare(
                            device,
                            &cache.skinning,
                            pass.view_key,
                            obj,
                            &mesh,
                            skin,
                            morph,
                        )?;
                        view.skinning.push(prepared.slot);
                        cullable = prepared.world.is_some();
                        skin_history_reset = prepared.history_reset;
                        (prepared.mesh, prepared.world)
                    } else {
                        let cached = obj.bounds_valid.then_some((
                            Vec3::from_array(obj.world_center),
                            Vec3::from_array(obj.world_extent),
                        ));
                        (mesh, cached)
                    };
                    let first_caster = casters.len();
                    for (i, sub) in mesh.submeshes.iter().enumerate() {
                        let mat_uid = obj
                            .materials
                            .get(i)
                            .and_then(|o| *o)
                            .map(|h| h.uid)
                            .or(sub.default_material)
                            .unwrap_or_else(builtin_uids::default_material);
                        let (resolved_uid, mat_ver, mat) =
                            GpuResourceCache::resolve_material_asset(&pass.assets, mat_uid)?;
                        let summary = if let Some(existing) = view.materials.get(&mat_uid) {
                            existing
                        } else {
                            let variants = shader_index.material_variants(&mat);
                            let extra_pass_count = shader_index.extra_pass_count(mat.shader_uid);
                            view.max_extra_passes = view.max_extra_passes.max(extra_pass_count);
                            let alpha_mode = mat.alpha_mode();
                            let transmissive = mat.has_active_transmission(&variants.capabilities);
                            let s = MaterialSummary {
                                variants,
                                render_state: mat.render_state,
                                alpha_mode,
                                double_sided: mat.is_double_sided(),
                                transmissive,
                                extra_pass_count,
                            };
                            if s.in_opaque_queue() && view.lighting.deferred() {
                                // Only opaque BRDFs without a GBuffer program need ForwardOpaqueExtras.
                                if !s.variants.capabilities.supports_deferred {
                                    view.forward_only.insert(mat_uid);
                                } else {
                                    has_deferred = true;
                                    let sm_id = s.variants.capabilities.shading_model as u8;
                                    if (1..=7).contains(&sm_id) {
                                        active_deferred_models |= 1u8 << sm_id;
                                    }
                                }
                            }
                            view.materials.entry(mat_uid).or_insert(s)
                        };

                        if summary.variants.capabilities.has_wpo {
                            cullable = false;
                            standard_vertices = false;
                        }

                        if obj.cast_shadow
                            && (obj.render_layer_mask & pass.view_layers.shadow) != 0
                            && summary.in_opaque_queue()
                        {
                            let dynamic_stamp = shadow::material_stamp(
                                pass,
                                obj,
                                (resolved_uid, mat_ver, &mat),
                                &summary.variants.capabilities,
                                &shadow_globals,
                            );
                            reusable &= dynamic_stamp.is_none()
                                || mat.shader_uid == builtin_uids::lit_shader()
                                || mat.shader_uid == builtin_uids::unlit_shader();
                            casters.push(shadow::Caster {
                                object_key: obj.object_key,
                                rigid_bounds: Some((mesh.aabb_min, mesh.aabb_max)),
                                model: obj.model,
                                mesh: obj.mesh.uid,
                                version: mesh.version,
                                skin: skin.cloned(),
                                skin_mode: obj.skin_mode,
                                morph: morph.cloned(),
                                submesh: i,
                                cull: summary.render_state.cull.to_gfx_cull(),
                                dynamic_stamp,
                            });
                        }

                        if summary.transmissive && sampled_hdr {
                            if let Some(glass) = mat.optical_lens(&summary.variants.capabilities) {
                                view.lenses.push(planar::optics::Lens {
                                    object_index: obj_idx as u32,
                                    slot: (obj.object_key, i),
                                    model: obj.model,
                                    axis: obj.normal_to_world.z_axis.truncate(),
                                    min: sub.aabb_min,
                                    max: sub.aabb_max,
                                    glass,
                                });
                            }
                            if can_snapshot && !view.transmitting {
                                view.transmitting = true;
                                keys.insert(shader_index.opaque_snapshot()?);
                            }
                        }
                    }
                    // A missing conservative skin bound or any WPO submesh
                    // invalidates all ranges, including earlier opaque casters.
                    if !cullable {
                        for caster in &mut casters[first_caster..] {
                            caster.rigid_bounds = None;
                        }
                    }
                    let mut prepared = PreparedMesh::new(
                        mesh,
                        obj.model,
                        cached_bounds,
                        cullable,
                        standard_vertices,
                    );
                    prepared.skin_history_reset = skin_history_reset;
                    meshes.push(Some(prepared));
                }

                view.casters = casters.into();
                view.meshes = meshes.into();
                if reusable
                    && !mirrors
                    && view.max_extra_passes == 0
                    && !view.transmitting
                    && view.lenses.is_empty()
                    && !view.materials.values().any(|s| {
                        s.transmissive
                            || s.variants.capabilities.has_wpo
                            || s.variants.capabilities.has_pdo
                    })
                {
                    cache.rigid_templates.insert(
                        pass.view_key,
                        RigidTemplate {
                            poses: view.poses.clone(),
                            validated: None,
                            source: pass.objects.clone(),
                            versions,
                            signature: shader_index.signature(),
                            layers: pass.view_layers.shadow,
                            lighting: view.lighting,
                            meshes: view.meshes.clone(),
                            casters: view.casters.clone(),
                            materials: view.materials.clone(),
                            forward_only: view.forward_only.clone(),
                            deferred: has_deferred,
                            models: active_deferred_models,
                        },
                    );
                } else {
                    cache.rigid_templates.remove(&pass.view_key);
                }
            }

            let captures = full && (mirrors || !view.lenses.is_empty());
            if view.lighting.deferred() {
                if !has_deferred {
                    view.lighting = LightingPath::TiledForward;
                } else if debug_view_mode == DebugViewMode::Velocity && need_debug_velocity {
                    // Handled by standalone `post_debug_velocity` warmed above.
                } else if debug_view_mode != DebugViewMode::Lit {
                    keys.insert(shader_index.tiled_lighting_key(
                        primary_scene_fmt,
                        0,
                        debug_view_mode,
                    )?);
                } else {
                    for sm_id in 1u8..=7u8 {
                        if (active_deferred_models & (1u8 << sm_id)) == 0 {
                            continue;
                        }
                        keys.insert(shader_index.tiled_lighting_key(
                            primary_scene_fmt,
                            sm_id,
                            DebugViewMode::Lit,
                        )?);
                        if captures
                            && view.lighting == LightingPath::Deferred
                            && primary_scene_fmt != SCENE_COLOR
                        {
                            keys.insert(shader_index.tiled_lighting_key(
                                SCENE_COLOR,
                                sm_id,
                                DebugViewMode::Lit,
                            )?);
                        }
                    }
                }
            }

            // Multiple instances may share the same mesh and immutable pose.
            // Declare the corresponding vertex dependency only once per pass.
            view.skinning.sort_unstable();
            view.skinning.dedup();
            features.views.push(view);
        }
        Ok(features)
    }
}
