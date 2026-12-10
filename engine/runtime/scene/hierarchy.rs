use super::{Children, LocalTransform, Parent, WorldTransform};
use crate::ecs::{Ecs, Entity};
use crate::foundation::math::Mat4;

/// Propagates `LocalTransform` through `Parent`/`Children` hierarchies into `WorldTransform`.
/// Only writes `WorldTransform` for entities whose own `LocalTransform` or an ancestor changed
/// since `since_tick` (or that do not yet have a `WorldTransform`), preserving clean ECS change ticks.
pub fn propagate_transforms(ecs: &mut Ecs, since_tick: u64) {
    let roots: Vec<Entity> = ecs
        .query::<LocalTransform>()
        .filter_map(|(e, _)| ecs.get::<Parent>(e).is_none().then_some(e))
        .collect();
    for root in roots {
        visit(ecs, root, Mat4::IDENTITY, false, since_tick);
    }
}

fn visit(
    ecs: &mut Ecs,
    entity: Entity,
    parent_model: Mat4,
    parent_dirty: bool,
    since_tick: u64,
) {
    let Some(&local) = ecs.get::<LocalTransform>(entity) else {
        return;
    };
    let local_changed = ecs
        .component_tick::<LocalTransform>(entity)
        .is_some_and(|t| t > since_tick);
    let missing_world = ecs.get::<WorldTransform>(entity).is_none();
    let dirty = parent_dirty || local_changed || missing_world;

    let world_model = if dirty {
        let (local_mat, _) = local.0.matrices();
        let model = parent_model * local_mat;
        let normal_to_world = normal_matrix_from_model(model);
        let _ = ecs.insert(
            entity,
            WorldTransform {
                model,
                normal_to_world,
            },
        );
        model
    } else {
        ecs.get::<WorldTransform>(entity)
            .map(|w| w.model)
            .unwrap_or(Mat4::IDENTITY)
    };

    let children: Vec<Entity> = ecs
        .get::<Children>(entity)
        .map(|c| c.0.clone())
        .unwrap_or_default();
    for child in children {
        visit(ecs, child, world_model, dirty, since_tick);
    }
}

fn normal_matrix_from_model(model: Mat4) -> Mat4 {
    let det = model.determinant();
    if det.is_finite() && det.abs() > 1e-10 {
        let inv_t = model.inverse().transpose();
        Mat4::from_cols(
            inv_t.x_axis.truncate().extend(0.0),
            inv_t.y_axis.truncate().extend(0.0),
            inv_t.z_axis.truncate().extend(0.0),
            glam::Vec4::W,
        )
    } else {
        Mat4::IDENTITY
    }
}
