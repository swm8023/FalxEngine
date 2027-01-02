//! World-space scene queries. Distances are in metres even for non-unit directions.
use super::*;
use rapier3d::parry::query::ShapeCastOptions;

/// Both masks must pass. Sensors are opt-in. Exclusion includes every shape on the body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PhysicsQueryFilter {
    pub layer: u32,
    pub mask: u32,
    pub include_sensors: bool,
    pub exclude: Option<Entity>,
}

impl Default for PhysicsQueryFilter {
    fn default() -> Self {
        Self {
            layer: u32::MAX,
            mask: u32::MAX,
            include_sensors: false,
            exclude: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsHit {
    pub world: WorldInstanceId,
    pub entity: Entity,
    pub point: Vec3,
    pub normal: Vec3,
    pub distance: f32,
    pub sensor: bool,
}

/// Shapes are centred at the query origin. Capsule half-height excludes its caps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum QueryShape {
    Sphere { radius: f32 },
    Capsule { radius: f32, half_height: f32 },
    Box { half_extents: Vec3 },
}

impl QueryShape {
    pub(super) fn build(self) -> Option<rp::SharedShape> {
        match self {
            Self::Sphere { radius } if radius.is_finite() && radius > 0.0 => {
                Some(rp::SharedShape::ball(radius))
            }
            Self::Capsule {
                radius,
                half_height,
            } if radius.is_finite()
                && radius > 0.0
                && half_height.is_finite()
                && half_height >= 0.0 =>
            {
                if half_height == 0. {
                    Some(rp::SharedShape::ball(radius))
                } else {
                    Some(rp::SharedShape::capsule_y(half_height, radius))
                }
            }
            Self::Box { half_extents: v } if v.is_finite() && v.min_element() > 0.0 => {
                Some(rp::SharedShape::cuboid(v.x, v.y, v.z))
            }
            _ => None,
        }
    }
}

pub(super) fn groups(layer: u32, mask: u32) -> rp::InteractionGroups {
    rp::InteractionGroups::new(
        rp::Group::from_bits_retain(layer),
        rp::Group::from_bits_retain(mask),
        rp::InteractionTestMode::And,
    )
}

impl Simulation {
    pub(super) fn queries(&self, filter: PhysicsQueryFilter) -> rp::QueryPipeline<'_> {
        let mut query = rp::QueryFilter::new().groups(groups(filter.layer, filter.mask));
        if !filter.include_sensors {
            query = query.exclude_sensors();
        }
        if let Some(excluded) = filter.exclude.and_then(|e| self.objects.get(&e)) {
            query = query.exclude_rigid_body(excluded.body);
        }
        rp::QueryPipeline {
            bvh: &self.query_bvh,
            ..self.sim.query_pipeline_with_filter(query)
        }
    }

    fn hit(
        &self,
        handle: rp::ColliderHandle,
        point: Vec3,
        normal: Vec3,
        distance: f32,
    ) -> PhysicsHit {
        let collider = &self.sim.colliders[handle];
        PhysicsHit {
            world: self.world,
            entity: owner(collider),
            point,
            normal,
            distance,
            sensor: collider.is_sensor(),
        }
    }

    pub(super) fn ray(
        &self,
        origin: Vec3,
        direction: Vec3,
        distance: f32,
        filter: PhysicsQueryFilter,
    ) -> Option<PhysicsHit> {
        if !origin.is_finite() || !distance.is_finite() || distance < 0.0 {
            return None;
        }
        let ray = rp::Ray::new(origin, direction.try_normalize()?);
        let (handle, hit) = self
            .queries(filter)
            .cast_ray_and_get_normal(&ray, distance, true)?;
        Some(self.hit(
            handle,
            origin + ray.dir * hit.time_of_impact,
            hit.normal,
            hit.time_of_impact,
        ))
    }
}

pub fn raycast(
    ecs: &EcsWorld,
    origin: Vec3,
    direction: Vec3,
    distance: f32,
    filter: PhysicsQueryFilter,
) -> Option<PhysicsHit> {
    read(ecs)?.ray(origin, direction, distance, filter)
}

/// Sweep along a world displacement. `point` lies on the obstacle, not at the cast origin.
/// Rotation follows the same XYZ extrinsic convention as the scene pose.
pub fn cast_shape(
    ecs: &EcsWorld,
    shape: QueryShape,
    origin: Vec3,
    rotation: Quat,
    displacement: Vec3,
    filter: PhysicsQueryFilter,
) -> Option<PhysicsHit> {
    let state = read(ecs)?;
    let pose = query_pose(origin, rotation)?;
    let shape = shape.build()?;
    let (handle, hit) = state.queries(filter).cast_shape(
        &pose,
        displacement.try_normalize()?,
        shape.as_ref(),
        ShapeCastOptions {
            max_time_of_impact: displacement.length(),
            ..Default::default()
        },
    )?;
    Some(state.hit(handle, hit.witness1, hit.normal1, hit.time_of_impact))
}

/// Exact shape intersections, in stable entity order with no duplicates.
pub fn overlap_shape(
    ecs: &EcsWorld,
    shape: QueryShape,
    origin: Vec3,
    rotation: Quat,
    filter: PhysicsQueryFilter,
) -> Vec<Entity> {
    let (Some(state), Some(shape), Some(pose)) =
        (read(ecs), shape.build(), query_pose(origin, rotation))
    else {
        return Vec::new();
    };
    let mut entities: Vec<_> = state
        .queries(filter)
        .intersect_shape(pose, shape.as_ref())
        .map(|(_, collider)| owner(collider))
        .collect();
    entities.sort_unstable();
    entities.dedup();
    entities
}

pub fn overlap_sphere(
    ecs: &EcsWorld,
    center: Vec3,
    radius: f32,
    filter: PhysicsQueryFilter,
) -> Vec<Entity> {
    overlap_shape(
        ecs,
        QueryShape::Sphere { radius },
        center,
        Quat::IDENTITY,
        filter,
    )
}

fn query_pose(origin: Vec3, rotation: Quat) -> Option<rp::Pose> {
    if !origin.is_finite() || !rotation.is_normalized() {
        return None;
    }
    Some(rp::Pose::from_parts(origin, rotation))
}
