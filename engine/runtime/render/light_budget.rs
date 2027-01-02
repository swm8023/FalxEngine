//! Camera-local selection before any consumer sees a PbrPass. Directly submitted
//! passes retain the shader-capacity fallback in features::budgeted_lights.
use super::pbr::{MAX_PUNCTUAL_LIGHTS, PbrLight};
use super::scene_draw::CullFrustum;
use super::{LightProxy, RenderCamera, RenderPipeline, RenderTarget, default_max_lights};
use crate::ecs::Entity;
use crate::fileloader::cooked::LightKind;
use crate::foundation::math::{Vec3, Vec4};
use smallvec::SmallVec;
use std::{cmp::Reverse, collections::HashMap, sync::atomic::Ordering};

struct Candidate<'a> {
    id: u64,
    light: &'a LightProxy,
    peak: f32,
    visible: bool,
    contribution: f32,
}

impl Candidate<'_> {
    // Never use the animated flicker phase or the input map's iteration order.
    fn rank(&self) -> (bool, Reverse<u32>, Reverse<u32>, bool, u64) {
        let data = &self.light.data;
        (
            !self.visible,
            Reverse(self.contribution.to_bits()),
            Reverse(self.peak.to_bits()),
            !data.cast_shadow || data.kind == LightKind::Rect,
            self.id,
        )
    }

    fn evaluate(&mut self, planes: &[Vec4; 6], eye: Vec3, ortho: Option<f32>) {
        let data = &self.light.data;
        let p = self.light.model.w_axis.truncate();
        let range = data.range.max(0.001);
        // Support of a range sphere restricted to the spot cone (or a rect's
        // emitting hemisphere). A center outside one plane can still reach it.
        let cone = match data.kind {
            LightKind::Spot => Some(data.outer_cone.cos()),
            LightKind::Rect => Some(0.),
            _ => None,
        };
        let axis = cone.and_then(|cos| {
            (-self.light.model.z_axis.truncate())
                .try_normalize()
                .map(|dir| (dir, cos))
        });
        self.visible = planes.iter().all(|plane| {
            let distance = plane.dot(p.extend(1.));
            if distance >= -0.0001 {
                return true;
            }
            if distance < -range - 0.0001 {
                return false;
            }
            if let Some((dir, cos)) = axis {
                let dot = plane.truncate().dot(dir);
                if dot < cos {
                    let reach = dot * cos + ((1. - dot * dot) * (1. - cos * cos)).max(0.).sqrt();
                    return distance + range * reach >= -0.0001;
                }
            }
            true
        });
        // A bounded intensity weight times estimated projected coverage keeps
        // distant tiny lights from dominating solely through their peak channel.
        let distance2 = ortho.map_or_else(|| p.distance_squared(eye), |h| h * h * 0.25);
        let coverage = range * range / (range * range + distance2);
        self.contribution = coverage * (self.peak / (1. + self.peak));
    }

    fn into_light(self) -> PbrLight {
        let mut data = self.light.data;
        // Keep an authored dark sun: removing it would enable the fallback sun.
        data.cast_shadow &= self.peak > 0.;
        PbrLight {
            model: self.light.model,
            data,
        }
    }
}

impl RenderPipeline {
    pub(super) fn select_lights(
        &self,
        camera: &RenderCamera,
        target: RenderTarget,
        lights: &HashMap<Entity, LightProxy>,
    ) -> Vec<PbrLight> {
        let limit = self.max_lights.clamp(1, default_max_lights()) as usize;
        let mut local = SmallVec::<[Candidate; MAX_PUNCTUAL_LIGHTS]>::new();
        let mut sun: Option<Candidate> = None;
        let mut suns = 0;
        for (entity, light) in lights {
            let data = &light.data;
            let peak = Vec3::from_array(data.color).max_element() * data.intensity;
            let candidate = Candidate {
                id: entity.to_bits(),
                light,
                peak: peak.max(0.),
                visible: true,
                contribution: 0.,
            };
            if data.kind == LightKind::Directional {
                suns += 1;
                if sun.as_ref().is_none_or(|old| candidate.rank() < old.rank()) {
                    sun = Some(candidate);
                }
            } else if peak > 0. {
                local.push(candidate);
            }
        }

        let count = local.len();
        let mut visible = count;
        if count > limit {
            let pose = &camera.pose;
            let aspect = target.width.max(1) as f32 / target.height.max(1) as f32;
            let eye = Vec3::from_array(pose.eye);
            let projection = pose.viewport_projection(aspect, camera.orthographic_height);
            let frustum = CullFrustum::from_view_proj(
                projection.view_projection(),
                eye,
                Vec3::from_array(pose.look_at) - eye,
                pose.near,
                pose.far,
                camera.orthographic_height.is_some(),
                None,
            );
            let planes = frustum.planes.map(|p| p / p.truncate().length().max(1e-12));
            for candidate in &mut local {
                candidate.evaluate(&planes, eye, camera.orthographic_height);
                visible -= usize::from(!candidate.visible);
            }
            local.select_nth_unstable_by_key(limit, Candidate::rank);
            local.truncate(limit);
        }
        // A stable table also preserves atlas slots if the camera moves but
        // the set of winners stays the same.
        local.sort_unstable_by_key(|c| (Reverse(c.peak.to_bits()), c.id));

        // One warning per pipeline and budget, even across render-thread clones.
        // A second directional light must not mask a future local overflow.
        let warning = (u64::from(count > limit) << limit) | u64::from(suns > 1);
        if warning != 0
            && self.light_warnings.load(Ordering::Relaxed) & warning != warning
            && self.light_warnings.fetch_or(warning, Ordering::Relaxed) & warning != warning
        {
            let dropped = count - local.len();
            let lower_priority = visible.saturating_sub(limit);
            log::warn!(
                "Light budget: view={} max_lights={limit} selected={}/{} local, dropped={dropped} (outside view={}, lower priority={lower_priority}), inactive={}, directional={}/{}",
                camera.view_key,
                local.len(),
                count,
                dropped - lower_priority,
                lights.len() - count - suns,
                usize::from(sun.is_some()),
                suns,
            );
        }
        let mut selected = Vec::with_capacity(local.len() + usize::from(sun.is_some()));
        selected.extend(sun.into_iter().chain(local).map(Candidate::into_light));
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{LightData, SceneAsset};
    use crate::foundation::math::Mat4;
    use crate::foundation::{CameraPose, PipelineId, TargetId};
    use crate::render::TargetKind;
    use crate::scene::{Light, Pose};

    fn camera() -> RenderCamera {
        RenderCamera {
            source_scale: 1.,
            pose: CameraPose {
                eye: [0.; 3],
                look_at: [0., 0., -1.],
                ..Default::default()
            },
            pipeline: PipelineId(2),
            target: TargetId(1),
            view_key: 1,
            dt: 0.,
            exposure: 1.,
            orthographic_height: None,
            post_process: Default::default(),
            global_params: Default::default(),
            custom_post_passes: Vec::new(),
        }
    }

    fn target() -> RenderTarget {
        RenderTarget {
            id: TargetId(1),
            width: 320,
            height: 320,
            kind: TargetKind::Texture,
        }
    }

    fn point(position: Vec3, intensity: f32) -> LightProxy {
        LightProxy {
            model: Mat4::from_translation(position),
            data: LightData {
                kind: LightKind::Point,
                range: 1.,
                intensity,
                ..Default::default()
            },
        }
    }

    #[test]
    fn light_budget_prioritizes_camera_contribution_over_peak_intensity() {
        let mut pipeline = RenderPipeline::forward_pbr(PipelineId(2));
        pipeline.max_lights = 1;
        let mut cam = camera();
        let mut away = point(Vec3::Z * 2., 999.);
        away.data.kind = LightKind::Spot;
        away.data.range = 10.;
        away.model *= Mat4::from_rotation_y(std::f32::consts::PI);
        let lamps = [
            point(-Vec3::Z * 2., 0.1),
            point(-Vec3::Z * 200., 10000.),
            point(Vec3::Z * 3., 500.),
            away,
        ];
        let lights = lamps
            .into_iter()
            .enumerate()
            .map(|(i, l)| (Entity::from_raw_u32(i as u32).unwrap(), l))
            .collect();
        let select =
            |camera: &RenderCamera| pipeline.select_lights(camera, target(), &lights)[0].data;
        assert_eq!(select(&cam).intensity, 0.1);
        cam.pose.look_at = [0., 0., 1.];
        assert_eq!(select(&cam).kind, LightKind::Spot);
        cam.orthographic_height = Some(2.);
        cam.pose.eye = [0., 0., 1.];
        cam.pose.look_at = [0., 0., -1.];
        cam.pose.far = 5.;
        assert_eq!(select(&cam).intensity, 0.1);
    }

    #[test]
    fn light_budget_keeps_stable_slots_across_map_order_and_flicker() {
        let mut pipeline = RenderPipeline::forward_pbr(PipelineId(2));
        let cam = camera();
        let mut lights = HashMap::new();
        let mut shuffled = HashMap::new();
        for i in 0..40 {
            let id = Entity::from_raw_u32(i).unwrap();
            let mut light = point(Vec3::new(0., 0., -3.), 1.);
            light.data.shadow_bias = i as f32 * 0.0001;
            light.data.cast_shadow = i == 39;
            light.data.flicker = i as f32 / 40.;
            lights.insert(id, light);
        }
        for i in (0..40).rev() {
            let id = Entity::from_raw_u32(i).unwrap();
            let mut light = lights[&id];
            light.data.flicker = 1. - light.data.flicker;
            shuffled.insert(id, light);
        }
        for limit in [8, 16, 32] {
            pipeline.max_lights = limit;
            let selected = |lights| {
                pipeline
                    .clone()
                    .select_lights(&cam, target(), lights)
                    .into_iter()
                    .map(|l| (l.data.shadow_bias, l.data.cast_shadow))
                    .collect::<Vec<_>>()
            };
            let slots = selected(&lights);
            assert_eq!(slots.len(), limit as usize);
            assert!(slots.iter().any(|&(_, shadow)| shadow));
            assert_eq!(slots, selected(&shuffled));
        }
        assert_eq!(
            pipeline.light_warnings.load(Ordering::Relaxed),
            (1 << 8) | (1 << 16) | (1 << 32)
        );
    }

    #[test]
    fn light_budget_zero_energy_keeps_dark_sun_but_no_local_shadow_pages() {
        let mut app = crate::application::Application::default();
        app.load_scene_asset(&SceneAsset::default(), 320, 200)
            .unwrap();
        let w = app.worlds.get_mut(&app.active_world.unwrap()).unwrap();
        for kind in [
            LightKind::Directional,
            LightKind::Point,
            LightKind::Spot,
            LightKind::Rect,
        ] {
            w.ecs.spawn((
                Pose::default(),
                Light(LightData {
                    kind,
                    intensity: 0.,
                    ..Default::default()
                }),
            ));
        }
        w.ecs.spawn(Light(LightData {
            kind: LightKind::Point,
            color: [0.; 3],
            ..Default::default()
        }));
        let frame = app.frame(0.).unwrap();
        let pass = &frame.pbr_passes[0];
        assert_eq!(pass.lights.len(), 1);
        let lights = crate::render::features::collect_lights(pass, 0.);
        assert_eq!(lights.sun_color, Vec3::ZERO);
        assert!(!lights.shadow_enabled && lights.punctual.is_empty());
    }
}
