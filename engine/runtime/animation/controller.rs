//! Fixed-step interface between animation and the game's movement/ground queries.
//! The controller owns the root. All positions use the root's parent space.
use super::{Limb, Motion, Player};
use crate::{
    ecs::{Component, Entity, Resource},
    foundation::{Result, Transform},
};
use glam::{EulerRot, Mat3, Mat4, Quat, Vec3};
use std::sync::Arc;

/// Convert a parent-space surface normal into character model space.
///
/// Points map from parent space to model space via `inv = model^-1`, so
/// covariant plane normals transform by `(inv^-1)^T = model_3x3^T`:
/// for any model-space tangent `t` orthogonal to `n_model = normalize(M^T * n_parent)`,
/// `(M * t) · n_parent = t · (M^T * n_parent) = 0`, and
/// `(M * n_model) · n_parent = ||M^T * n_parent|| > 0` for all invertible `M`
/// (including non-uniform and mirrored scales).
pub(crate) fn parent_normal_to_model(model: Mat4, normal: Vec3) -> Option<Vec3> {
    let unit = normal.try_normalize()?;
    (Mat3::from_mat4(model).transpose() * unit).try_normalize()
}

#[derive(Clone, Copy, Debug)]
pub struct GroundHit {
    pub position: Vec3,
    pub normal: Vec3,
}

/// Replace this resource to use a game-specific sweep and terrain provider.
/// The default controller moves freely. It is opt-in per animator.
#[derive(Resource)]
pub struct CharacterPhysics(pub Arc<dyn CharacterController>);

pub trait CharacterController: Send + Sync + 'static {
    fn move_root(&self, actor: Entity, root: &mut Transform, intent: Motion, dt: f32);
    /// Pure query for an attachment between committed poses. Override when a
    /// sweep has intermediate contacts. Never advance controller state here.
    fn root_at(
        &self,
        _actor: Entity,
        start: Transform,
        end: Transform,
        _intent: Motion,
        fraction: f32,
    ) -> Mat4 {
        let rotation = |[x, y, z]: [f32; 3]| Quat::from_euler(EulerRot::XYZEx, x, y, z);
        Mat4::from_scale_rotation_translation(
            Vec3::from(start.scale).lerp(end.scale.into(), fraction),
            rotation(start.rotation).slerp(rotation(end.rotation), fraction),
            Vec3::from(start.translation).lerp(end.translation.into(), fraction),
        )
    }
    fn ground(&self, _actor: Entity, _position: Vec3) -> Option<GroundHit> {
        None
    }
}

/// Basic kinematic controller for a standing capsule's allowed region. Bounds
/// are the limits of the capsule centre after subtracting its clearance.
#[derive(Clone, Copy, Debug)]
pub struct MovementBounds {
    pub min: Vec3,
    pub max: Vec3,
}

impl Default for MovementBounds {
    fn default() -> Self {
        Self {
            min: Vec3::splat(f32::NEG_INFINITY),
            max: Vec3::splat(f32::INFINITY),
        }
    }
}

impl CharacterController for MovementBounds {
    fn root_at(
        &self,
        actor: Entity,
        mut start: Transform,
        _: Transform,
        intent: Motion,
        _: f32,
    ) -> Mat4 {
        if intent != Motion::default() {
            self.move_root(actor, &mut start, intent, 0.);
        }
        Mat4::from(start.affine())
    }

    fn move_root(&self, _: Entity, root: &mut Transform, intent: Motion, _: f32) {
        let p = Vec3::from(root.translation) + Vec3::from(root.rotate(intent.translation));
        root.translation = p.max(self.min).min(self.max).to_array();
        if intent.yaw != 0. {
            let [x, y, z] = root.rotation;
            let q = Quat::from_euler(EulerRot::XYZEx, x, y, z) * Quat::from_rotation_y(intent.yaw);
            let (x, y, z) = q.to_euler(EulerRot::XYZEx);
            root.rotation = [x, y, z];
        }
    }
    fn ground(&self, _: Entity, position: Vec3) -> Option<GroundHit> {
        self.min.y.is_finite().then_some(GroundHit {
            position: position.with_y(self.min.y),
            normal: Vec3::Y,
        })
    }
}

impl Default for CharacterPhysics {
    fn default() -> Self {
        Self(Arc::new(MovementBounds::default()))
    }
}

#[derive(Component, Clone, Default, Debug)]
pub struct FootPlacement(pub Vec<Foot>);

#[derive(Clone, Debug)]
pub struct Foot {
    pub thigh: String,
    pub shin: String,
    pub ankle: String,
    pub pole: Vec3,
    pub sole_height: f32,
    pub max_distance: f32,
    pub weight: f32,
}

impl Player {
    /// Project the current feet onto terrain after aiming and hand constraints.
    /// Targets are temporary so a missed query cannot reuse the previous hit.
    pub fn place_feet(
        &mut self,
        actor: Entity,
        model: Mat4,
        controller: &dyn CharacterController,
        feet: &FootPlacement,
    ) -> Result<()> {
        let inv = model.inverse();
        if !inv.is_finite() {
            return Ok(());
        }
        for foot in &feet.0 {
            let tip = self.skeleton().resolve(&foot.ankle)?;
            let p = model.transform_point3(self.globals()[tip].w_axis.truncate());
            let Some(hit) = controller.ground(actor, p) else {
                continue;
            };
            let sole_normal = hit.normal.try_normalize().unwrap_or(Vec3::ZERO);
            let target = hit.position + sole_normal * foot.sole_height;
            if !target.is_finite() || target.distance(p) > foot.max_distance {
                continue;
            }
            let limb = Limb {
                root: self.skeleton().resolve(&foot.thigh)?,
                mid: self.skeleton().resolve(&foot.shin)?,
                tip,
                target: inv.transform_point3(target),
                pole: foot.pole,
                normal: parent_normal_to_model(model, hit.normal),
                weight: foot.weight,
                soft_limit: 0.,
                max_stretch: 1.,
            };
            self.solve_foot(limb)?;
        }
        Ok(())
    }
}
