use super::{Children, Parent, Pose, WorldTransform};
use crate::ecs::{DetectChanges, EcsWorld, EcsWorldExt, Entity, Tick, With, Without};
use crate::foundation::math::Mat4;

use crate::ecs::{
    Changed, Commands, Mut, Or, Query, RemovedComponents,
    system::{Local, ParamSet},
};
use crate::foundation::collections::HashSet;

#[derive(Default)]
pub(crate) struct DirtySubtrees {
    roots: Vec<Entity>,
    branches: HashSet<Entity>,
    stack: Vec<(Entity, Mat4)>,
}

/// Preserve world pose when a file parent is about to leave or is replaced by
/// a new placement instance. Refuse non-representable shears before unlinking.
pub(super) fn rebase(
    world: &mut super::World,
    e: Entity,
    parent: Option<Entity>,
) -> crate::foundation::Result<()> {
    if world.ecs.get::<Parent>(e).map(Parent::parent) == parent {
        return Ok(());
    }
    let pose = world
        .ecs
        .get::<WorldTransform>(e)
        .ok_or_else(|| crate::foundation::Error("missing world pose".into()))?
        .model;
    let local = parent
        .and_then(|p| world.ecs.get::<WorldTransform>(p))
        .map_or(pose, |p| p.model.inverse() * pose);
    let (scale, rot, pos) = local.to_scale_rotation_translation();
    let (x, y, z) = rot.to_euler(glam::EulerRot::XYZEx);
    let value = Pose {
        translation: pos.to_array(),
        rotation: [x, y, z],
        scale: scale.to_array(),
    };
    crate::foundation::ensure(
        value.valid() && value.matrices().0.abs_diff_eq(local, 0.001),
        "cannot preserve detached transform",
    )?;
    if let Some(p) = parent {
        world.set_parent(e, p)?
    } else {
        world.ecs.entity_mut(e).remove::<Parent>();
    }
    world.ecs.entity_mut(e).insert(value);
    Ok(())
}

type NeedsTransform = Or<(Changed<Pose>, Changed<Parent>, Without<WorldTransform>)>;

type ChangedLeaves<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static Pose,
        Option<&'static Parent>,
        Option<&'static mut WorldTransform>,
    ),
    (Without<Children>, NeedsTransform),
>;
type ParentMatrices<'w, 's> = Query<'w, 's, &'static WorldTransform, (With<Children>, With<Pose>)>;
type Poses<'w, 's> = ParamSet<
    'w,
    's,
    (
        (
            ChangedLeaves<'static, 'static>,
            ParentMatrices<'static, 'static>,
        ),
        Query<'static, 'static, (&'static Pose, Option<&'static mut WorldTransform>)>,
    ),
>;

/// Collect dirty roots once and propagate each affected subtree exactly once.
/// Missing matrices are inserted at the schedule barrier before streaming.
pub(crate) fn propagate_dirty_transforms(
    changes: Query<Entity, (With<Pose>, NeedsTransform)>,
    changed_branches: Query<Entity, (With<Children>, With<Pose>, NeedsTransform)>,
    mut detached: RemovedComponents<Parent>,
    (parents, children): (Query<&Parent>, Query<&Children>),
    mut poses: Poses,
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
    branches.extend(&changed_branches);
    if !detached.is_empty() {
        let all = poses.p1();
        for e in detached.read() {
            if all.contains(e) && !changes.contains(e) && branches.insert(e) {
                roots.push(e);
            }
        }
    }
    let mut last_parent = None;
    if branches.is_empty() {
        // No changed ancestor can affect a second entity. Walk the changed
        // leaves in storage order and reuse a stationary parent's matrix.
        let (mut leaves, matrices) = poses.p0();
        for (entity, local, parent, current) in &mut leaves {
            let matrix = parent_matrix(parent.map(Parent::parent), &mut last_parent, |e| {
                matrices.get(e).ok().map(|wt| wt.model)
            });
            update_matrix(entity, local, current, matrix, &mut commands);
        }
        return;
    }
    let mut poses = poses.p1();
    roots.extend(&changes);
    'roots: for &root in roots.iter() {
        let parent = parents.get(root).ok().map(Parent::parent);
        let mut cursor = parent;
        while let Some(e) = cursor {
            if branches.contains(&e) {
                continue 'roots;
            }
            cursor = parents.get(e).ok().map(Parent::parent);
        }
        let matrix = parent_matrix(parent, &mut last_parent, |e| {
            poses.get(e).ok().and_then(|(_, wt)| wt).map(|wt| wt.model)
        });
        stack.push((root, matrix));
        while let Some((entity, parent)) = stack.pop() {
            let Ok((local, current)) = poses.get_mut(entity) else {
                continue;
            };
            let model = update_matrix(entity, local, current, parent, &mut commands);
            if let Ok(descendants) = children.get(entity) {
                stack.extend(descendants.iter().map(|&e| (e, model)));
            }
        }
    }
}

#[inline]
fn parent_matrix(
    parent: Option<Entity>,
    last: &mut Option<(Entity, Mat4)>,
    lookup: impl FnOnce(Entity) -> Option<Mat4>,
) -> Mat4 {
    let Some(entity) = parent else {
        return Mat4::IDENTITY;
    };
    if let Some((id, matrix)) = *last
        && id == entity
    {
        return matrix;
    }
    let matrix = lookup(entity).unwrap_or(Mat4::IDENTITY);
    *last = Some((entity, matrix));
    matrix
}

#[inline]
fn update_matrix(
    entity: Entity,
    local: &Pose,
    current: Option<Mut<WorldTransform>>,
    parent: Mat4,
    commands: &mut Commands,
) -> Mat4 {
    let model = if local.rotation == [0.; 3] && local.scale == [1.; 3] {
        let translation = glam::Vec3::from_array(local.translation).extend(1.);
        Mat4::from_cols(
            parent.x_axis,
            parent.y_axis,
            parent.z_axis,
            parent * translation,
        )
    } else {
        parent * local.matrices().0
    };
    // A translation leaves the normal matrix intact. Avoid dirtying the
    // component at all if a write to the local pose didn't change the result.
    if let Some(mut wt) = current {
        if wt.model.x_axis == model.x_axis
            && wt.model.y_axis == model.y_axis
            && wt.model.z_axis == model.z_axis
        {
            if wt.model.w_axis != model.w_axis {
                wt.model.w_axis = model.w_axis;
            }
        } else {
            *wt = WorldTransform {
                model,
                normal_to_world: normal_matrix_from_model(model),
            };
        }
    } else {
        commands.entity(entity).insert(WorldTransform {
            model,
            normal_to_world: normal_matrix_from_model(model),
        });
    }
    model
}

/// Propagates `Pose` through `Parent`/`Children` hierarchies into `WorldTransform`.
/// Only writes `WorldTransform` for entities whose own `Pose` or an ancestor changed
/// since `since_tick` (or that do not yet have a `WorldTransform`), preserving clean ECS change ticks.
pub fn propagate_transforms(ecs: &mut EcsWorld, since_tick: Tick) {
    let this_run = ecs.read_change_tick();
    let roots: Vec<Entity> = ecs
        .query_filtered::<Entity, (With<Pose>, Without<Parent>)>()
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
    let Some(local_ref) = entity_ref.get_ref::<Pose>() else {
        return;
    };
    let local = *local_ref;
    let local_changed = local_ref.last_changed().is_newer_than(since_tick, this_run);
    let existing_world = entity_ref.get::<WorldTransform>().map(|w| w.model);
    let dirty = parent_dirty || local_changed || existing_world.is_none();

    let world_model = if dirty {
        let (local_mat, _) = local.matrices();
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::Schedule;

    #[test]
    fn pose_rebase_preserves_world_matrix_or_rejects_shear_before_relinking() {
        use crate::{foundation::WorldId, scene::World};

        let mut world = World::new(WorldId(1));
        let parent = world
            .ecs
            .spawn(Pose {
                translation: [3., 4., 5.],
                rotation: [0.2, 0.3, -0.4],
                scale: [2.; 3],
            })
            .id();
        let other = world
            .ecs
            .spawn(Pose {
                scale: [1., 2., 3.],
                ..Default::default()
            })
            .id();
        let original = Pose {
            translation: [-5., 1., 9.],
            rotation: [0., 0., 0.7],
            scale: [1., 3., 2.],
        };
        let child = world.ecs.spawn(original).id();
        let mut schedule = Schedule::default();
        schedule.add_systems(propagate_dirty_transforms);
        schedule.run(&mut world.ecs);
        rebase(&mut world, child, Some(parent)).unwrap();
        schedule.run(&mut world.ecs);
        let local = *world.ecs.get::<Pose>(child).unwrap();
        assert_ne!(local, original);
        let model = world.ecs.get::<WorldTransform>(child).unwrap().model;
        assert!(model.abs_diff_eq(original.matrices().0, 1e-5));

        assert!(rebase(&mut world, child, Some(other)).is_err());
        assert_eq!(world.ecs.get::<Parent>(child).unwrap().parent(), parent);
        assert_eq!(world.ecs.get::<Pose>(child), Some(&local));
        rebase(&mut world, child, None).unwrap();
        assert!(world.ecs.get::<Parent>(child).is_none());
        assert!(
            world
                .ecs
                .get::<Pose>(child)
                .unwrap()
                .matrices()
                .0
                .abs_diff_eq(model, 1e-5)
        );
    }

    #[test]
    fn moving_leaves_use_current_parent_and_keep_unchanged_ticks() {
        let mut ecs = EcsWorld::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(propagate_dirty_transforms);
        let base = Pose {
            rotation: [0.5, 0.3, 0.1],
            scale: [3., 2., 1.],
            ..Default::default()
        };
        let root = ecs.spawn(base).id();
        let leaf = ecs.spawn((Parent(root), Pose::default())).id();
        schedule.run(&mut ecs);

        let offset = Pose {
            translation: [5., 6., 7.],
            ..Default::default()
        };
        *ecs.get_mut::<Pose>(leaf).unwrap() = offset;
        let sibling = ecs.spawn((Parent(root), offset)).id();
        schedule.run(&mut ecs);
        let expected = base.matrices().0 * offset.matrices().0;
        for e in [leaf, sibling] {
            let wt = ecs.get::<WorldTransform>(e).unwrap();
            assert_eq!(wt.model, expected);
            assert_eq!(wt.normal_to_world, normal_matrix_from_model(expected));
        }

        let tick = |ecs: &EcsWorld| {
            ecs.entity(leaf)
                .get_ref::<WorldTransform>()
                .unwrap()
                .last_changed()
        };
        let previous = tick(&ecs);
        *ecs.get_mut::<Pose>(leaf).unwrap() = offset;
        schedule.run(&mut ecs);
        assert_eq!(tick(&ecs), previous);

        // An unchanged local pose must be recomposed when its parent disappears.
        ecs.entity_mut(leaf).remove::<Parent>();
        *ecs.get_mut::<Pose>(root).unwrap() = Pose::default();
        schedule.run(&mut ecs);
        for e in [leaf, sibling] {
            let wt = ecs.get::<WorldTransform>(e).unwrap();
            assert_eq!(wt.model, offset.matrices().0);
            assert_eq!(wt.normal_to_world, Mat4::IDENTITY);
        }
    }
}
