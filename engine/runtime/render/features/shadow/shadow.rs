//! A view's sunlight and local shadow cubes share one sampled depth atlas.
//! The top square belongs to the sun. All local faces below it have the same
//! pitch. This also works at WebGPU's baseline 16 sampled textures per stage.
use crate::fileloader::uid::AssetUid;
use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec3};
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    PackedLights, PipelineExecEnv, RenderFeature, SHADOW_DEPTH, SceneTextures, ViewBuildContext,
    look_at_rh, submit_renderer_list_with_group0,
};
use crate::render::graph::{
    AttachmentAccess, RenderGraph, RendererListCullPolicy, ResourceStateFlags, RgPersistentTexture,
    RgTextureDesc,
};
use crate::render::pbr::matrix_bytes;
use crate::render::scene_draw::{CullFrustum, CullViewId, RendererListFilter};
use crate::rhi::{gfx, gpu};

/// Exact inputs which can change depth. Camera jitter, radiance, flicker and
/// non-WPO material edits do not invalidate static casters.
#[derive(PartialEq)]
pub struct Caster {
    pub skin: Option<crate::render::skinning::SkinPose>,
    pub model: Mat4,
    pub mesh: AssetUid,
    pub version: u64,
    pub submesh: usize,
    pub both: bool,
    /// Dynamic hash covering WPO time/wind and AlphaClip texture versions (None for static rigid opaque).
    pub dynamic_stamp: Option<u64>,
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

fn grid(size: u32, cubes: u32) -> (u32, u32, u32) {
    let faces = cubes * 6;
    let columns = (faces as f32).sqrt().ceil().max(1.) as u32;
    let pitch = size / columns;
    (columns, pitch, size + faces.div_ceil(columns) * pitch)
}

impl Layout {
    fn new(size: u32, lights: &mut PackedLights) -> Self {
        let count = lights
            .punctual
            .iter()
            .filter(|p| p.color_intensity[3] > 0.)
            .count();
        let (columns, pitch, height) = grid(size, count as u32);
        let mut pages = Vec::with_capacity(count * 6 + 1);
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
            let bias = light.area[0];
            let scale: f32 = 0.82;
            let proj = glam::camera::rh::proj::directx::perspective(
                2. * (1. / scale).atan(),
                1.,
                near,
                far,
            );
            light.color_intensity[3] = (face + 1) as f32;
            light.area = [pitch as f32, near, scale, bias];
            for dir in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z, -Vec3::Z] {
                let up = if dir.y == 0. { Vec3::Y } else { Vec3::Z };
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
    pub had_draws: bool,
}

impl Atlas {
    pub fn size(&self) -> [u32; 2] {
        self.layout.size
    }
}

pub struct Tile {
    pub viewport: [u32; 4],
    pub matrix: Mat4,
    pub frustum: CullFrustum,
    pub uniform: gfx::Buffer,
    pub cull_view_id: Option<CullViewId>,
}

pub struct Update {
    pub tiles: Vec<Tile>,
    pub fresh: bool,
    pub had_draws: bool,
}

impl Atlas {
    pub(crate) fn prepare(
        device: &dyn gpu::Device,
        old: Option<&Self>,
        size: u32,
        lights: &mut PackedLights,
        casters: Vec<Caster>,
        resources: &mut DrawResources,
    ) -> Result<(Self, Option<Update>)> {
        let layout = Layout::new(size, lights);
        let desc = RgTextureDesc::d2(layout.size[0], layout.size[1], SHADOW_DEPTH);
        let (persistent, changed, fresh, prev_had_draws) =
            if let Some(old) = old.filter(|a| a.layout.size == layout.size) {
                (
                    old.persistent.clone(),
                    old.layout != layout || old.casters != casters,
                    false,
                    old.had_draws,
                )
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
                    RgPersistentTexture::new(
                        texture,
                        view,
                        desc,
                        ResourceStateFlags::SHADER_READ_PS,
                    ),
                    true,
                    true,
                    false,
                )
            };
        let atlas = Self {
            persistent,
            layout,
            casters,
            had_draws: prev_had_draws,
        };
        if !changed {
            return Ok((atlas, None));
        }
        let mut tiles = Vec::with_capacity(atlas.layout.pages.len());
        for page in &atlas.layout.pages {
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
        let shadow_pipe = view.shader_index.shadow_default_key(false);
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
        for (idx, tile) in update.tiles.iter().enumerate() {
            if let Some(cull_id) = tile.cull_view_id {
                let reg = view.create_renderer_list(
                    &mut scope,
                    &format!("ShadowTile_{idx}"),
                    RendererListFilter::shadow(cull_id),
                );
                if !reg.is_empty() {
                    any_draws = true;
                }
                registered.push((tile.viewport, tile.uniform.clone(), reg.handle));
            }
        }
        view.prepared.shadow_had_draws = any_draws;

        let cull_policy = if update.fresh || update.had_draws {
            RendererListCullPolicy::KeepPassIfEmpty
        } else {
            RendererListCullPolicy::CullPassIfEmpty
        };

        let mut pass = scope.add_raster_pass("ShadowMap");
        crate::render::skinning::read_vertices(&mut pass);
        pass.use_depth_stencil(scene.shadow_atlas, AttachmentAccess::WriteClear(1.0));
        let mut tile_tokens = Vec::with_capacity(registered.len());
        for (viewport, uniform, handle) in registered {
            let tok = pass.use_renderer_list(handle, cull_policy);
            tile_tokens.push((viewport, uniform, tok));
        }

        pass.execute(move |ctx| {
            let Some(pipe_key) = shadow_pipe else {
                return Ok(());
            };
            for (viewport, uniform, tok) in &tile_tokens {
                let Some(list_id) = ctx.renderer_list_id(*tok)? else {
                    continue;
                };
                {
                    let rp = ctx.render_pass()?;
                    rp.set_viewport(*viewport);
                    rp.set_scissor(*viewport);
                }
                submit_renderer_list_with_group0(ctx, list_id, pipe_key, |ctx, g0_pipe| {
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
    use crate::render::features::{MAX_PUNCTUAL_LIGHTS, PackedPunctual};

    #[test]
    fn local_tiles_never_shrink_the_sun_or_exceed_device_limits() {
        for size in [256, 511, 2048, 4096] {
            for count in 0..=MAX_PUNCTUAL_LIGHTS as u32 {
                let (cols, pitch, height) = grid(size, count);
                assert!(cols * pitch <= size && height <= 8192 && pitch > 0);
                assert_eq!(height == size, count == 0);
                assert!(cols * ((height - size) / pitch) >= count * 6);
                assert_eq!(size / pitch, cols);
            }
        }
    }

    #[test]
    fn cube_face_projection_matches_shadow_lookup_at_a_corner() {
        let mut lights = PackedLights {
            shadow_enabled: true,
            shadow_vp: Mat4::IDENTITY,
            shadow_bias: 0.,
            sun_color: Vec3::ONE,
            sun_radius: 0.,
            sun_dir: Vec3::Y,
            sun_eye: Vec3::Y * 20.0,
            sun_baked: 0.,
            punctual: vec![PackedPunctual {
                pos_kind: [-3.5, 2.3, 7.5, 1.],
                dir_range: [0., 0., -1., 10.],
                color_intensity: [1.; 4],
                cone_params: [0., 0., 0.13, 0.],
                area: [0.; 4],
            }],
        };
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
