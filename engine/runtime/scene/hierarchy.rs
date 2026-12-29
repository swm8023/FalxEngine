use super::{Children, Parent, Pose, WorldTransform, components::Hierarchy};
use crate::ecs::{DetectChanges, EcsWorld, EcsWorldExt, Entity, Tick, With, Without};
use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result, ensure};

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

#[inline]
pub fn parent(ecs: &EcsWorld, child: Entity) -> Option<Entity> {
    ecs.get::<Parent>(child).map(Parent::parent)
}

/// The authoritative sibling order. Leaves have no Children component.
#[inline]
pub fn children(ecs: &EcsWorld, entity: Entity) -> &[Entity] {
    ecs.get::<Children>(entity).map_or(&[], |v| v)
}

/// Preorder including the root, with siblings visited in authored/live order.
pub fn subtree(ecs: &EcsWorld, root: Entity) -> impl Iterator<Item = Entity> + '_ {
    subtree_if(ecs, root, |_| true)
}

/// A rejected node prunes the whole branch, e.g. a separately owned Level.
pub fn subtree_if<'a>(
    ecs: &'a EcsWorld,
    root: Entity,
    mut include: impl FnMut(Entity) -> bool + 'a,
) -> impl Iterator<Item = Entity> + 'a {
    let mut stack = Vec::new();
    if ecs.contains_entity(root) {
        stack.push(root);
    }
    std::iter::from_fn(move || {
        while let Some(e) = stack.pop() {
            if include(e) {
                stack.extend(children(ecs, e).iter().rev().copied());
                return Some(e);
            }
        }
        None
    })
}

/// Check before dispatching an edit or changing either end of the relation.
pub fn validate_parent(ecs: &EcsWorld, child: Entity, dest: Option<Entity>) -> Result<()> {
    ensure(ecs.contains_entity(child), "missing hierarchy child")?;
    let mut remaining = ecs.entity_count();
    let mut cursor = dest;
    while let Some(p) = cursor {
        ensure(ecs.contains_entity(p), "missing hierarchy parent")?;
        ensure(p != child && remaining > 0, "hierarchy parent cycle")?;
        remaining -= 1;
        cursor = parent(ecs, p);
    }
    Ok(())
}

/// Keep the local Pose. A missing destination unlinks the child. An explicit
/// index is the final, clamped sibling slot. Without it, leave an existing
/// link in place or append a new one. ChildOf hooks own the reverse index.
pub fn reparent(
    ecs: &mut EcsWorld,
    child: Entity,
    dest: Option<Entity>,
    index: Option<usize>,
) -> Result<()> {
    validate_parent(ecs, child, dest)?;
    let changed = parent(ecs, child) != dest;
    match (dest, index) {
        (Some(p), Some(i)) => {
            ecs.entity_mut(p).insert_child(i, child);
        }
        (Some(p), None) if changed => ecs.try_insert_component(child, Parent(p))?,
        (None, _) if changed => {
            ecs.entity_mut(child).remove::<Parent>();
        }
        _ => return Ok(()),
    }
    if changed
        && ecs.get::<WorldTransform>(child).is_some()
        && let Some(mut pose) = ecs.get_mut::<Pose>(child)
    {
        use crate::ecs::DetectChangesMut;
        pose.set_changed();
    }
    Ok(())
}

/// Attach a validated file's freshly spawned rows after resolving all local
/// IDs. Each tuple is (child, parent, authored order). Validation of the whole
/// source forest already excluded cycles and duplicate keys. No ancestor
/// walk per row is needed, even for a deep chain.
pub(crate) fn attach_ordered(
    ecs: &mut EcsWorld,
    links: &mut [(Entity, Entity, u32)],
) -> Result<()> {
    links.sort_unstable_by_key(|&(_, p, order)| (p, order));
    for &(child, p, _) in links.iter() {
        ensure(
            ecs.contains_entity(p) && parent(ecs, child).is_none(),
            "invalid file link",
        )?;
        ecs.try_insert_component(child, Parent(p))?;
    }
    Ok(())
}

/// Source order keys can be sparse and can include unloaded rows. Only rank
/// the mounted siblings, excluding the row being moved.
pub fn apply_source_order(ecs: &mut EcsWorld, child: Entity, dest: Option<Entity>) -> Result<()> {
    let slot = dest.and_then(|p| {
        let h = ecs.get::<Hierarchy>(child)?;
        Some(
            children(ecs, p)
                .iter()
                .filter(|&&e| {
                    e != child
                        && ecs
                            .get::<Hierarchy>(e)
                            .is_some_and(|other| other.order < h.order)
                })
                .count(),
        )
    });
    reparent(ecs, child, dest, slot)
}

/// Resolve live local edits even when the propagation schedule has not run yet.
pub fn live_model(ecs: &EcsWorld, mut cursor: Option<Entity>) -> Result<Mat4> {
    let mut model = Mat4::IDENTITY;
    let mut remaining = ecs.entity_count();
    while let Some(e) = cursor {
        ensure(remaining > 0, "hierarchy parent cycle")?;
        remaining -= 1;
        let local = ecs
            .get::<Pose>(e)
            .ok_or_else(|| Error("missing hierarchy pose".into()))?;
        model = local.matrices().0 * model;
        cursor = parent(ecs, e);
    }
    Ok(model)
}

/// Calculate the local Pose for a world-preserving move before recording an
/// undo patch or touching the relation. Pose cannot represent a general shear.
pub fn reparent_pose(ecs: &EcsWorld, child: Entity, dest: Option<Entity>) -> Result<Pose> {
    validate_parent(ecs, child, dest)?;
    let target = live_model(ecs, dest)?;
    ensure(target.determinant() != 0., "singular parent transform")?;
    let local = target.inverse() * live_model(ecs, Some(child))?;
    ensure(local.is_finite(), "singular parent transform")?;
    let (scale, rot, pos) = local.to_scale_rotation_translation();
    let (x, y, z) = rot.to_euler(glam::EulerRot::XYZEx);
    let value = Pose {
        translation: pos.to_array(),
        rotation: [x, y, z],
        scale: scale.to_array(),
    };
    ensure(
        value.valid() && value.matrices().0.abs_diff_eq(local, 0.0005),
        "cannot preserve world pose",
    )?;
    Ok(value)
}

pub(super) fn rebase(world: &mut super::World, e: Entity, dest: Option<Entity>) -> Result<()> {
    if parent(&world.ecs, e) == dest {
        return Ok(());
    }
    let value = reparent_pose(&world.ecs, e, dest)?;
    reparent(&mut world.ecs, e, dest, None)?;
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
                stack.extend(descendants.iter().rev().map(|&e| (e, model)));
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
    // An authored chain can be much deeper than the native thread stack.
    let mut stack = smallvec::SmallVec::<[_; 4]>::new();
    stack.push((entity, parent_model, parent_dirty));
    while let Some((entity, parent_model, parent_dirty)) = stack.pop() {
        let Ok(entity_ref) = ecs.get_entity(entity) else {
            continue;
        };
        let Some(local_ref) = entity_ref.get_ref::<Pose>() else {
            continue;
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
        stack.extend(
            children(ecs, entity)
                .iter()
                .rev()
                .map(|&child| (child, world_model, dirty)),
        );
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
    use crate::{
        fileloader::{
            cooked::{CellAsset, CellId, StreamingBucketConfig, WorldManifest},
            ecs_asset::{PersistentId, Record},
            mount::MapFile,
            uid::AssetUid,
            world_format::cell_codec::{DecodedCell, MapEntry, Purpose, digest},
        },
        foundation::{TargetId, ViewId, WorldId},
        scene::{AssetStore, CellMembership, Name, World, components::Hierarchy},
    };

    fn row(id: u32, parent: Option<u32>, order: u32) -> Record {
        let mut row = Record::new(id);
        row.put(Name(id.to_string()));
        row.put(Pose::default());
        row.put(Hierarchy { parent, order });
        row
    }

    #[test]
    fn map_keeps_source_hierarchy_only_for_edit() {
        let uid = |name| AssetUid::deterministic("hierarchy", name);
        let cell = CellAsset {
            name: "root".into(),
            entities: vec![row(1, None, 10), row(7, Some(1), 42)],
            ..Default::default()
        };
        let bytes = DecodedCell::build(uid("map"), uid("root"), cell, &Default::default())
            .unwrap()
            .encode()
            .unwrap();
        for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
            let entry = MapEntry {
                manifest: WorldManifest {
                    world_uid: uid("map"),
                    name: "map".into(),
                    lighting_path: Default::default(),
                    post_process: Default::default(),
                    spatial_axes: Default::default(),
                    buckets: StreamingBucketConfig::default_buckets(),
                    data_layers: vec![],
                    persistent_cell: uid("root"),
                    cells: vec![],
                    groups: vec![],
                },
                revision: "r1".into(),
                platform: "pc".into(),
                purpose,
                hierarchy_uid: uid("tree"),
                hashes: [
                    (uid("tree"), digest(b"tree")),
                    (uid("root"), digest(&bytes)),
                ]
                .into(),
            };
            let file = MapFile::decode(uid("entry"), &entry.encode().unwrap()).unwrap();
            let root = file.decode_cell(uid("root"), &bytes).unwrap();
            let w = World::from_map(
                WorldId(1),
                root,
                &AssetStore::default(),
                1,
                1,
                TargetId(1),
                ViewId(1),
            )
            .unwrap();
            let (p, c) = (w.source_id_to_entity[&1], w.source_id_to_entity[&7]);
            assert!(w.ecs.get::<Parent>(p).is_none());
            assert!(w.ecs.get::<Children>(c).is_none());
            assert_eq!(w.ecs.get::<Parent>(c).unwrap().parent(), p);
            assert_eq!(w.ecs.get::<PersistentId>(c).unwrap().0, 7);
            assert_eq!(
                w.ecs.get::<Hierarchy>(p).is_some(),
                purpose == Purpose::Edit,
                "{purpose:?}"
            );
            assert_eq!(
                w.ecs.get::<Hierarchy>(c).map(|h| (h.parent, h.order)),
                (purpose == Purpose::Edit).then_some((Some(1), 42))
            );
        }
    }

    #[test]
    fn file_order_is_independent_of_row_order_and_ids() {
        let mut w = World::new(crate::gameplay::WORLD_PLAY);
        let cell = CellAsset {
            name: "shuffled".into(),
            cell_id: CellId(3),
            entities: vec![row(2, Some(1), 90), row(1, None, 0), row(8, Some(1), 12)],
            ..Default::default()
        };
        let ids = w
            .mount_cell(&cell, &AssetStore::default(), TargetId(1))
            .unwrap();
        assert_eq!(
            w.ecs.get::<Children>(ids[1]).unwrap().as_ref(),
            [ids[2], ids[0]]
        );
        assert!(ids.iter().all(|&e| w.ecs.get::<Hierarchy>(e).is_none()));
        assert_eq!(
            w.despawn_entity_tree(ids[1], None),
            [ids[1], ids[2], ids[0]]
        );
    }

    #[test]
    fn cell_unload_keeps_other_members_below_linked_gameplay_children() {
        let mut w = World::new(WorldId(1));
        let a = w.ecs.spawn(CellMembership(CellId(1))).id();
        let bridge = w.ecs.spawn(Parent(a)).id();
        let b = w
            .ecs
            .spawn((Parent(bridge), CellMembership(CellId(2))))
            .id();
        let leaf = w.ecs.spawn(Parent(b)).id();
        w.unmount_cell(CellId(1), None);
        assert!(!w.ecs.contains_entity(bridge));
        assert!(w.ecs.contains_entity(b));
        assert!(w.ecs.get::<Parent>(b).is_none());
        assert_eq!(w.ecs.get::<Parent>(leaf).unwrap().parent(), b);
        w.unmount_cell(CellId(2), None);
        assert!(!w.ecs.contains_entity(leaf));
    }

    #[test]
    fn hierarchy_deep_batch_and_dynamic_parent_checks() {
        let mut world = World::new(WorldId(1));
        let pose = Pose {
            translation: [1., 0., 0.],
            ..Default::default()
        };
        let ids: Vec<_> = world.ecs.spawn_batch(vec![pose; 4096]).collect();
        let mut links: Vec<_> = ids
            .windows(2)
            .rev()
            .map(|pair| (pair[1], pair[0], 0))
            .collect();
        attach_ordered(&mut world.ecs, &mut links).unwrap();
        propagate_mounted(&mut world.ecs, &ids, None);
        let last = *ids.last().unwrap();
        assert_eq!(
            world
                .ecs
                .get::<WorldTransform>(last)
                .unwrap()
                .model
                .w_axis
                .x,
            4096.
        );
        assert!(world.set_parent(ids[0], last).is_err());
        assert!(world.set_parent(last, Entity::PLACEHOLDER).is_err());
        assert_eq!(subtree(&world.ecs, ids[0]).collect::<Vec<_>>(), ids);
        let independent = world
            .ecs
            .spawn((CellMembership(CellId(42)), Parent(last)))
            .id();
        assert_eq!(world.despawn_entity_tree(ids[0], None), ids);
        assert!(world.ecs.contains_entity(independent));
        assert!(parent(&world.ecs, independent).is_none());
    }

    #[test]
    fn hierarchy_detached_subtree_survives_parent_exit_and_retries_failed_restore() {
        use crate::{
            application::Application,
            scene::streaming::edit_residency::{EditAddress, ResidenceAction, ResidenceEdit},
        };
        let id = WorldId(1);
        let mut world = World::new(id);
        let map = AssetUid::deterministic("hierarchy", "edits");
        world.set_root_scene_uid(map);
        world.set_source_editing(true);
        let mut cell = CellAsset {
            name: "source".into(),
            entities: vec![
                row(1, None, 0),
                row(2, Some(1), 10),
                row(3, Some(1), 40),
                row(4, Some(2), 0),
            ],
            ..Default::default()
        };
        cell.entities[0].put(Pose {
            translation: [3., 0., 0.],
            ..Default::default()
        });
        let store = AssetStore::default();
        let mounted = world.mount_cell(&cell, &store, TargetId(1)).unwrap();
        let (p, c, d) = (mounted[0], mounted[1], mounted[3]);
        world.ecs.get_mut::<Pose>(c).unwrap().translation[0] = 8.;
        let edit = ResidenceEdit {
            world: id,
            instance: world.instance_id,
            address: EditAddress { map, path: vec![2] },
            change: 1,
            action: ResidenceAction::Detach,
        };
        let mut app = Application::default();
        app.worlds.insert(id, world);
        let run = |app: &mut Application, action| {
            assert!(app.dispatch(ResidenceEdit {
                action,
                ..edit.clone()
            }));
            let w = app.worlds.get_mut(&id).unwrap();
            w.commit_residence();
            w.take_residence_receipts().pop().unwrap()
        };
        assert!(run(&mut app, ResidenceAction::Detach).error.is_none());
        let w = app.worlds.get_mut(&id).unwrap();
        assert_eq!(children(&w.ecs, p), [c, mounted[2]]);
        w.unmount_cell(CellId::PERSISTENT, None);
        assert_eq!(parent(&w.ecs, c), None);
        assert_eq!(parent(&w.ecs, d), Some(c));
        assert_eq!(w.ecs.get::<Pose>(c).unwrap().translation[0], 11.);
        let restored = w.mount_cell(&cell, &store, TargetId(1)).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(w.resolve_instance_path(&[2]), Some(c));
        assert_eq!(w.resolve_instance_path(&[4]), Some(d));
        let new_parent = restored[0];
        w.set_parent(new_parent, d).unwrap();
        let failed = run(&mut app, ResidenceAction::Restore);
        assert!(failed.error.is_some());
        assert_eq!(failed.pending_change, Some(1));
        let w = app.worlds.get_mut(&id).unwrap();
        assert!(w.ecs.get::<CellMembership>(c).is_none());
        assert_eq!(parent(&w.ecs, c), None);
        reparent(&mut w.ecs, new_parent, None, None).unwrap();
        assert!(run(&mut app, ResidenceAction::Restore).error.is_none());
        let w = &app.worlds[&id];
        assert_eq!(children(&w.ecs, new_parent), [c, restored[1]]);
        assert_eq!(w.ecs.get::<Pose>(c).unwrap().translation[0], 8.);
        assert_eq!(w.ecs.get::<Hierarchy>(c).unwrap().order, 10);
        assert_eq!(w.source_id_to_entity[&4], d);
        assert_eq!(w.iter_edit_instances().count(), 4);
    }

    #[test]
    fn hierarchy_rollback_discards_only_new_links_and_source_ids() {
        use crate::scene::FilePlacement;
        let mut w = World::new(WorldId(1));
        let saved = w.ecs.spawn(Pose::default()).id();
        let old = w.ecs.spawn(Parent(saved)).id();
        w.source_id_to_entity.insert(1, saved);
        let records = [row(2, Some(3), 0), row(3, Some(1), 1), row(4, Some(9), 0)];
        let before = w.ecs.entity_count();
        let result = w.spawn_cell_records(
            FilePlacement {
                id: CellId::PERSISTENT,
                owner: None,
                local_offset: Default::default(),
                groups: None,
                decoded: None,
                models: &Default::default(),
                skip: None,
            },
            &records,
            Vec::new(),
            &AssetStore::default(),
            TargetId(1),
        );
        assert!(result.is_err());
        assert_eq!(w.ecs.entity_count(), before);
        assert_eq!(children(&w.ecs, saved), [old]);
        assert_eq!(w.source_id_to_entity, [(1, saved)].into());
    }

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
