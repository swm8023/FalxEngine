//! Projective views for mirrors and lenses. Render visible apertures once in
//! linear radiance onto RenderGraph transient textures so unused captures are culled
//! and their depth buffers become Memoryless automatically.
pub mod optics;

use crate::foundation::Result;
use crate::foundation::math::{Mat4, Vec2, Vec3, Vec4};
use crate::render::features::{
    BackgroundDraws, DEPTH, DeferredForwardDraw, ForwardDraw, PipelineExecEnv, RenderFeature,
    SCENE_COLOR, SceneTextures, ViewBuildContext,
};
use crate::render::graph::{
    AttachmentAccess, RenderGraph, ResourceStateFlags, RgHandle, RgTextureDesc, TextureTag,
};
use crate::render::pbr::{PbrDrawItem, PbrPass};
use std::collections::HashMap;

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
}

impl View {
    pub fn diverging(&self) -> Option<Self> {
        let mut far = self.clone();
        far.view_proj = far.far_field.take()?;
        far.capture.y = 1.;
        Some(far)
    }

    pub fn visible(&self, pass: &PbrPass, object: &PbrDrawItem) -> bool {
        let Some((_, mesh)) = pass.assets.get_mesh(object.mesh) else {
            return true;
        };
        ObjectClip::new(self.view_proj, object.model, Some(self.plane))
            .visible(mesh.aabb_min, mesh.aabb_max)
    }
}

/// Camera half spaces transformed into mesh coordinates once per draw item.
/// Use the actual jittered / cropped view so both the depth and colour passes
/// reject the same geometry, even for oblique and mirrored projections.
pub(crate) struct ObjectClip {
    frustum: [Vec4; 6],
    plane: Option<Vec4>,
}

impl ObjectClip {
    pub(crate) fn new(view_proj: Mat4, model: Mat4, plane: Option<Vec4>) -> Self {
        let clip = (view_proj * model).transpose();
        let [x, y, z, w] = [clip.x_axis, clip.y_axis, clip.z_axis, clip.w_axis];
        Self {
            frustum: [w + x, w - x, w + y, w - y, z, w - z],
            plane: plane.map(|p| model.transpose() * p),
        }
    }

    pub(crate) fn visible(&self, min: [f32; 3], max: [f32; 3]) -> bool {
        let lo = Vec3::from_array(min);
        let hi = Vec3::from_array(max);
        if !lo.cmple(hi).all() {
            return true;
        }
        let center = ((lo + hi) * 0.5).extend(1.);
        let extent = (hi - lo) * 0.5;
        let outside = |n: Vec4| n.dot(center) + n.truncate().abs().dot(extent) < -0.0001;
        !self.plane.is_some_and(outside) && !self.frustum.into_iter().any(outside)
    }
}

#[derive(Default)]
pub struct Captures {
    pub views: Vec<View>,
    pub surfaces: HashMap<u64, usize>,
    pub lenses: HashMap<(u64, usize), usize>,
}

#[derive(Clone, Copy)]
pub enum Camera<'a> {
    Primary(&'a Captures),
    Capture(&'a View),
}

pub struct PlanarPassBatch {
    pub color: RgHandle<TextureTag>,
    pub depth: RgHandle<TextureTag>,
    pub clip_depth: bool,
    pub clear: [f32; 4],
    pub visibility: Vec<ForwardDraw>,
    pub opaque: Vec<DeferredForwardDraw>,
    pub background: BackgroundDraws,
}

fn to_world(model: Mat4, local: Vec4) -> Option<Vec4> {
    let p = model.inverse().transpose() * local;
    let p = p / p.truncate().length();
    p.is_finite().then_some(p)
}

fn reflection(p: Vec4) -> Mat4 {
    let v = p.truncate().extend(0.) * 2.;
    Mat4::IDENTITY - Mat4::from_cols(v * p.x, v * p.y, v * p.z, v * p.w)
}

fn footprint(local: Vec4, mvp: Mat4, lo: [f32; 3], hi: [f32; 3]) -> Option<(Vec2, Vec2)> {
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

fn crop(t: Vec4) -> Mat4 {
    Mat4::from_cols(
        Vec4::X * t.x,
        -Vec4::Y * t.y,
        Vec4::Z,
        Vec4::new(t.x + t.z * 2. - 1., 1. - t.y - t.w * 2., 0., 1.),
    )
}

pub fn prepare_captures(
    pass: &PbrPass,
    vp: Mat4,
    size: [u32; 2],
    lenses: &[optics::Lens],
) -> Captures {
    let mut result = Captures::default();
    let eye = Vec3::from_array(pass.camera.eye).extend(1.);
    let mut regions: Vec<(Vec4, Vec2, Vec2)> = Vec::new();
    for obj in &pass.objects {
        let Some(local) = obj.reflection_plane.map(Vec4::from_array) else {
            continue;
        };
        let Some(plane) = to_world(obj.model, local) else {
            continue;
        };
        if plane.dot(eye) <= 0.001 {
            continue;
        }
        let Some((_, mesh)) = pass.assets.get_mesh(obj.mesh) else {
            continue;
        };
        let Some((min, max)) = footprint(local, vp * obj.model, mesh.aabb_min, mesh.aabb_max)
        else {
            continue;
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
    }
    let pixels = Vec2::new(size[0] as f32, size[1] as f32);
    let forward = (Vec3::from_array(pass.camera.look_at) - eye.truncate()).normalize_or_zero();
    let viewport = |min: Vec2, max: Vec2, guard: Vec2| -> (Vec4, [u32; 2]) {
        let start = ((min * pixels - guard) / 64.).floor() * 64.;
        let end = ((max * pixels + guard) / 64.).ceil() * 64.;
        let span = end - start;
        let resolution = [
            size[0].min(span.x.max(1.) as u32),
            size[1].min(span.y.max(1.) as u32),
        ];
        let scale = pixels / span;
        let shift = -start / span;
        (Vec4::new(scale.x, scale.y, shift.x, shift.y), resolution)
    };
    for (plane, min, max) in regions {
        let (transform, resolution) = viewport(min, max, Vec2::splat(0.14 * pixels.y));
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
            view_proj: crop(transform) * vp * reflected,
            resolution,
            color_handle: None,
            depth_handle: None,
        });
    }
    for lens in lenses {
        let Some((min, max)) = footprint(lens.local_plane(), vp * lens.model, lens.min, lens.max)
        else {
            continue;
        };
        let Some(image) = lens.projection(vp, eye.truncate(), pass.camera.far) else {
            continue;
        };
        let index = result.views.len();
        result.lenses.insert(lens.slot, index);
        let guard = (max - min) * pixels * 0.075 + Vec2::splat(4.);
        let (transform, resolution) = viewport(min, max, guard);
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
        });
    }
    result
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

/// RenderFeature scheduling `PlanarDepth` / `PlanarOpaque` / `PlanarBackground` passes
/// inside nested RenderGraph scopes.
pub struct PlanarFeature;

impl Captures {
    /// A diverging lens needs two projections but still writes one capture.
    pub(super) fn prepare_batches(
        &self,
        clip_depth: bool,
        clear: [f32; 4],
        mut prep: impl FnMut(&View) -> Result<super::forward::PreparedForward>,
    ) -> Result<Vec<PlanarPassBatch>> {
        let mut batches = Vec::with_capacity(self.views.len());
        for pv in &self.views {
            let mut prepared = prep(pv)?;
            if let Some(diverging) = pv.diverging() {
                let mut far = prep(&diverging)?;
                prepared.visibility_draws.extend(far.visibility_draws);
                prepared.opaque_draws.extend(far.opaque_draws);
                far.background
                    .transparent
                    .extend(prepared.background.transparent);
                prepared.background = far.background;
            }
            if let (Some(color), Some(depth_h)) = (pv.color_handle, pv.depth_handle) {
                batches.push(PlanarPassBatch {
                    color,
                    depth: depth_h,
                    clip_depth,
                    clear,
                    visibility: prepared.visibility_draws,
                    opaque: prepared.opaque_draws,
                    background: prepared.background,
                });
            }
        }
        Ok(batches)
    }
}

/// Explicit per-view planar mirror & lens capture culling + RG handle allocation,
/// invoked during `ViewPrepare` before unified draw collection.
pub(crate) fn prepare_view_captures(
    graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
    view: &mut ViewBuildContext<'_>,
    scene: &mut SceneTextures,
    lenses: &[optics::Lens],
) {
    let mut captures = prepare_captures(view.pass, view.view_proj, view.size, lenses);
    scene.planar_colors = allocate_planar_handles(graph, &mut captures);
    view.prepared.planar_captures = captures;
}

impl RenderFeature for PlanarFeature {
    fn name(&self) -> &'static str {
        "PlanarFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        if view.prepared.planar_batches.is_empty() {
            return Ok(());
        }
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let batches = std::mem::take(&mut view.prepared.planar_batches);
        graph.with_scope("PlanarCaptures", |g| -> Result<()> {
            for (idx, batch) in batches.into_iter().enumerate() {
                if batch.clip_depth {
                    let vis = batch.visibility;
                    let mut p = g.add_raster_pass(format!("PlanarDepth_{idx}"));
                    crate::render::skinning::read_vertices(&mut p);
                    p.use_depth_stencil(batch.depth, AttachmentAccess::WriteClear(1.0));
                    p.execute(move |ctx| {
                        let rp = ctx.render_pass()?;
                        for d in &vis {
                            d.record(rp);
                        }
                        Ok(())
                    });
                }
                {
                    let draws = batch.opaque;
                    let mut p = g.add_raster_pass(format!("PlanarOpaque_{idx}"));
                    crate::render::skinning::read_vertices(&mut p);
                    let shadow_tok =
                        p.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
                    p.use_color_target(0, batch.color, AttachmentAccess::WriteClear(batch.clear));
                    if batch.clip_depth {
                        p.use_depth_readonly(batch.depth);
                    } else {
                        p.use_depth_stencil(batch.depth, AttachmentAccess::WriteClear(1.0));
                    }
                    p.execute(move |ctx| {
                        let device = ctx.device();
                        let (rp, res, env) = ctx.split_raster_resources_and_env()?;
                        let shadow_view = res.texture_srv(shadow_tok)?;
                        super::forward::record_deferred_draws(
                            device,
                            rp,
                            env,
                            &draws,
                            shadow_view,
                            None,
                            None,
                            None,
                            None,
                            None,
                            &[],
                        )
                    });
                }
                if batch.background.sky.is_some() || !batch.background.transparent.is_empty() {
                    let sky = batch.background.sky;
                    let transparent: Vec<_> = batch
                        .background
                        .transparent
                        .into_iter()
                        .map(|(_, d)| d)
                        .collect();
                    let mut p = g.add_raster_pass(format!("PlanarBackground_{idx}"));
                    let shadow_tok =
                        p.read_texture(scene.shadow_atlas, ResourceStateFlags::SHADER_READ_PS);
                    p.use_color_target(0, batch.color, AttachmentAccess::ReadModifyWrite);
                    p.use_depth_readonly(batch.depth);
                    p.execute(move |ctx| {
                        if let Some(d) = sky.as_ref() {
                            super::record_sky_draw(ctx, d)?;
                        }
                        let device = ctx.device();
                        let (rp, res, env) = ctx.split_raster_resources_and_env()?;
                        let shadow_view = res.texture_srv(shadow_tok)?;
                        super::forward::record_deferred_draws(
                            device,
                            rp,
                            env,
                            &transparent,
                            shadow_view,
                            None,
                            None,
                            None,
                            None,
                            None,
                            &[],
                        )
                    });
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::math::Quat;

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
    fn local_plane_follows_translated_rotated_scaled_receiver() {
        let model = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 0.25, 3.),
            Quat::from_rotation_z(0.7),
            Vec3::new(-8., 1., 5.),
        );
        let p = to_world(model, Vec4::new(0., 1., 0., -2.)).unwrap();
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
