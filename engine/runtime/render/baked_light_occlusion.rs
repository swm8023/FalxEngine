//! World-local baked diffuse occlusion, shared by the primary and planar views.

use crate::ecs::{EcsWorld, Entity};
use crate::fileloader::ecs_asset::PersistentId;
use crate::foundation::math::{Mat4, Vec3, Vec4};
use crate::render::graph::GpuUniform;
use crate::render::scene_draw::ObjectClip;
use crate::scene::{
    BakedLightOccluder, CellMembership, GlobalRenderParams, Visibility, WorldTransform,
    streaming::active,
};
use std::cmp::Reverse;
use std::sync::Arc;

pub const MAX_BAKED_OCCLUDERS: usize = 4;
const MAX_REGIONS: usize = MAX_BAKED_OCCLUDERS;
type Region = [[f32; 4]; 5];

/// Strongly typed GPU struct matching `falx::scene_common::BakedLightOccluder` (`80` bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, GpuUniform)]
pub struct BakedLightOccluderGpu {
    pub local_x: [f32; 4],
    pub local_y: [f32; 4],
    pub local_z: [f32; 4],
    pub feather_min: [f32; 4],
    pub feather_max: [f32; 4],
}

#[derive(Debug)]
struct Candidate {
    order: (Reverse<i32>, u32, u32, u64),
    box_to_world: Mat4,
    data: Region,
}

impl Candidate {
    fn visible(&self, vp: Mat4, plane: Option<Vec4>) -> bool {
        // Keep boxes that touch the clip boundary, including when the camera
        // and object have large opposing translations before cancellation.
        let world = self.box_to_world.abs() * Vec4::ONE;
        let magnitude = (vp.abs() * world)
            .max_element()
            .max(plane.map_or(0., |p| p.abs().dot(world)));
        let tolerance = (32. * f32::EPSILON * magnitude).max(0.0001);
        !magnitude.is_finite()
            || ObjectClip::new(vp, self.box_to_world, plane)
                .visible_with_tolerance([-1.; 3], [1.; 3], tolerance)
    }
}

/// Active regions sorted once per world, shared across cameras. Each view selects
/// its own bounded subset. The default is neutral and needs no allocation.
#[derive(Debug, Default, Clone)]
pub struct BakedLightOcclusion(Option<Arc<[Candidate]>>);

fn pack_region(model: Mat4, region: &BakedLightOccluder) -> Option<Region> {
    let bounded = GlobalRenderParams::bounded_lighting_blend;
    let weight = bounded(region.weight);
    let lightmap = weight * bounded(region.lightmap_strength);
    let volume = weight * bounded(region.irradiance_strength);
    if (lightmap == 0. && volume == 0.)
        || !region.valid_shape()
        || !model.is_finite()
        || model.row(3) != Vec4::W
    {
        return None;
    }
    let determinant = model.determinant();
    if !determinant.is_finite() || determinant.abs() <= 1e-10 {
        return None;
    }
    // A full affine inverse also handles mirrored scales and shear from parents.
    let inverse = model.inverse();
    let half = Vec3::from_array(region.half_extents);
    let rows = [
        inverse.row(0) / half.x,
        inverse.row(1) / half.y,
        inverse.row(2) / half.z,
        (Vec3::from_array(region.feather_min) / half).extend(lightmap),
        (Vec3::from_array(region.feather_max) / half).extend(volume),
    ];
    rows.iter()
        .all(|v| v.is_finite())
        .then(|| rows.map(|v| v.to_array()))
}

impl BakedLightOcclusion {
    pub(crate) const UNIFORM_BYTES: usize = 16 + MAX_REGIONS * 80;

    /// Collect only entities carrying the component. Rebuilding this small set also
    /// covers streaming, removed transforms and visibility changes in the same frame.
    pub fn extract(ecs: &EcsWorld) -> Self {
        let Some(mut query) = ecs.try_query::<(Entity, &WorldTransform, &BakedLightOccluder)>()
        else {
            return Self::default();
        };
        let mut regions = Vec::new();
        for (entity, transform, region) in query.iter(ecs) {
            if ecs.get::<Visibility>(entity).is_some_and(|v| !v.0) || !active(ecs, entity) {
                continue;
            }
            // File identities survive an ECS slot change. Runtime-only entities
            // and repeated instances of the same file use the full entity handle.
            let order = (
                Reverse(region.priority),
                ecs.get::<CellMembership>(entity)
                    .map_or(0, |cell| (cell.0).0),
                ecs.get::<PersistentId>(entity).map_or(u32::MAX, |id| id.0),
                entity.to_bits(),
            );
            let Some(data) = pack_region(transform.matrix(), region) else {
                continue;
            };
            let box_to_world =
                transform.model * Mat4::from_scale(Vec3::from_array(region.half_extents));
            regions.push(Candidate {
                order,
                box_to_world,
                data,
            });
        }
        regions.sort_unstable_by_key(|r| r.order);
        Self((!regions.is_empty()).then(|| regions.into()))
    }

    pub(crate) fn fill_uniform(
        &self,
        vp: Mat4,
        plane: Option<Vec4>,
        temporal: Option<([f32; 2], [u32; 2])>,
    ) -> ([u32; 4], [BakedLightOccluderGpu; MAX_BAKED_OCCLUDERS]) {
        let mut occluders = [BakedLightOccluderGpu::default(); MAX_BAKED_OCCLUDERS];
        let Some(regions) = &self.0 else {
            return ([0; 4], occluders);
        };
        // Undo primary jitter without assuming a particular projection. A half
        // pixel guard retains the full sample sequence. Captures supply their
        // own cropped projection and world clip plane.
        let vp = if let Some(([x, y], [w, h])) = temporal {
            let guard = Vec3::new(w as f32 / (w as f32 + 1.), h as f32 / (h as f32 + 1.), 1.);
            Mat4::from_scale(guard) * (Mat4::from_translation(Vec3::new(-2. * x, 2. * y, 0.)) * vp)
        } else {
            vp
        };
        let mut count = 0u32;
        let mut channels = 0u32;
        for candidate in regions
            .iter()
            .filter(|r| r.visible(vp, plane))
            .take(MAX_REGIONS)
        {
            let data = &candidate.data;
            channels |= u32::from(data[3][3] > 0.) | (u32::from(data[4][3] > 0.) << 1);
            occluders[count as usize] = BakedLightOccluderGpu {
                local_x: data[0],
                local_y: data[1],
                local_z: data[2],
                feather_min: data[3],
                feather_max: data[4],
            };
            count += 1;
        }
        ([count, channels, 0, 0], occluders)
    }

    #[cfg(test)]
    pub(crate) fn append_uniform(
        &self,
        bytes: &mut Vec<u8>,
        vp: Mat4,
        plane: Option<Vec4>,
        temporal: Option<([f32; 2], [u32; 2])>,
    ) {
        let (header, occluders) = self.fill_uniform(vp, plane, temporal);
        for word in header {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        for occ in &occluders {
            bytes.extend_from_slice(occ.as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::EcsWorldExt;
    use crate::foundation::WorldId;
    use crate::render::{RenderScene, extract_world_delta};
    use crate::scene::{AssetStore, LevelActivity, World, streaming::SourceActivity};

    fn at(x: f32) -> WorldTransform {
        WorldTransform::from(Mat4::from_translation(Vec3::new(x, 0., 0.5)))
    }

    fn tail(occlusion: &BakedLightOcclusion, vp: Mat4, plane: Option<Vec4>) -> Vec<u8> {
        let mut bytes = vec![0x5a; 3136];
        occlusion.append_uniform(&mut bytes, vp, plane, None);
        assert_eq!(bytes.len(), crate::render::features::VIEW_UNIFORM_BYTES);
        assert!(bytes[..3136].iter().all(|&b| b == 0x5a));
        bytes.split_off(3136)
    }

    fn word(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
    }

    #[test]
    fn packed_box_preserves_local_axes_with_reflection_shear_and_asymmetric_feather() {
        let model = Mat4::from_translation(Vec3::new(7., -3., 0.5))
            * Mat4::from_scale(Vec3::new(2., 0.3, -1.3))
            * Mat4::from_rotation_y(0.9);
        let region = BakedLightOccluder {
            half_extents: [2., 4., 1.],
            feather_min: [0., 1., 0.1],
            feather_max: [3., 0., 0.25],
            weight: 0.5,
            lightmap_strength: 0.75,
            irradiance_strength: 0.25,
            ..Default::default()
        };
        let packed = pack_region(model, &region).unwrap();
        let world = model.transform_point3(Vec3::new(-2., 1., 0.8)).extend(1.);
        for (row, expected) in packed.iter().zip([-1., 0.25, 0.8]) {
            assert!((Vec4::from_array(*row).dot(world) - expected).abs() < 1e-5);
        }
        assert_eq!(packed[3], [0., 0.25, 0.1, 0.375]);
        assert_eq!(packed[4], [1.5, 0., 0.25, 0.125]);
        for model in [
            Mat4::ZERO,
            Mat4::from_scale(Vec3::X),
            Mat4::from_translation(Vec3::NAN),
        ] {
            assert!(pack_region(model, &region).is_none());
        }
        for bad in [
            BakedLightOccluder {
                half_extents: [0.; 3],
                ..region
            },
            BakedLightOccluder {
                feather_min: [-1.; 3],
                ..region
            },
            BakedLightOccluder {
                feather_max: [f32::NAN; 3],
                ..region
            },
            BakedLightOccluder {
                weight: f32::INFINITY,
                ..region
            },
            BakedLightOccluder {
                weight: -1.,
                ..region
            },
        ] {
            assert!(pack_region(model, &bad).is_none());
        }
        let bounded = BakedLightOccluder {
            lightmap_strength: f32::NAN,
            irradiance_strength: 2.,
            ..region
        };
        let data = pack_region(model, &bounded).unwrap();
        assert_eq!([data[3][3], data[4][3]], [0., 0.5]);
    }

    #[test]
    fn priority_only_competes_inside_each_cropped_view_and_clip_plane() {
        let mut ecs = EcsWorld::new();
        let region = BakedLightOccluder {
            half_extents: [0.1; 3],
            ..Default::default()
        };
        ecs.spawn((
            at(0.),
            BakedLightOccluder {
                priority: -1,
                lightmap_strength: 0.,
                irradiance_strength: 1.,
                ..region
            },
        ));
        for id in (1..=6).rev() {
            ecs.spawn((
                PersistentId(id),
                at(if id == 5 { 5.5 } else { 4.5 }),
                BakedLightOccluder {
                    priority: i32::from(id == 6),
                    lightmap_strength: id as f32 / 8.,
                    ..region
                },
            ));
        }
        let all = BakedLightOcclusion::extract(&ecs);
        let primary = tail(&all, Mat4::IDENTITY, None);
        assert_eq!((word(&primary, 0), word(&primary, 4)), (1, 2));
        assert_eq!(f32::from_bits(word(&primary, 16 + 76)), 1.);
        assert!(primary[96..].iter().all(|&b| b == 0));
        let vp = Mat4::from_translation(Vec3::new(-5., 0., 0.));
        let other = tail(&all, vp, None);
        assert_eq!((word(&other, 0), word(&other, 4)), (4, 1));
        for (slot, id) in [6, 1, 2, 3].into_iter().enumerate() {
            assert_eq!(
                f32::from_bits(word(&other, 16 + 80 * slot + 60)),
                id as f32 / 8.
            );
        }
        let mirror = tail(&all, vp, Some(Vec4::new(1., 0., 0., -5.)));
        assert_eq!(word(&mirror, 0), 1);
        assert_eq!(f32::from_bits(word(&mirror, 16 + 60)), 5. / 8.);
        assert_eq!(primary, tail(&all, Mat4::IDENTITY, None));
    }

    #[test]
    fn stable_frustum_keeps_edge_samples_and_distant_translations() {
        let mut ecs = EcsWorld::new();
        let region = BakedLightOccluder {
            half_extents: [0.001; 3],
            ..Default::default()
        };
        ecs.spawn((at(1.007), region));
        ecs.spawn((at(1.02), region));
        ecs.spawn((at(16_385.), region));
        let all = BakedLightOcclusion::extract(&ecs);
        for j in [-0.0049, 0.0, 0.0049] {
            let mut bytes = Vec::new();
            let vp = Mat4::from_translation(Vec3::new(2. * j, 0., 0.));
            all.append_uniform(&mut bytes, vp, None, Some(([j, 0.], [100, 100])));
            assert_eq!(word(&bytes, 0), 1);
        }
        let distant = Mat4::from_translation(Vec3::new(-16_384., 0., 0.));
        assert_eq!(word(&tail(&all, distant, None), 0), 1);
    }

    #[test]
    fn animated_and_removed_regions_leave_no_stale_view_or_world_state() {
        let mut world = World::new(WorldId(1));
        let mut other = World::new(WorldId(2));
        let mut scene = RenderScene::new(world.id);
        let assets = AssetStore::default();
        let extract = |world: &mut World, scene: &mut RenderScene| {
            scene
                .apply_delta(extract_world_delta(world, &assets))
                .unwrap();
            tail(&scene.baked_light_occlusion, Mat4::IDENTITY, None)
        };
        let empty = extract(&mut world, &mut scene);
        assert_eq!(empty, vec![0; 336]);
        assert!(scene.baked_light_occlusion.0.is_none());
        let id = world
            .ecs
            .spawn((at(0.), BakedLightOccluder::default()))
            .id();
        let lit = extract(&mut world, &mut scene);
        assert_eq!(word(&lit, 0), 1);
        let cached = scene.draw_items_snapshot();
        world.ecs.get_mut::<BakedLightOccluder>(id).unwrap().weight = 0.5;
        let half = extract(&mut world, &mut scene);
        assert_eq!(f32::from_bits(word(&half, 16 + 60)), 0.5);
        assert!(Arc::ptr_eq(&cached, &scene.draw_items_snapshot()));
        assert_eq!(
            extract(&mut other, &mut RenderScene::new(WorldId(2))),
            empty
        );
        world.ecs.try_insert_component(id, at(20.)).unwrap();
        assert_eq!(extract(&mut world, &mut scene), empty);
        world
            .ecs
            .try_insert_component(id, (at(0.), Visibility(false)))
            .unwrap();
        assert_eq!(extract(&mut world, &mut scene), empty);
        world
            .ecs
            .try_insert_component(id, (Visibility(true), LevelActivity(false)))
            .unwrap();
        assert_eq!(extract(&mut world, &mut scene), empty);
        world
            .ecs
            .try_insert_component(id, (LevelActivity(true), SourceActivity(false)))
            .unwrap();
        assert_eq!(extract(&mut world, &mut scene), empty);
        world.ecs.try_remove_component::<SourceActivity>(id);
        assert_eq!(extract(&mut world, &mut scene), half);
        world.ecs.try_remove_component::<WorldTransform>(id);
        assert_eq!(extract(&mut world, &mut scene), empty);
        world.ecs.try_insert_component(id, at(0.)).unwrap();
        assert_eq!(extract(&mut world, &mut scene), half);
        world.ecs.despawn(id);
        assert_eq!(extract(&mut world, &mut scene), empty);
        assert!(scene.baked_light_occlusion.0.is_none());
    }
}
