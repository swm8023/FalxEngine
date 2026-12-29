//! Projective views for mirrors and lenses. Render visible apertures once in
//! linear radiance onto RenderGraph transient textures so unused captures are culled
//! and their depth buffers become Memoryless automatically.
#[cfg(test)]
mod mirror_tests;
pub mod optics;

use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec2, Vec3, Vec4};
use crate::render::features::{
    DEPTH, PipelineExecEnv, RenderFeature, SCENE_COLOR, SceneTextures, ViewBuildContext,
    submit_renderer_list_with_group0,
};
use crate::render::graph::{
    AttachmentAccess, RenderGraph, RendererListCullPolicy, ResourceStateFlags, RgHandle,
    RgTextureDesc, TextureTag,
};
use crate::render::pbr::PbrPass;
use crate::render::scene_draw::{
    CullFrustum, CullViewDesc, CullViewId, CullViewKind, RendererListFilter,
};
use smallvec::SmallVec;
use std::collections::{HashMap, HashSet};

#[derive(Clone)]
pub struct View {
    pub plane: Vec4,
    pub transform: Vec4,
    pub eye: Vec3,
    pub forward: Vec3,
    pub receiver: Vec4,
    pub capture: Vec4,
    far_field: Option<Mat4>,
    pub excluded: Option<(u64, usize)>,
    pub view_proj: Mat4,
    pub resolution: [u32; 2],
    pub color_handle: Option<RgHandle<TextureTag>>,
    pub depth_handle: Option<RgHandle<TextureTag>>,
    pub cull_view_id: Option<CullViewId>,
    pub diverging_cull_view_id: Option<CullViewId>,
}

impl View {
    pub fn diverging(&self) -> Option<Self> {
        let mut far = self.clone();
        far.view_proj = far.far_field.take()?;
        far.capture.y = 1.;
        Some(far)
    }

    pub fn frustum(&self, near: f32, far: f32) -> CullFrustum {
        CullFrustum::from_view_proj(
            self.view_proj,
            self.eye,
            self.forward,
            near,
            far,
            false,
            Some(self.plane),
        )
    }
}

#[derive(Default)]
pub struct Captures {
    pub views: Vec<View>,
    pub surfaces: HashMap<u64, usize>,
    pub lenses: HashMap<(u64, usize), usize>,
}

fn to_world(model: Mat4, normal_to_world: Mat4, local: Vec4) -> Option<Vec4> {
    if !crate::render::sync::invertible(glam::Mat3::from_mat4(model)) {
        return None;
    }
    // For x' = Mx + t, the plane is (M^-T n, d - (M^-T n)·t).
    let normal = normal_to_world.transform_vector3(local.truncate());
    let p = normal.extend(local.w - normal.dot(model.w_axis.truncate()));
    let p = p / p.truncate().length();
    p.is_finite().then_some(p)
}

fn reflection(p: Vec4) -> Mat4 {
    let v = p.truncate().extend(0.) * 2.;
    Mat4::IDENTITY - Mat4::from_cols(v * p.x, v * p.y, v * p.z, v * p.w)
}

// Keep the lens aperture and its dispersion guard independent of mirror cropping.
fn lens_footprint(local: Vec4, mvp: Mat4, lo: [f32; 3], hi: [f32; 3]) -> Option<(Vec2, Vec2)> {
    let corners: [Vec4; 8] = std::array::from_fn(|i| {
        Vec4::new(
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
            1.,
        )
    });
    let mut points = Vec::with_capacity(12);
    for (i, &a) in corners.iter().enumerate() {
        for axis in [1, 2, 4] {
            if i & axis != 0 {
                continue;
            }
            let b = corners[i | axis];
            let da = local.dot(a);
            let db = local.dot(b);
            if (da - db).abs() > 1e-8 && da.min(db) <= 0.002 && da.max(db) >= -0.002 {
                points.push(mvp * a.lerp(b, (da / (da - db)).clamp(0., 1.)));
            } else if da.abs().max(db.abs()) < 0.002 {
                points.extend([mvp * a, mvp * b]);
            }
        }
    }
    let mut min = Vec2::ONE;
    let mut max = Vec2::ZERO;
    let mut extend = |c: Vec4| {
        let uv = Vec2::new(c.x, c.y) * (0.5 / c.w.max(1e-6)) + Vec2::splat(0.5);
        min = min.min(uv);
        max = max.max(uv);
    };
    for &a in &points {
        if a.z < 0. {
            continue;
        }
        extend(a);
        for &b in &points {
            if b.z < 0. {
                extend(a.lerp(b, a.z / (a.z - b.z)));
            }
        }
    }
    min = min.max(Vec2::ZERO);
    max = max.min(Vec2::ONE);
    min.cmplt(max).all().then_some((min, max))
}

// A plane cuts a box in at most six vertices. Each half-space can add one.
type Polygon = SmallVec<[Vec4; 12]>;

fn clip_polygon(polygon: &mut Polygon, plane: Vec4) {
    let Some(mut a) = polygon.last().copied() else {
        return;
    };
    let mut da = plane.dot(a);
    let mut clipped = Polygon::new();
    for &b in polygon.iter() {
        let db = plane.dot(b);
        if (da < 0. && db > 0.) || (da > 0. && db < 0.) {
            clipped.push(a.lerp(b, da / (da - db)));
        }
        if db >= 0. {
            clipped.push(b);
        }
        a = b;
        da = db;
    }
    *polygon = clipped;
}

fn footprint(local: Vec4, mvp: Mat4, lo: [f32; 3], hi: [f32; 3]) -> Option<(Vec2, Vec2)> {
    // Parameterize the plane along its strongest normal component. The four
    // corners stay in winding order even for a flat or negatively scaled mesh.
    let axis = local.truncate().abs().max_position();
    let u = (axis + 1) % 3;
    let v = (axis + 2) % 3;
    let mut polygon = Polygon::new();
    for (x, y) in [
        (lo[u], lo[v]),
        (hi[u], lo[v]),
        (hi[u], hi[v]),
        (lo[u], hi[v]),
    ] {
        let mut p = Vec4::W;
        p[u] = x;
        p[v] = y;
        p[axis] = -local.dot(p) / local[axis];
        polygon.push(p);
    }
    // Match the existing plane/mesh tolerance, including zero-thickness bounds.
    let mut n = Vec4::ZERO;
    n[axis] = local[axis].abs();
    clip_polygon(&mut polygon, n + Vec4::W * (0.002 - n[axis] * lo[axis]));
    clip_polygon(&mut polygon, -n + Vec4::W * (0.002 + n[axis] * hi[axis]));
    for p in &mut polygon {
        *p = mvp * *p;
    }
    // Clip in homogeneous space *before* taking extrema. At grazing angles,
    // vertices below the screen can project many screen widths to either side.
    let w = Vec4::W;
    for plane in [
        Vec4::Z,
        w - Vec4::Z,
        w + Vec4::X,
        w - Vec4::X,
        w + Vec4::Y,
        w - Vec4::Y,
    ] {
        clip_polygon(&mut polygon, plane);
    }
    let mut min = Vec2::ONE;
    let mut max = Vec2::ZERO;
    for p in polygon {
        let uv = Vec2::new(p.x, p.y) * (0.5 / p.w) + Vec2::splat(0.5);
        min = min.min(uv);
        max = max.max(uv);
    }
    min = min.max(Vec2::ZERO);
    max = max.min(Vec2::ONE);
    min.cmplt(max).all().then_some((min, max))
}

fn viewport(pixels: Vec2, start: Vec2, span: Vec2) -> (Vec4, [u32; 2]) {
    let resolution = span.min(pixels).max(Vec2::ONE);
    let scale = pixels / span;
    let shift = -start / span;
    (
        Vec4::new(scale.x, scale.y, shift.x, shift.y),
        [resolution.x as u32, resolution.y as u32],
    )
}

fn mirror_viewport(pixels: Vec2, min: Vec2, max: Vec2) -> (Vec4, [u32; 2]) {
    let extent = (max - min) * pixels;
    // sample_plane_tex limits its cone to 0.117 of each primary axis. Include
    // a bilinear/jitter margin and retain the existing normal distortion guard.
    let guard = Vec2::splat(0.14 * pixels.y);
    let filter = guard.max(pixels * 0.117 + Vec2::splat(2.));
    // Quantize the extent once. Snapping both ends independently resizes the
    // transient targets under a pure pan. Leave one pixel per side for rounding
    // the origin to a 2x2 derivative quad.
    // Opposite rounding of the two projected edges can move a constant extent
    // just above an exact bucket boundary. Allow a few ulps of the primary size.
    let stable_extent = extent - pixels * (4. * f32::EPSILON);
    let desired = ((stable_extent + filter * 2. + Vec2::splat(2.)) / 64.).ceil() * 64.;
    // On saturated axes retain the original overscan budget: increasing it
    // while the target is capped would reduce mirror sampling density.
    let overscan = ((stable_extent + guard * 2.) / 64.).ceil() * 64.;
    let span = desired.min(pixels.max(overscan));
    // The roughness pattern is seeded in capture texels. Prefer the coarsest
    // stable origin that fits inside the padding left by size quantization.
    let center = ((min + max) * pixels - span) * 0.5;
    let margin = Vec2::select(span.cmplt(desired), guard, filter);
    let slack = (span - extent) * 0.5 - margin;
    let mut start = (center * 0.5).round() * 2.;
    for grid in [4., 8., 16., 32., 64.] {
        let snapped = (center / grid).round() * grid;
        start = Vec2::select((snapped - center).abs().cmple(slack), snapped, start);
    }
    viewport(pixels, start, span)
}

fn crop(t: Vec4) -> Mat4 {
    Mat4::from_cols(
        Vec4::X * t.x,
        -Vec4::Y * t.y,
        Vec4::Z,
        Vec4::new(t.x + t.z * 2. - 1., 1. - t.y - t.w * 2., 0., 1.),
    )
}

/// Discovers planar mirrors and refractive lenses strictly within Stage 1's primary-visible set.
pub fn prepare_captures(
    pass: &PbrPass,
    raster_vp: Mat4,
    size: [u32; 2],
    lenses: &[optics::Lens],
    primary_visible: Option<&[u32]>,
) -> Captures {
    let mut result = Captures::default();
    let eye = Vec3::from_array(pass.camera.eye).extend(1.);
    // Mirrors are sampled in screen space and have no temporal history of
    // their own. Keep both the crop and reflected view on a stable pixel grid.
    // Refractive lenses still project through the jittered primary aperture.
    let mirror_vp = if pass.post_process.taa {
        let aspect = size[0] as f32 / size[1].max(1) as f32;
        pass.camera
            .viewport_projection(aspect, pass.orthographic_height)
            .view_projection()
    } else {
        raster_vp
    };
    let mut regions: Vec<(Vec4, Vec2, Vec2)> = Vec::new();
    let visible_set: Option<HashSet<u32>> = primary_visible
        .filter(|_| !lenses.is_empty())
        .map(|ids| ids.iter().copied().collect());

    let mut inspect_mirror = |obj: &crate::render::pbr::PbrDrawItem| {
        let Some(local) = obj.reflection_plane.map(Vec4::from_array) else {
            return;
        };
        let Some(plane) = to_world(obj.model, obj.normal_to_world, local) else {
            return;
        };
        if plane.dot(eye) <= 0.001 {
            return;
        }
        let Some((_, mesh)) = pass.assets.get_mesh(obj.mesh) else {
            return;
        };
        let Some((min, max)) =
            footprint(local, mirror_vp * obj.model, mesh.aabb_min, mesh.aabb_max)
        else {
            return;
        };
        let index = if let Some(i) = regions.iter().position(|r| r.0.abs_diff_eq(plane, 0.0001)) {
            regions[i].1 = regions[i].1.min(min);
            regions[i].2 = regions[i].2.max(max);
            i
        } else {
            regions.push((plane, min, max));
            regions.len() - 1
        };
        result.surfaces.insert(obj.object_key, index);
    };

    if let Some(ids) = primary_visible {
        for &idx in ids {
            if let Some(obj) = pass.objects.get(idx as usize) {
                inspect_mirror(obj);
            }
        }
    } else {
        for obj in pass.objects.iter() {
            inspect_mirror(obj);
        }
    }

    let pixels = Vec2::new(size[0] as f32, size[1] as f32);
    let forward = (Vec3::from_array(pass.camera.look_at) - eye.truncate()).normalize_or_zero();
    for (plane, min, max) in regions {
        let (transform, resolution) = mirror_viewport(pixels, min, max);
        let reflected = reflection(plane);
        result.views.push(View {
            plane,
            transform,
            eye: reflected.transform_point3(eye.truncate()),
            forward: reflected.transform_vector3(forward),
            capture: Vec4::new(-1., 1., 0., 0.),
            receiver: plane,
            excluded: None,
            far_field: None,
            view_proj: crop(transform) * mirror_vp * reflected,
            resolution,
            color_handle: None,
            depth_handle: None,
            cull_view_id: None,
            diverging_cull_view_id: None,
        });
    }
    for lens in lenses {
        if let Some(set) = &visible_set
            && !set.contains(&lens.object_index)
        {
            continue;
        }
        let Some((min, max)) = lens_footprint(
            lens.local_plane(),
            raster_vp * lens.model,
            lens.min,
            lens.max,
        ) else {
            continue;
        };
        let Some(image) = lens.projection(raster_vp, eye.truncate(), pass.camera.far) else {
            continue;
        };
        let index = result.views.len();
        result.lenses.insert(lens.slot, index);
        let guard = (max - min) * pixels * 0.075 + Vec2::splat(4.);
        let start = ((min * pixels - guard) / 64.).floor() * 64.;
        let end = ((max * pixels + guard) / 64.).ceil() * 64.;
        let (transform, resolution) = viewport(pixels, start, end - start);
        let upright = Mat4::from_scale(Vec3::new(1., -1., 1.)) * crop(transform);
        result.views.push(View {
            plane: image.plane,
            transform,
            eye: image.eye,
            forward: image.forward,
            capture: Vec4::new(
                -1.,
                if image.power < 0. { -1. } else { 1. },
                image.power,
                1.,
            ),
            receiver: image.center.extend(image.focal_length),
            excluded: Some(lens.slot),
            view_proj: upright * image.near_field,
            far_field: image.far_field.map(|far| upright * far),
            resolution,
            color_handle: None,
            depth_handle: None,
            cull_view_id: None,
            diverging_cull_view_id: None,
        });
    }
    result
}

/// Builds Stage 2 `CullViewDesc` entries for all discovered planar captures (and diverging far fields).
pub(crate) fn stage2_cull_descs(captures: &Captures, near: f32, far: f32) -> Vec<CullViewDesc> {
    let mut descs = Vec::with_capacity(captures.views.len());
    for (idx, pv) in captures.views.iter().enumerate() {
        descs.push(CullViewDesc::new(
            CullViewKind::PlanarCapture(idx as u16),
            pv.frustum(near, far),
        ));
        if let Some(div) = pv.diverging() {
            descs.push(CullViewDesc::new(
                CullViewKind::PlanarDiverging(idx as u16),
                div.frustum(near, far),
            ));
        }
    }
    descs
}

/// Assigns the Stage 2 `CullViewId`s returned by `ViewCull::append_views` back onto `Captures`.
pub(crate) fn assign_stage2_cull_ids(captures: &mut Captures, ids: &[CullViewId]) {
    let mut cursor = 0usize;
    for pv in &mut captures.views {
        if let Some(&id) = ids.get(cursor) {
            pv.cull_view_id = Some(id);
            cursor += 1;
        }
        if pv.far_field.is_some()
            && let Some(&far_id) = ids.get(cursor)
        {
            pv.diverging_cull_view_id = Some(far_id);
            cursor += 1;
        }
    }
}

/// Allocates virtual transient color/depth handles for each planar capture in the active RenderGraph.
pub fn allocate_planar_handles<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    captures: &mut Captures,
) -> Vec<RgHandle<TextureTag>> {
    let mut color_handles = Vec::with_capacity(captures.views.len());
    for (idx, view) in captures.views.iter_mut().enumerate() {
        let color = graph.create_texture(
            format!("PlanarColor_{idx}"),
            RgTextureDesc::d2(view.resolution[0], view.resolution[1], SCENE_COLOR),
        );
        let depth = graph.create_texture(
            format!("PlanarDepth_{idx}"),
            RgTextureDesc::d2(view.resolution[0], view.resolution[1], DEPTH),
        );
        view.color_handle = Some(color);
        view.depth_handle = Some(depth);
        color_handles.push(color);
    }
    color_handles
}

/// Schedules clipped depth, opaque shading, sky and transparent passes
/// inside nested RenderGraph scopes via `RendererList` handles.
pub struct PlanarFeature;

impl RenderFeature for PlanarFeature {
    fn name(&self) -> &'static str {
        "PlanarFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        if view.prepared.planar_captures.views.is_empty() {
            return Ok(());
        }
        let Some(pass_data) = view.prepared.view_pass_data.as_ref() else {
            return Ok(());
        };
        let clip_depth = pass_data.clip_depth;
        let user_globals_buf = pass_data.user_globals_buf.clone();
        let ibl = pass_data.ibl.clone();
        let clear = view.pass.clear;
        let capture_resources: Vec<_> = pass_data.planar_views.clone();
        let capture_views: Vec<_> = view.prepared.planar_captures.views.clone();
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();

        let mut g = graph.scope("PlanarCaptures");
        for (idx, (pv, res_data)) in capture_views
            .into_iter()
            .zip(capture_resources.into_iter())
            .enumerate()
        {
            let (Some(color), Some(depth_h), Some(near_cull)) =
                (pv.color_handle, pv.depth_handle, pv.cull_view_id)
            else {
                continue;
            };

            if clip_depth
                && let Some(near_depth_buf) = res_data.near_depth_buf.clone()
            {
                let near_reg = view.create_renderer_list(
                    &mut g,
                    &format!("PlanarDepth_{idx}"),
                    RendererListFilter::planar_depth(near_cull, pv.excluded),
                );
                let far_reg = pv
                    .diverging_cull_view_id
                    .zip(res_data.far_depth_buf.clone())
                    .map(|(far_cull, far_buf)| {
                        let reg = view.create_renderer_list(
                            &mut g,
                            &format!("PlanarDepthFar_{idx}"),
                            RendererListFilter::planar_depth(far_cull, pv.excluded),
                        );
                        (reg.handle, far_buf)
                    });

                let mut p = g.add_raster_pass(format!("PlanarDepth_{idx}"));
                crate::render::skinning::read_vertices(&mut p);
                p.use_depth_stencil(depth_h, AttachmentAccess::WriteClear(1.0));
                let near_tok =
                    p.use_renderer_list(near_reg.handle, RendererListCullPolicy::KeepPassIfEmpty);
                let far_tok = far_reg.map(|(h, buf)| {
                    (
                        p.use_renderer_list(h, RendererListCullPolicy::KeepPassIfEmpty),
                        buf,
                    )
                });
                let user_globals_depth = user_globals_buf.clone();
                p.execute(move |ctx| {
                    for (buf, tok) in std::iter::once((&near_depth_buf, near_tok))
                        .chain(far_tok.as_ref().map(|(t, b)| (b, *t)))
                    {
                        let Some(list_id) = ctx.renderer_list_id(tok)? else {
                            continue;
                        };
                        submit_renderer_list_with_group0(
                            ctx,
                            list_id,
                            |ctx, g0_pipe| {
                                ctx.build_named_bind_group(
                                    |env| env.pipelines[&g0_pipe].group0(),
                                    |_res, env, binder| {
                                        binder.bind_external_buffer("geometry", buf);
                                        crate::render::features::bind_v2_static_group0_tail(
                                            binder,
                                            Some(&user_globals_depth),
                                            env.globals,
                                        );
                                        Ok(())
                                    },
                                )
                            },
                        )?;
                    }
                    Ok(())
                });
            }

            let (near_grid, far_grid) = if clip_depth {
                let near = super::tiles::schedule(
                    &mut g,
                    view,
                    &format!("PlanarTiles_{idx}"),
                    pv.resolution,
                    depth_h,
                    pv.view_proj,
                    res_data.near_view_buf.clone(),
                )?;
                let far =
                    if let (Some(vp), Some(buf)) = (pv.far_field, res_data.far_view_buf.clone()) {
                        super::tiles::schedule(
                            &mut g,
                            view,
                            &format!("PlanarFarTiles_{idx}"),
                            pv.resolution,
                            depth_h,
                            vp,
                            buf,
                        )?
                    } else {
                        None
                    };
                (near, far)
            } else {
                (None, None)
            };
            let deferred =
                clip_depth && view.prepared.lighting == super::tiles::LightingPath::Deferred;
            let mrt = deferred.then(|| {
                super::forward::GBuffer::create(&mut g, pv.resolution, Some(idx))
            });
            let mut forward_only = Vec::new();
            let near_gbuffer_list_id;
            let far_gbuffer_list_id;
            {
                let (near_reg, extra) = view.frame_lists.register_opaque(
                    view.view_idx,
                    &mut g,
                    &format!("PlanarOpaque_{idx}"),
                    RendererListFilter::planar_opaque(near_cull, pv.excluded, clip_depth)
                        .with_color_format(SCENE_COLOR),
                    deferred,
                );
                near_gbuffer_list_id = near_reg.list_id;
                if let Some(extra) = extra {
                    forward_only.push((extra.handle, res_data.near_view_buf.clone()));
                }
                let far_reg = pv
                    .diverging_cull_view_id
                    .zip(res_data.far_view_buf.clone())
                    .map(|(far_cull, far_buf)| {
                        let (reg, extra) = view.frame_lists.register_opaque(
                            view.view_idx,
                            &mut g,
                            &format!("PlanarOpaqueFar_{idx}"),
                            RendererListFilter::planar_opaque(far_cull, pv.excluded, clip_depth)
                                .with_color_format(SCENE_COLOR),
                            deferred,
                        );
                        if let Some(extra) = extra {
                            forward_only.push((extra.handle, far_buf.clone()));
                        }
                        (reg.list_id, reg.handle, far_buf)
                    });
                far_gbuffer_list_id = far_reg.as_ref().map(|(id, _, _)| *id);
                let near_view_buf = res_data.near_view_buf.clone();
                let ibl_opaque = ibl.clone();
                let mut p = g.add_raster_pass(if deferred {
                    format!("PlanarGBuffer_{idx}")
                } else {
                    format!("PlanarOpaque_{idx}")
                });
                crate::render::skinning::read_vertices(&mut p);
                let near_tiles = near_grid
                    .filter(|_| !deferred)
                    .map(|h| p.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
                let far_tiles = far_grid
                    .filter(|_| !deferred)
                    .map(|h| p.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
                let shadow_tok = if let Some(mrt) = mrt {
                    let [gb_a, gb_b, gb_c, gb_d] = mrt.targets();
                    p.use_color_target(0, color, AttachmentAccess::WriteClear(clear));
                    p.use_color_target(1, gb_a, AttachmentAccess::WriteOverwrite);
                    p.use_color_target(2, gb_b, AttachmentAccess::WriteOverwrite);
                    p.use_color_target(3, gb_c, AttachmentAccess::WriteClear([0.; 4]));
                    p.use_color_target(4, gb_d, AttachmentAccess::WriteOverwrite);
                    None
                } else {
                    p.use_color_target(0, color, AttachmentAccess::WriteClear(clear));
                    Some(p.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS))
                };
                if deferred {
                    p.use_depth_readonly_stencil_write(depth_h);
                } else if clip_depth {
                    p.use_depth_readonly(depth_h);
                } else {
                    p.use_depth_stencil(depth_h, AttachmentAccess::WriteClear(1.0));
                }
                let near_tok =
                    p.use_renderer_list(near_reg.handle, RendererListCullPolicy::KeepPassIfEmpty);
                let far_tok = far_reg.map(|(_, h, buf)| {
                    (
                        p.use_renderer_list(h, RendererListCullPolicy::KeepPassIfEmpty),
                        buf,
                    )
                });
                let user_globals_opaque = user_globals_buf.clone();
                p.execute(move |ctx| {
                    for (vbuf, tok) in std::iter::once((&near_view_buf, near_tok))
                        .chain(far_tok.as_ref().map(|(t, b)| (b, *t)))
                    {
                        let Some(list_id) = ctx.renderer_list_id(tok)? else {
                            continue;
                        };
                        submit_renderer_list_with_group0(
                            ctx,
                            list_id,
                            |ctx, g0_pipe| {
                                let Some(shadow_tok) = shadow_tok else {
                                    return super::forward::bind_gbuffer(
                                        ctx,
                                        g0_pipe,
                                        vbuf,
                                        Some(&user_globals_opaque),
                                        &ibl_opaque,
                                        None,
                                    );
                                };
                                super::forward::bind_tiled_forward_group0(
                                    ctx,
                                    g0_pipe,
                                    vbuf,
                                    Some(&user_globals_opaque),
                                    if vbuf.same_resource(&near_view_buf) {
                                        near_tiles
                                    } else {
                                        far_tiles
                                    },
                                    &ibl_opaque,
                                    shadow_tok,
                                    None,
                                    None,
                                    None,
                                    None,
                                )
                            },
                        )?;
                    }
                    Ok(())
                });
            }

            if let Some(mrt) = mrt {
                let mut capture = scene.clone();
                capture.depth = depth_h;
                capture.scene_color_format = SCENE_COLOR;
                capture.scene_color = color;
                capture.size = pv.resolution;
                capture.screen_ao = None;
                capture.ssr_history = None;
                capture.velocity = None;
                capture.planar_colors.clear();
                super::forward::schedule_lighting(
                    &mut g,
                    view,
                    &capture,
                    [false; super::tiles::MAX_MIRRORS],
                    mrt,
                    near_grid,
                    res_data.near_view_buf.clone(),
                    ibl.clone(),
                    pv.view_proj,
                    &format!("PlanarLighting_{idx}"),
                    AttachmentAccess::ReadModifyWrite,
                    crate::render::DebugViewMode::Lit,
                    near_gbuffer_list_id,
                )?;
                if let (Some(vp), Some(buf), Some(far_id)) = (
                    pv.far_field,
                    res_data.far_view_buf.clone(),
                    far_gbuffer_list_id,
                ) {
                    super::forward::schedule_lighting(
                        &mut g,
                        view,
                        &capture,
                        [false; super::tiles::MAX_MIRRORS],
                        mrt,
                        far_grid,
                        buf,
                        ibl.clone(),
                        vp,
                        &format!("PlanarLightingFar_{idx}"),
                        AttachmentAccess::ReadModifyWrite,
                        crate::render::DebugViewMode::Lit,
                        far_id,
                    )?;
                }
            }

            {
                let sky = res_data.sky.clone();
                let far_reg = pv
                    .diverging_cull_view_id
                    .zip(res_data.far_view_buf.clone())
                    .map(|(far_cull, far_buf)| {
                        let reg = view.create_renderer_list(
                            &mut g,
                            &format!("PlanarTransparentFar_{idx}"),
                            RendererListFilter::planar_transparent(far_cull, pv.excluded),
                        );
                        (reg.handle, far_buf)
                    });
                let near_reg = view.create_renderer_list(
                    &mut g,
                    &format!("PlanarTransparent_{idx}"),
                    RendererListFilter::planar_transparent(near_cull, pv.excluded),
                );
                let policy = if sky.is_some() {
                    RendererListCullPolicy::KeepPassIfEmpty
                } else {
                    RendererListCullPolicy::CullPassIfEmpty
                };
                let near_view_buf = res_data.near_view_buf.clone();
                let ibl_bg = ibl.clone();
                let mut p = g.add_raster_pass(format!("PlanarBackground_{idx}"));
                crate::render::skinning::read_vertices(&mut p);
                let near_tiles =
                    near_grid.map(|h| p.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
                let far_tiles =
                    far_grid.map(|h| p.read_buffer(h, ResourceStateFlags::SHADER_READ_PS));
                let shadow_tok =
                    p.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
                p.use_color_target(0, color, AttachmentAccess::ReadModifyWrite);
                p.use_depth_readonly(depth_h);
                let extra: Vec<_> = forward_only
                    .into_iter()
                    .map(|(h, buf)| (p.use_renderer_list(h, policy), buf))
                    .collect();
                let far_tok = far_reg.map(|(h, buf)| (p.use_renderer_list(h, policy), buf));
                let near_tok = p.use_renderer_list(near_reg.handle, policy);

                let user_globals_bg = user_globals_buf.clone();
                p.execute(move |ctx| {
                    if let Some(d) = sky.as_ref() {
                        super::record_sky_draw(ctx, d)?;
                    }
                    // Finish unsupported opaque BRDFs at equal depth before blending.
                    // Diverging lenses submit far-field transparents before near-field.
                    for (vbuf, tok) in extra
                        .iter()
                        .chain(far_tok.iter())
                        .map(|(t, b)| (b, *t))
                        .chain(std::iter::once((&near_view_buf, near_tok)))
                    {
                        let Some(list_id) = ctx.renderer_list_id(tok)? else {
                            continue;
                        };
                        submit_renderer_list_with_group0(
                            ctx,
                            list_id,
                            |ctx, g0_pipe| {
                                super::forward::bind_tiled_forward_group0(
                                    ctx,
                                    g0_pipe,
                                    vbuf,
                                    Some(&user_globals_bg),
                                    if vbuf.same_resource(&near_view_buf) {
                                        near_tiles
                                    } else {
                                        far_tiles
                                    },
                                    &ibl_bg,
                                    shadow_tok,
                                    None,
                                    None,
                                    None,
                                    None,
                                )
                            },
                        )?;
                    }
                    Ok(())
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::math::Quat;
    use crate::render::scene_draw::ObjectClip;

    #[test]
    fn primary_clip_tests_complete_local_bounds_and_zero_to_one_depth() {
        let clip = ObjectClip::new(Mat4::IDENTITY, Mat4::IDENTITY, None);
        // Only the first of these two submeshes can be discarded.
        assert!(clip.visible([-2., -1., 0.], [2., 1., 1.]));
        assert!(!clip.visible([-2., -1., 0.], [-1.1, 1., 1.]));
        assert!(clip.visible([0.99, 0., 0.], [2., 1., 1.]));
        assert!(clip.visible([-1., 0., -0.1], [-1., 0., 0.]));
        assert!(!clip.visible([-1., 0., -0.1], [0., 0., -0.01]));
        assert!(!clip.visible([-1., 0., 1.01], [0., 0., 2.]));
        assert!(clip.visible([1.00001, 0., 0.], [2., 1., 1.]));
    }

    #[test]
    fn capture_and_primary_cull_independently_after_model_transform() {
        let plane = Vec4::new(0., 1., 0., -0.75);
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(-1., 0.25, 1.),
            Quat::IDENTITY,
            Vec3::new(0., 0.25, 0.),
        );
        let main = ObjectClip::new(Mat4::IDENTITY, model, None);
        let mirror = ObjectClip::new(reflection(plane), model, Some(plane));
        let lo = [-0.1, 1.2, 0.3];
        let hi = [0.1, 1.3, 0.7];
        assert!(main.visible(lo, hi));
        assert!(!mirror.visible(lo, hi));
        let lo = [-0.1, 3.5, 0.3];
        let hi = [0.1, 4., 0.7];
        assert!(!main.visible(lo, hi));
        assert!(mirror.visible(lo, hi));
    }

    #[test]
    fn affine_tiny_mirror_plane_matches_transformed_points() {
        let rotation = Quat::from_rotation_y(0.61);
        for sign in [1., -1.] {
            let scale = Vec3::new(1., 1., sign) * 0.0002;
            let model =
                Mat4::from_scale_rotation_translation(scale, rotation, Vec3::new(2., 3., 4.));
            let normal = Mat4::from_scale_rotation_translation(scale.recip(), rotation, Vec3::ZERO);
            let p = to_world(model, normal, Vec4::new(0., 0., 1., -2.)).unwrap();
            assert!(p.truncate().abs_diff_eq(rotation * Vec3::Z * sign, 1e-5));
            let point = model * Vec4::new(2.5, -1., 2., 1.);
            assert!(p.dot(point).abs() < 1e-5);
        }
        for x in [0., 1e-12, f32::INFINITY, f32::NAN] {
            let model = Mat4::from_scale(Vec3::new(x, 1., 1.));
            assert!(to_world(model, Mat4::IDENTITY, Vec4::Z).is_none());
        }
    }

    #[test]
    fn affine_local_plane_follows_translated_rotated_scaled_receiver() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 0.25, 3.),
            Quat::from_rotation_z(0.7),
            Vec3::new(-8., 1., 5.),
        );
        let normal = Mat4::from_mat3(glam::Mat3::from_mat4(model).inverse().transpose());
        let p = to_world(model, normal, Vec4::new(0., 1., 0., -2.)).unwrap();
        let point = model * Vec4::new(2.5, 2., -1., 1.);
        assert!(p.dot(point).abs() < 1e-5);
        let mirror = reflection(p);
        assert!((mirror * point).abs_diff_eq(point, 1e-5));
        let above = point + p.truncate().extend(0.);
        assert!((p.dot(mirror * above) + 1.).abs() < 1e-5);
        assert!((mirror * mirror).abs_diff_eq(Mat4::IDENTITY, 1e-5));
    }

    #[test]
    fn cropped_plane_lookup_preserves_clip_depth_and_winding() {
        let t = Vec4::new(1.35, 2.4, -0.02, -1.1);
        let point = Vec4::new(0.12, 0.24, 0.51, 1.);
        let plane = Vec4::new(0., 1., 0., -0.24);
        let view = crop(t) * reflection(plane);
        let c = view * point;
        assert!((c.x * 0.5 + 0.5 - ((point.x * 0.5 + 0.5) * t.x + t.z)).abs() < 1e-6);
        assert!((-c.y * 0.5 + 0.5 - ((point.y * 0.5 + 0.5) * t.y + t.w)).abs() < 1e-6);
        assert_eq!(c.z, point.z);
        assert!(view.determinant() > 0.);
    }

    #[test]
    fn footprint_clips_flat_mesh_and_rejects_offscreen_objects() {
        let plane = Vec4::new(0., 0., 1., -0.5);
        let lo = [-2., -0.5, 0.5];
        let hi = [0.5, 0.7, 0.5];
        let (a, b) = footprint(plane, Mat4::IDENTITY, lo, hi).unwrap();
        assert!(a.abs_diff_eq(Vec2::new(0., 0.25), 1e-6));
        assert!(b.abs_diff_eq(Vec2::new(0.75, 0.85), 1e-6));
        assert!(footprint(plane, Mat4::from_translation(Vec3::X * 4.), lo, hi).is_none());
    }
}
