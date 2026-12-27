//! A view's sunlight, spot projections and cubes share one sampled depth atlas.
//! The top square belongs to the sun. All local faces below it have the same
//! pitch. This also works at WebGPU's baseline 16 sampled textures per stage.
use crate::fileloader::cooked::{AlphaMode, LightKind, ResolvedMaterialV2};
use crate::fileloader::shader_v2::ShaderCapabilities;
use crate::fileloader::uid::{AssetUid, builtin_uids};
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    PackedLights, PackedPunctual, PipelineExecEnv, RenderFeature, SHADOW_DEPTH, SceneTextures,
    ViewBuildContext, look_at_rh, submit_renderer_list_with_group0,
};
use crate::render::graph::{
    AttachmentAccess, RenderGraph, RendererListCullPolicy, ResourceStateFlags, RgPersistentTexture,
    RgTextureDesc,
};
use crate::render::pbr::{PbrDrawItem, PbrPass, matrix_bytes};
use crate::render::scene_draw::{CullFrustum, CullViewId, ObjectClip, RendererListFilter};
use crate::render::shader::{PipelineKey, ShaderIndex, StencilMode, SystemPipelineState};
use crate::rhi::{gfx, gpu};
use std::hash::{DefaultHasher, Hash, Hasher};

/// Camera jitter, radiance, flicker and colour-only material edits do not
/// invalidate static casters.
#[derive(PartialEq)]
pub struct Caster {
    pub object_key: u64,
    /// Same mesh-local bounds used by the coarse culler. Absent for meshes
    /// with skinned or shader-deformed vertices, even on their opaque parts.
    pub rigid_bounds: Option<([f32; 3], [f32; 3])>,
    pub skin: Option<crate::render::skinning::SkinPose>,
    pub model: Mat4,
    pub mesh: AssetUid,
    pub version: u64,
    pub submesh: usize,
    pub cull: gfx::CullMode,
    /// None for opaque geometry using the standard depth path.
    pub dynamic_stamp: Option<u64>,
}

pub(crate) fn material_stamp(
    pass: &PbrPass,
    obj: &PbrDrawItem,
    (uid, version, mat): (AssetUid, u64, &ResolvedMaterialV2),
    caps: &ShaderCapabilities,
    globals: &[u8; super::USER_GLOBALS_BYTES],
) -> Option<u64> {
    let masked = caps.has_alpha_clip || mat.alpha_mode() == AlphaMode::Mask;
    if !masked && !caps.has_wpo && !caps.has_pdo {
        return None;
    }
    let mut h = DefaultHasher::new();
    (uid, version, mat.shader_uid).hash(&mut h);
    for (name, texture) in &mat.textures {
        (name, texture).hash(&mut h);
        if let Some(tex_uid) = texture {
            pass.assets.texture_version(*tex_uid).hash(&mut h);
        }
    }
    // Built-in lit/unlit alpha tests depend only on material inputs and UVs.
    // Custom shadow programs may read any component of user_globals or the
    // object payload, even when their only capability is alpha clipping.
    if caps.has_wpo
        || caps.has_pdo
        || (mat.shader_uid != builtin_uids::lit_shader()
            && mat.shader_uid != builtin_uids::unlit_shader())
    {
        globals.hash(&mut h);
        obj.normal_to_world
            .to_cols_array()
            .map(f32::to_bits)
            .hash(&mut h);
        for v in obj.custom_data {
            v.map(f32::to_bits).hash(&mut h);
        }
    }
    Some(h.finish())
}

impl Caster {
    fn rigid_motion_from(&self, old: &Self) -> bool {
        self.object_key == old.object_key
            && self.mesh == old.mesh
            && self.version == old.version
            && self.submesh == old.submesh
            && self.cull == old.cull
            && self.skin.is_none()
            && old.skin.is_none()
            && self.dynamic_stamp.is_none()
            && old.dynamic_stamp.is_none()
            && self.model.is_finite()
            && old.model.is_finite()
            && self.rigid_bounds == old.rigid_bounds
            && self.rigid_bounds.is_some_and(|(min, max)| {
                let (lo, hi) = (Vec3::from_array(min), Vec3::from_array(max));
                lo.is_finite() && hi.is_finite() && lo.cmple(hi).all()
            })
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Page {
    viewport: [u32; 4],
    matrix: Mat4,
    eye: Vec3,
    forward: Vec3,
    near: f32,
    far: f32,
    orthographic: bool,
}

#[derive(PartialEq)]
struct Layout {
    size: [u32; 2],
    pages: Vec<Page>,
}

#[derive(Debug, PartialEq)]
enum PageUpdate {
    Reuse,
    Full,
    Partial(Vec<bool>),
}

const CUBE_FACES: [Vec3; 6] = [
    Vec3::X,
    Vec3::NEG_X,
    Vec3::Y,
    Vec3::NEG_Y,
    Vec3::Z,
    Vec3::NEG_Z,
];

fn single_cone(light: &PackedPunctual) -> bool {
    // Beyond a 60 degree half-angle a single perspective page loses too much
    // resolution near the axis. The shader gets the decision via the scale sign.
    light.pos_kind[3] == LightKind::Spot as u8 as f32
        && (0.5 - f32::EPSILON..=1.).contains(&light.cone_params[1])
}

fn grid(size: u32, lights: u32, faces: u32) -> (u32, u32, u32) {
    // Keep the original all-cube allocation as a ceiling. A square grid of
    // just the surviving pages can otherwise *increase* atlas memory.
    let side = |n: u32| (n as f32).sqrt().ceil().max(1.) as u32;
    let cube_columns = side(6 * lights);
    let mut pitch = size / cube_columns;
    let budget = (6 * lights).div_ceil(cube_columns) * pitch;
    // Fit the largest square tiles in that rectangle. The shader derives the
    // actual column count by integer division of the atlas width by the pitch.
    for columns in side(faces)..cube_columns {
        let rows = faces.div_ceil(columns);
        pitch = pitch.max((size / columns).min(budget / rows));
    }
    let columns = size / pitch;
    (columns, pitch, size + faces.div_ceil(columns) * pitch)
}

impl Layout {
    fn update_from(
        &self,
        old: &Self,
        casters: &[Caster],
        previous: &[Caster],
        can_clear_pages: bool,
    ) -> PageUpdate {
        let same_casters = previous == casters;
        if same_casters && self == old {
            return PageUpdate::Reuse;
        }
        if !can_clear_pages || casters.len() != previous.len() || !self.has_clean_pages(old) {
            return PageUpdate::Full;
        }

        let mut dirty: Vec<bool> = self
            .pages
            .iter()
            .zip(&old.pages)
            .map(|(a, b)| a != b)
            .collect();
        if !same_casters {
            // Bound the extra CPU work during bulk edits and animation. A
            // full redraw already has to cull all of these objects once.
            let mut tests_left = 2048usize;
            let mut last_motion = None;
            for (new, old) in casters.iter().zip(previous) {
                if new == old {
                    continue;
                }
                if !new.rigid_motion_from(old) {
                    return PageUpdate::Full;
                }
                let (min, max) = new.rigid_bounds.unwrap();
                // Consecutive submeshes share the enclosing mesh bounds.
                let motion = (new.object_key, old.model, new.model, min, max);
                if last_motion == Some(motion) {
                    continue;
                }
                last_motion = Some(motion);
                for (page, changed) in self.pages.iter().zip(&mut dirty) {
                    if *changed {
                        continue;
                    }
                    if tests_left == 0 {
                        return PageUpdate::Full;
                    }
                    tests_left -= 1;
                    // The identical projection must erase the old silhouette
                    // even when no part of the object remains in the new view.
                    *changed = ObjectClip::new(page.matrix, old.model, None).visible(min, max)
                        || ObjectClip::new(page.matrix, new.model, None).visible(min, max);
                }
            }
            if dirty.iter().all(|&d| d) {
                return PageUpdate::Full;
            }
            if dirty.iter().all(|&d| !d) {
                return PageUpdate::Reuse;
            }
        }
        PageUpdate::Partial(dirty)
    }

    // Preserve depth only if the whole packing is unchanged. A page is
    // reusable by position and exact projection, independent of light colour.
    fn has_clean_pages(&self, previous: &Self) -> bool {
        self.size == previous.size
            && self.pages.len() == previous.pages.len()
            && self
                .pages
                .iter()
                .zip(&previous.pages)
                .all(|(a, b)| a.viewport == b.viewport)
            && self.pages.iter().zip(&previous.pages).any(|(a, b)| a == b)
    }

    fn new(size: u32, lights: &mut PackedLights) -> Self {
        let mut count = 0;
        let mut faces = 0;
        for light in &lights.punctual {
            if light.color_intensity[3] > 0. {
                count += 1;
                faces += if single_cone(light) { 1 } else { 6 };
            }
        }
        let (columns, pitch, height) = grid(size, count, faces);
        let mut pages = Vec::with_capacity(faces as usize + 1);
        if lights.shadow_enabled {
            pages.push(Page {
                viewport: [0, 0, size, size],
                matrix: lights.shadow_vp,
                eye: lights.sun_eye,
                forward: -lights.sun_dir,
                near: 0.5,
                far: 60.0,
                orthographic: true,
            });
        }
        let mut face = 0;
        for light in &mut lights.punctual {
            if light.color_intensity[3] <= 0. {
                continue;
            }
            let pos = Vec3::from_slice(&light.pos_kind);
            let far = light.dir_range[3].max(0.001);
            let near = (light.cone_params[2] * 0.83)
                .max(far * 0.002)
                .min(far * 0.33);
            // Reserve 9% on each side for normal offset and the PCSS kernel.
            // Project the radial near bound onto the axis at the cone rim.
            let direction = Vec3::from_slice(&light.dir_range);
            let (directions, near, scale) = if single_cone(light) {
                let cos = light.cone_params[1];
                let sin = (1. - cos * cos).max(0.0001).sqrt();
                (
                    std::slice::from_ref(&direction),
                    near * cos,
                    -0.82 * cos / sin,
                )
            } else {
                (CUBE_FACES.as_slice(), near, 0.82)
            };
            let proj = glam::camera::rh::proj::directx::perspective(
                2. * (1. / scale.abs()).atan(),
                1.,
                near,
                far,
            );
            light.color_intensity[3] = (face + 1) as f32;
            light.area = [pitch as f32, near, scale, light.area[3]];
            for &dir in directions {
                // Keep the pole test in sync with local_shadow in lighting.wesl.
                let up = if dir.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y };
                let view = look_at_rh(Vec3::ZERO, dir, up) * Mat4::from_translation(-pos);
                pages.push(Page {
                    viewport: [
                        (face % columns) * pitch,
                        size + (face / columns) * pitch,
                        pitch,
                        pitch,
                    ],
                    matrix: proj * view,
                    eye: pos,
                    forward: dir,
                    near,
                    far,
                    orthographic: false,
                });
                face += 1;
            }
        }
        Self {
            size: [size, height],
            pages,
        }
    }
}

/// Queue submissions are ordered. Share the atlas between frame slots just
/// like TAA history, and only publish the new key after a successful submit.
pub struct Atlas {
    pub persistent: RgPersistentTexture,
    layout: Layout,
    casters: Vec<Caster>,
    pub(crate) needs_redraw: bool,
    pub had_draws: bool,
}

impl Atlas {
    pub fn size(&self) -> [u32; 2] {
        self.layout.size
    }
}

pub struct Tile {
    // Cull ids are dense among dirty pages. Keep physical indices for RG names.
    page_index: usize,
    pub viewport: [u32; 4],
    pub matrix: Mat4,
    pub frustum: CullFrustum,
    pub uniform: gfx::Buffer,
    pub cull_view_id: Option<CullViewId>,
}

pub struct Update {
    pub tiles: Vec<Tile>,
    clear: Option<PipelineKey>,
    pub fresh: bool,
    pub had_draws: bool,
}

/// Older shader libraries can still render shadows with a full attachment clear.
pub(crate) fn clear_key(index: &ShaderIndex) -> Option<PipelineKey> {
    if !index.has_builtin("shadow_clear") {
        return None;
    }
    index
        .system_key(
            "shadow_clear",
            SystemPipelineState {
                color: None,
                depth: Some(SHADOW_DEPTH),
                cull: gfx::CullMode::None,
                blend: gfx::Blend::Replace,
                depth_write: true,
                depth_compare: gfx::DepthCompare::Always,
                stencil: StencilMode::None,
            },
            &[],
        )
        .ok()
}

impl Atlas {
    pub(crate) fn prepare(
        device: &dyn gpu::Device,
        old: Option<&Self>,
        size: u32,
        lights: &mut PackedLights,
        casters: Vec<Caster>,
        clear: Option<PipelineKey>,
        resources: &mut DrawResources,
    ) -> Result<(Self, Option<Update>)> {
        let layout = Layout::new(size, lights);
        let desc = RgTextureDesc::d2(layout.size[0], layout.size[1], SHADOW_DEPTH);
        let previous = old.filter(|a| a.layout.size == layout.size);
        let update = match previous {
            Some(old) if !old.needs_redraw => layout.update_from(
                &old.layout,
                &casters,
                &old.casters,
                clear.is_some() && old.had_draws,
            ),
            _ => PageUpdate::Full,
        };
        let (persistent, fresh, prev_had_draws) = if let Some(old) = previous {
            (old.persistent.clone(), false, old.had_draws)
        } else {
            let texture = device.labeled_texture(
                "ShadowAtlas",
                gpu::TextureDesc {
                    size: [layout.size[0], layout.size[1], 1],
                    dimension: gfx::Dimension::D2,
                    format: SHADOW_DEPTH,
                    usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
                    mip_levels: 1,
                    samples: 1,
                },
            )?;
            let view = device.view_as(
                &texture,
                gpu::ViewDesc {
                    aspect: gpu::TextureAspect::Depth,
                    ..Default::default()
                },
            )?;
            (
                RgPersistentTexture::new(texture, view, desc, ResourceStateFlags::SHADER_READ_PS),
                true,
                false,
            )
        };
        let atlas = Self {
            persistent,
            layout,
            casters,
            needs_redraw: false,
            had_draws: prev_had_draws,
        };
        let dirty = match update {
            PageUpdate::Reuse => return Ok((atlas, None)),
            PageUpdate::Full => None,
            PageUpdate::Partial(dirty) => Some(dirty),
        };
        let mut tiles = Vec::with_capacity(atlas.layout.pages.len());
        for (page_index, page) in atlas.layout.pages.iter().enumerate() {
            if dirty.as_ref().is_some_and(|pages| !pages[page_index]) {
                continue;
            }
            let mut bytes = Vec::with_capacity(80);
            bytes.extend_from_slice(&matrix_bytes(page.matrix));
            for c in [0_f32, 0., 0., 1.] {
                bytes.extend_from_slice(&c.to_le_bytes());
            }
            let frustum = CullFrustum::from_view_proj(
                page.matrix,
                page.eye,
                page.forward,
                page.near,
                page.far,
                page.orthographic,
                None,
            );
            tiles.push(Tile {
                page_index,
                matrix: page.matrix,
                viewport: page.viewport,
                frustum,
                uniform: resources.uniform(device, &bytes)?,
                cull_view_id: None,
            });
        }
        Ok((
            atlas,
            Some(Update {
                tiles,
                clear: clear.filter(|_| dirty.is_some()),
                fresh,
                had_draws: prev_had_draws,
            }),
        ))
    }
}

/// RenderFeature that schedules the `ShadowMap` RasterPass onto RenderGraph when shadow tiles are dirty.
pub struct ShadowFeature;

impl Atlas {
    pub(crate) fn import(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    ) -> crate::render::graph::RgHandle<crate::render::graph::TextureTag> {
        graph.import_persistent_texture(
            "ShadowAtlas",
            &self.persistent,
            ResourceStateFlags::SHADER_READ_PS,
        )
    }
}

impl RenderFeature for ShadowFeature {
    fn name(&self) -> &'static str {
        "ShadowFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(update) = view.prepared.shadow_update.take() else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let user_globals_buf = view
            .prepared
            .view_pass_data
            .as_ref()
            .map(|p| p.user_globals_buf.clone());

        if update.tiles.is_empty() {
            view.prepared.shadow_had_draws = false;
            if update.fresh || update.had_draws {
                let mut scope = graph.scope("Shadow");
                let mut pass = scope.add_raster_pass("ShadowMap");
                pass.use_depth_stencil(scene.shadow_atlas, AttachmentAccess::WriteClear(1.0));
                pass.execute(|_| Ok(()));
            }
            return Ok(());
        }

        let mut scope = graph.scope("Shadow");
        let mut registered = Vec::with_capacity(update.tiles.len());
        let mut any_draws = false;
        for tile in &update.tiles {
            if let Some(cull_id) = tile.cull_view_id {
                let reg = view.create_renderer_list(
                    &mut scope,
                    &format!("ShadowTile_{}", tile.page_index),
                    RendererListFilter::shadow(cull_id),
                );
                if !reg.is_empty() {
                    any_draws = true;
                }
                registered.push((tile.viewport, tile.uniform.clone(), reg.handle));
            }
        }
        let clear = update.clear.map(|key| {
            (
                view.pipelines[&key].raw.clone(),
                view.cache.fallbacks().empty_bind_group.clone(),
            )
        });
        // Untouched pages can still hold depth, even when every dirty page
        // has become empty. The latter still need their scissored clear.
        view.prepared.shadow_had_draws = any_draws || clear.is_some();

        let cull_policy = if update.fresh || update.had_draws {
            RendererListCullPolicy::KeepPassIfEmpty
        } else {
            RendererListCullPolicy::CullPassIfEmpty
        };

        let mut pass = scope.add_raster_pass("ShadowMap");
        crate::render::skinning::read_vertices(&mut pass);
        pass.use_depth_stencil(
            scene.shadow_atlas,
            if clear.is_some() {
                AttachmentAccess::ReadModifyWrite
            } else {
                AttachmentAccess::WriteClear(1.0)
            },
        );
        let mut tile_tokens = Vec::with_capacity(registered.len());
        for (viewport, uniform, handle) in registered {
            let tok = pass.use_renderer_list(handle, cull_policy);
            tile_tokens.push((viewport, uniform, tok));
        }

        pass.execute(move |ctx| {
            if let Some((pipeline, empty)) = &clear {
                let rp = ctx.render_pass()?;
                rp.set_pipeline(pipeline);
                rp.set_bind_group(0, empty);
                for (viewport, _, _) in &tile_tokens {
                    rp.set_viewport(*viewport);
                    rp.set_scissor(*viewport);
                    rp.draw(0..3, 0..1);
                }
            }
            for (viewport, uniform, tok) in &tile_tokens {
                let Some(list_id) = ctx.renderer_list_id(*tok)? else {
                    continue;
                };
                {
                    let rp = ctx.render_pass()?;
                    rp.set_viewport(*viewport);
                    rp.set_scissor(*viewport);
                }
                submit_renderer_list_with_group0(ctx, list_id, |ctx, g0_pipe| {
                    ctx.build_named_bind_group(
                        |env| env.pipelines[&g0_pipe].group0(),
                        |_res, env, binder| {
                            binder.bind_external_buffer("shadow", uniform);
                            crate::render::features::bind_v2_static_group0_tail(
                                binder,
                                user_globals_buf.as_ref(),
                                env.globals,
                            );
                            Ok(())
                        },
                    )
                })?;
            }
            Ok(())
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::features::MAX_PUNCTUAL_LIGHTS;

    fn shadow_light(kind: LightKind, dir: Vec3, outer: f32) -> PackedPunctual {
        PackedPunctual {
            pos_kind: [-3.5, 2.3, 7.5, kind as u8 as f32],
            dir_range: dir.extend(10.).to_array(),
            color_intensity: [1.; 4],
            cone_params: [0.2_f32.cos(), outer.cos(), 0.13, 0.],
            area: [0., 0., 0., 0.0015],
        }
    }

    fn with_sun(punctual: Vec<PackedPunctual>) -> PackedLights {
        PackedLights {
            shadow_enabled: true,
            shadow_vp: Mat4::IDENTITY,
            shadow_bias: 0.,
            sun_color: Vec3::ONE,
            sun_radius: 0.,
            sun_dir: Vec3::Y,
            sun_eye: Vec3::Y * 20.0,
            sun_baked: 0.,
            punctual,
        }
    }

    #[test]
    fn spot_shadows_share_the_atlas_with_points_and_wide_cones() {
        let mut lights = with_sun(vec![
            shadow_light(LightKind::Spot, -Vec3::Z, 0.6),
            shadow_light(LightKind::Point, Vec3::X, 0.4),
            shadow_light(LightKind::Spot, -Vec3::Y, 0.4),
            shadow_light(LightKind::Spot, Vec3::Y, 1.55),
        ]);
        let layout = Layout::new(2048, &mut lights);
        assert!(layout == Layout::new(2048, &mut lights));
        assert_eq!(layout.pages.len(), 1 + 1 + 6 + 1 + 6);
        assert_eq!(layout.pages[0].viewport, [0, 0, 2048, 2048]);
        for (p, first) in lights.punctual.iter().zip([1., 2., 8., 9.]) {
            assert_eq!(p.color_intensity[3], first);
            assert_eq!(p.area[0], 511.);
            assert_eq!(p.area[3], 0.0015);
        }
        assert!(lights.punctual[0].area[2] < 0.);
        assert_eq!(lights.punctual[1].area[2], 0.82);
        assert!(lights.punctual[2].area[2] < 0.);
        assert_eq!(lights.punctual[3].area[2], 0.82);
        for (i, page) in layout.pages[1..].iter().enumerate() {
            let i = i as u32;
            assert_eq!(page.viewport, [i % 4 * 511, 2048 + i / 4 * 511, 511, 511]);
        }
    }

    #[test]
    fn shadow_pages_require_stable_packing_and_an_exact_projection_match() {
        let mut lights = with_sun(vec![
            shadow_light(LightKind::Spot, Vec3::NEG_Z, 0.45),
            shadow_light(LightKind::Point, Vec3::Y, 0.4),
            shadow_light(LightKind::Spot, Vec3::NEG_Z, 0.45),
        ]);
        let previous = Layout::new(4096, &mut lights);
        lights.punctual[0].pos_kind[0] -= 0.1;
        lights.punctual[2].dir_range[0] += 0.01;
        let mut next = Layout::new(4096, &mut lights);
        assert!(next.has_clean_pages(&previous));
        let dirty = next
            .pages
            .iter()
            .zip(&previous.pages)
            .enumerate()
            .filter_map(|(i, (a, b))| (a != b).then_some(i))
            .collect::<Vec<_>>();
        assert_eq!(dirty, [1, 8]);
        next.pages.swap(1, 8);
        assert!(!next.has_clean_pages(&previous));
        next.pages.pop();
        assert!(!next.has_clean_pages(&previous));
        lights.punctual[1].pos_kind[0] += 0.1;
        lights.shadow_vp = Mat4::from_translation(Vec3::X);
        assert!(!Layout::new(4096, &mut lights).has_clean_pages(&previous));
    }

    #[test]
    fn rigid_shadow_invalidation_only_accepts_bound_preserving_model_changes() {
        let mut point = shadow_light(LightKind::Point, Vec3::Y, 0.5);
        point.pos_kind[..3].fill(0.);
        let mut lights = with_sun(vec![point]);
        lights.shadow_enabled = false;
        let layout = Layout::new(256, &mut lights);
        let caster = |pos| Caster {
            object_key: 42,
            rigid_bounds: Some(([-0.25; 3], [0.25; 3])),
            model: Mat4::from_translation(pos),
            mesh: AssetUid::deterministic("falx.test", "shadow_caster"),
            version: 1,
            skin: None,
            submesh: 0,
            cull: gfx::CullMode::Back,
            dynamic_stamp: None,
        };
        let update = |old: Caster, new: Caster| layout.update_from(&layout, &[new], &[old], true);
        let start = || caster(Vec3::X * 3.);
        let moved = || caster(Vec3::NEG_Z * 3.);
        assert_eq!(
            update(start(), moved()),
            PageUpdate::Partial(vec![true, false, false, false, false, true])
        );
        assert_eq!(update(start(), start()), PageUpdate::Reuse);
        assert_eq!(
            update(caster(Vec3::Y * 30.), caster(Vec3::Z * 25.)),
            PageUpdate::Reuse
        );
        assert_eq!(
            layout.update_from(&layout, &[moved()], &[start()], false),
            PageUpdate::Full
        );
        assert_eq!(
            layout.update_from(&layout, &[], &[start()], true),
            PageUpdate::Full
        );
        for change in 0..10 {
            let mut a = start();
            let mut b = moved();
            match change {
                0 => b.object_key += 1,
                1 => b.version += 1,
                2 => b.submesh += 1,
                3 => b.cull = gfx::CullMode::Front,
                4 => b.dynamic_stamp = Some(1),
                5 => {
                    b.skin = Some(crate::render::skinning::SkinPose(
                        vec![Mat4::IDENTITY].into(),
                    ))
                }
                6 => b.rigid_bounds = None,
                7 => {
                    a.rigid_bounds = Some(([1.; 3], [-1.; 3]));
                    b.rigid_bounds = a.rigid_bounds;
                }
                8 => b.model.w_axis.x = f32::INFINITY,
                _ => b.mesh = AssetUid::deterministic("falx.test", "other_mesh"),
            }
            assert_eq!(update(a, b), PageUpdate::Full, "change {change}");
        }
        let mut hinge = caster(Vec3::ZERO);
        hinge.rigid_bounds = Some(([2.5, -0.25, -0.25], [3.5, 0.25, 0.25]));
        let mut swung = caster(Vec3::ZERO);
        swung.rigid_bounds = hinge.rigid_bounds;
        swung.model = Mat4::from_rotation_y(std::f32::consts::FRAC_PI_2);
        assert_eq!(
            update(hinge, swung),
            PageUpdate::Partial(vec![true, false, false, false, false, true])
        );
        let batch = |axis: Vec3| {
            (0..512)
                .map(|object_key| Caster {
                    object_key,
                    ..caster(axis * 30.)
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            layout.update_from(&layout, &batch(Vec3::Y), &batch(Vec3::Z), true),
            PageUpdate::Full
        );
    }

    #[test]
    fn spot_shadow_projection_matches_lookup_and_preserves_filter_margin() {
        for dir in [
            -Vec3::Z,
            Vec3::Y,
            -Vec3::Y,
            Vec3::new(0.1, -0.99, 0.02).normalize(),
            Vec3::new(-0.83, -0.55, 0.49).normalize(),
        ] {
            for outer in [0.15, 0.6, std::f32::consts::FRAC_PI_3] {
                let mut lights = with_sun(vec![shadow_light(LightKind::Spot, dir, outer)]);
                lights.shadow_enabled = false;
                let atlas = Layout::new(1024, &mut lights);
                assert_eq!(atlas.pages.len(), 1);
                let page = atlas.pages[0];
                let light = &lights.punctual[0];
                let [pitch, near, scale, bias] = light.area;
                assert_eq!(page.viewport, [0, 1024, 682, 682]);
                assert_eq!(page.eye, Vec3::from_slice(&light.pos_kind));
                assert_eq!(page.forward, dir);
                assert_eq!(near, page.near);
                assert!(scale < 0. && bias == 0.0015);
                let hint = if dir.y.abs() > 0.98 { Vec3::Z } else { Vec3::Y };
                let right = dir.cross(hint).normalize();
                let up = right.cross(dir);
                for tangent in [right, -right, up, -up, (right + up).normalize()] {
                    let ray = dir + tangent * outer.tan();
                    let delta = ray * 3.;
                    let ndc = page.matrix.project_point3(page.eye + delta);
                    let axial = delta.dot(dir);
                    let z = (1. - near / axial) / (1. - near / page.far);
                    let x = delta.dot(right) * scale.abs() / axial;
                    let y = delta.dot(up) * scale.abs() / axial;
                    assert!(ndc.abs_diff_eq(Vec3::new(x, y, z), 1e-5));
                    assert!((ndc.truncate().length() - 0.82).abs() < 1e-5);
                    let u = (0.5 + 0.5 * ndc.x) * pitch;
                    let v = (0.5 - 0.5 * ndc.y) * pitch;
                    for c in [u, v] {
                        assert!(c.min(pitch - c) > pitch * 0.08 + 1.);
                    }
                }
                let frustum = CullFrustum::from_view_proj(
                    page.matrix,
                    page.eye,
                    dir,
                    near,
                    page.far,
                    false,
                    None,
                );
                for (distance, visible) in [(near * 0.5, false), (1., true), (11., false)] {
                    let p = page.eye + dir * distance;
                    assert_eq!(frustum.test_world_aabb(p.to_array(), [0.; 3]), visible);
                }
                let outside = page.eye + dir + right * (1.2 / scale.abs());
                assert!(!frustum.test_world_aabb(outside.to_array(), [0.; 3]));
            }
        }
    }

    #[test]
    fn spot_shadow_extremes_remain_finite_and_unshadowed_lights_keep_their_data() {
        let mut off = shadow_light(LightKind::Spot, Vec3::X, 0.6);
        off.color_intensity[3] = 0.;
        let mut rect = shadow_light(LightKind::Rect, Vec3::Z, 0.6);
        rect.color_intensity[3] = 0.;
        rect.area = [1., 2., 3., 4.];
        let mut lights = with_sun(vec![
            off,
            shadow_light(LightKind::Spot, -Vec3::Y, 0.),
            rect,
            shadow_light(LightKind::Spot, Vec3::Y, std::f32::consts::FRAC_PI_2),
        ]);
        let layout = Layout::new(256, &mut lights);
        assert_eq!(layout.pages.len(), 1 + 1 + 6);
        assert!(layout.pages.iter().all(|p| p.matrix.is_finite()));
        assert_eq!(lights.punctual[1].color_intensity[3], 1.);
        assert_eq!(lights.punctual[2].area, [1., 2., 3., 4.]);
        assert_eq!(lights.punctual[3].color_intensity[3], 2.);
    }

    #[test]
    fn local_tiles_never_shrink_the_sun_or_exceed_device_limits() {
        for size in [256, 511, 512, 1024, 2048, 4096] {
            for lights in 0..=MAX_PUNCTUAL_LIGHTS as u32 {
                let old_cols = ((6 * lights) as f32).sqrt().ceil().max(1.) as u32;
                let old_pitch = size / old_cols;
                let old_height = size + (6 * lights).div_ceil(old_cols) * old_pitch;
                for spots in 0..=lights {
                    let faces = spots + 6 * (lights - spots);
                    let (cols, pitch, height) = grid(size, lights, faces);
                    assert!(pitch >= old_pitch && height <= old_height && height <= 8192);
                    assert_eq!(height == size, faces == 0);
                    assert!(cols * ((height - size) / pitch) >= faces);
                    assert_eq!(size / pitch, cols);
                }
            }
        }
    }

    #[test]
    fn cube_face_projection_matches_shadow_lookup_at_a_corner() {
        let mut lights = with_sun(vec![shadow_light(LightKind::Point, -Vec3::Z, 0.6)]);
        let a = Layout::new(2048, &mut lights);
        let p = &lights.punctual[0];
        let [pitch, near, scale, _] = p.area;
        let center = Vec3::from_slice(&p.pos_kind);
        for (i, dir) in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z]
            .into_iter()
            .enumerate()
        {
            let up = if dir.y == 0. { Vec3::Y } else { Vec3::Z };
            let point = center + dir * 3. + up * 2.95 + dir.cross(up) * 2.9;
            let page = a.pages[i + 1];
            let projected = page.matrix.project_point3(point);
            let z = (1. - near / 3.) / (1. - near / 10.);
            assert!(
                projected.abs_diff_eq(Vec3::new(scale * 2.9 / 3., scale * 2.95 / 3., z), 1.0e-5)
            );
            assert_eq!(page.viewport[2], pitch as u32);
            assert_eq!(page.viewport[0], (i as u32 % 3) * pitch as u32);
            assert!(page.viewport[1] >= 2048);
        }
    }

    #[test]
    fn directional_shadow_page_eye_tracks_offset_scene_center() {
        let center = Vec3::new(100.0, 2.0, -50.0);
        let sun_dir = Vec3::new(0.0, 1.0, 0.0);
        let sun_eye = center + sun_dir * 20.0;
        let light_view = crate::render::features::look_at_rh(sun_eye, center, Vec3::Z);
        let light_proj =
            crate::render::features::orthographic_rh_zo(-12.0, 12.0, -12.0, 12.0, 0.5, 60.0);
        let mut lights = PackedLights {
            shadow_enabled: true,
            shadow_vp: light_proj * light_view,
            shadow_bias: 0.002,
            sun_color: Vec3::ONE,
            sun_radius: 0.0,
            sun_dir,
            sun_eye,
            sun_baked: 0.0,
            punctual: Vec::new(),
        };
        let layout = Layout::new(1024, &mut lights);
        let dir_page = layout.pages[0];
        assert_eq!(dir_page.eye, sun_eye);
        let frustum = CullFrustum::from_view_proj(
            dir_page.matrix,
            dir_page.eye,
            dir_page.forward,
            dir_page.near,
            dir_page.far,
            dir_page.orthographic,
            None,
        );
        assert!(frustum.test_world_aabb(center.to_array(), [1.0, 1.0, 1.0]));
        assert!((frustum.view_depth(center.to_array()) - 20.0).abs() < 1e-4);
    }
}
