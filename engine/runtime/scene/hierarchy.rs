use super::{Children, LocalTransform, Parent, WorldTransform};
use crate::ecs::{DetectChanges, EcsWorld, EcsWorldExt, Entity, Tick, With, Without};
use crate::foundation::math::Mat4;

use crate::ecs::{Changed, Commands, Or, Query, RemovedComponents, query::Has, system::Local};
use crate::foundation::collections::HashSet;

#[derive(Default)]
pub(crate) struct DirtySubtrees {
    roots: Vec<Entity>,
    branches: HashSet<Entity>,
    stack: Vec<(Entity, Mat4)>,
}

type TransformChanges<'w, 's> = Query<
    'w,
    's,
    (Entity, Has<Children>),
    (
        With<LocalTransform>,
        Or<(
            Changed<LocalTransform>,
            Changed<Parent>,
            Without<WorldTransform>,
        )>,
    ),
>;

/// Collect dirty roots once and propagate each affected subtree exactly once.
/// Missing matrices are inserted at the schedule barrier before streaming.
pub(crate) fn propagate_dirty_transforms(
    changes: TransformChanges,
    mut detached: RemovedComponents<Parent>,
    parents: Query<&Parent>,
    children: Query<&Children>,
    mut poses: Query<(&LocalTransform, Option<&mut WorldTransform>)>,
    mut work: Local<DirtySubtrees>,
    mut commands: Commands,
) {
    let DirtySubtrees {
        roots,
        branches,
        stack,
    } = &mut *work;
    roots.clear();
    branches.clear();
    // Changed query results are unique and in storage order. Only entities
    // with children can subsume another changed subtree.
    for (e, branch) in &changes {
        roots.push(e);
        if branch {
            branches.insert(e);
        }
    }
    for e in detached.read() {
        if poses.contains(e) && !changes.contains(e) && branches.insert(e) {
            roots.push(e);
        }
    }
    let mut last_parent = None;
    'roots: for &root in roots.iter() {
        let parent = parents.get(root).ok().map(Parent::parent);
        if !branches.is_empty() {
            let mut cursor = parent;
            while let Some(e) = cursor {
                if branches.contains(&e) {
                    continue 'roots;
                }
                cursor = parents.get(e).ok().map(Parent::parent);
            }
        }
        let matrix = parent.map_or(Mat4::IDENTITY, |e| {
            if let Some((id, m)) = last_parent
                && e == id
            {
                return m;
            }
            let m = poses
                .get(e)
                .ok()
                .and_then(|(_, wt)| wt)
                .map_or(Mat4::IDENTITY, |wt| wt.model);
            last_parent = Some((e, m));
            m
        });
        stack.push((root, matrix));
        while let Some((entity, parent)) = stack.pop() {
            let Ok((local, current)) = poses.get_mut(entity) else {
                continue;
            };
            let model = parent * local.0.matrices().0;
            if current.as_ref().is_none_or(|wt| wt.model != model) {
                // Translation does not affect the inverse-transpose basis.
                let normal_to_world = current
                    .as_ref()
                    .filter(|wt| {
                        wt.model.x_axis == model.x_axis
                            && wt.model.y_axis == model.y_axis
                            && wt.model.z_axis == model.z_axis
                    })
                    .map_or_else(|| normal_matrix_from_model(model), |wt| wt.normal_to_world);
                let next = WorldTransform {
                    model,
                    normal_to_world,
                };
                if let Some(mut wt) = current {
                    *wt = next;
                } else {
                    commands.entity(entity).insert(next);
                }
            }
            if let Ok(descendants) = children.get(entity) {
                stack.extend(descendants.iter().map(|&e| (e, model)));
            }
        }
    }
}

/// Propagates `LocalTransform` through `Parent`/`Children` hierarchies into `WorldTransform`.
/// Only writes `WorldTransform` for entities whose own `LocalTransform` or an ancestor changed
/// since `since_tick` (or that do not yet have a `WorldTransform`), preserving clean ECS change ticks.
pub fn propagate_transforms(ecs: &mut EcsWorld, since_tick: Tick) {
    let this_run = ecs.read_change_tick();
    let roots: Vec<Entity> = ecs
        .query_filtered::<Entity, (With<LocalTransform>, Without<Parent>)>()
        .iter(ecs)
        .collect();
    for root in roots {
        visit(ecs, root, Mat4::IDENTITY, false, since_tick, this_run);
    }
}

/// Newly mounted descendants need world-space bounds for this tick's LOD pass.
/// Only roots of this file need walking; touching old roots dirties render deltas.
pub(super) fn propagate_mounted(ecs: &mut EcsWorld, spawned: &[Entity], owner: Option<Entity>) {
    let this_run = ecs.read_change_tick();
    let parent_model = owner
        .and_then(|e| ecs.get::<WorldTransform>(e))
        .map_or(Mat4::IDENTITY, |wt| wt.model);
    for &entity in spawned {
        if ecs.get::<Parent>(entity).map(|p| p.parent()) == owner {
            visit(ecs, entity, parent_model, true, this_run, this_run);
        }
    }
}

fn visit(
    ecs: &mut EcsWorld,
    entity: Entity,
    parent_model: Mat4,
    parent_dirty: bool,
    since_tick: Tick,
    this_run: Tick,
) {
    let Ok(entity_ref) = ecs.get_entity(entity) else {
        return;
    };
    let Some(local_ref) = entity_ref.get_ref::<LocalTransform>() else {
        return;
    };
    let local = *local_ref;
    let local_changed = local_ref.last_changed().is_newer_than(since_tick, this_run);
    let existing_world = entity_ref.get::<WorldTransform>().map(|w| w.model);
    let dirty = parent_dirty || local_changed || existing_world.is_none();

    let world_model = if dirty {
        let (local_mat, _) = local.0.matrices();
        let model = parent_model * local_mat;
        let normal_to_world = normal_matrix_from_model(model);
        let _ = ecs.try_insert_component(
            entity,
            WorldTransform {
                model,
                normal_to_world,
            },
        );
        model
    } else {
        existing_world.unwrap_or(Mat4::IDENTITY)
    };

    let children: smallvec::SmallVec<[Entity; 4]> = ecs
        .get::<Children>(entity)
        .map(|c| c.iter().copied().collect())
        .unwrap_or_default();
    for child in children {
        visit(ecs, child, world_model, dirty, since_tick, this_run);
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
