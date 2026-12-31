use super::{Children, Parent, Pose, WorldTransform, components::Hierarchy};
use crate::ecs::{EcsWorld, EcsWorldExt, Entity, Tick, With, Without};
use crate::foundation::math::{Affine3, Mat4};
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
    stack: Vec<(Entity, Affine3)>,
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

/// Rotated or scaled Cells share this immutable placement. The runtime
/// CellId also identifies the space when only part of a file is restored.
#[derive(crate::ecs::Component, Clone)]
pub(crate) struct CellSpace(std::sync::Arc<Space>);
struct Space {
    id: super::CellId,
    offset: Affine3,
}

impl CellSpace {
    pub(super) fn new(id: super::CellId, offset: Affine3) -> Self {
        Self(std::sync::Arc::new(Space { id, offset }))
    }
}

#[inline]
fn placed_parent<'a>(
    model: Affine3,
    entity: Entity,
    dest: Option<Entity>,
    lookup: impl Fn(Entity) -> Option<&'a CellSpace>,
) -> Affine3 {
    if let Some(space) = lookup(entity)
        && dest
            .and_then(lookup)
            .is_none_or(|other| other.0.id != space.0.id)
    {
        return model * space.0.offset;
    }
    model
}

/// Resolve live local edits even when the propagation schedule has not run yet.
pub fn live_model(ecs: &EcsWorld, entity: Option<Entity>) -> Result<Mat4> {
    live_affine(ecs, entity).map(Into::into)
}

fn live_affine(ecs: &EcsWorld, mut cursor: Option<Entity>) -> Result<Affine3> {
    let mut model = Affine3::IDENTITY;
    let mut remaining = ecs.entity_count();
    while let Some(e) = cursor {
        ensure(remaining > 0, "hierarchy parent cycle")?;
        remaining -= 1;
        let local = ecs
            .get::<Pose>(e)
            .ok_or_else(|| Error("missing hierarchy pose".into()))?;
        cursor = parent(ecs, e);
        let base = placed_parent(Affine3::IDENTITY, e, cursor, |id| ecs.get(id));
        model = base * local.affine() * model;
    }
    Ok(model)
}

/// World basis in which a local Pose is edited, including any Cell offset.
pub fn pose_basis(ecs: &EcsWorld, child: Entity, dest: Option<Entity>) -> Result<Mat4> {
    let model = live_affine(ecs, dest)?;
    Ok(placed_parent(model, child, dest, |id| ecs.get(id)).into())
}

/// Calculate the local Pose for a world-preserving move before recording an
/// undo patch or touching the relation. Pose cannot represent a general shear.
pub fn reparent_pose(ecs: &EcsWorld, child: Entity, dest: Option<Entity>) -> Result<Pose> {
    validate_parent(ecs, child, dest)?;
    let target = pose_basis(ecs, child, dest)?;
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
        value.valid() && Mat4::from(value.affine()).abs_diff_eq(local, 0.0005),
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
    spaces: Query<&CellSpace>,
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
    let has_spaces = !spaces.is_empty();
    let base = |entity, matrix| {
        if has_spaces {
            let dest = parents.get(entity).ok().map(Parent::parent);
            placed_parent(matrix, entity, dest, |id| spaces.get(id).ok())
        } else {
            matrix
        }
    };
    if branches.is_empty() {
        // No changed ancestor can affect a second entity. Walk the changed
        // leaves in storage order and reuse a stationary parent's matrix.
        let (mut leaves, matrices) = poses.p0();
        for (entity, local, parent, current) in &mut leaves {
            let matrix = parent_matrix(parent.map(Parent::parent), &mut last_parent, |e| {
                matrices.get(e).ok().map(|wt| wt.model)
            });
            update_matrix(entity, local, current, base(entity, matrix), &mut commands);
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
            let model = update_matrix(entity, local, current, base(entity, parent), &mut commands);
            if let Ok(descendants) = children.get(entity) {
                stack.extend(descendants.iter().rev().map(|&e| (e, model)));
            }
        }
    }
}

#[inline]
fn parent_matrix(
    parent: Option<Entity>,
    last: &mut Option<(Entity, Affine3)>,
    lookup: impl FnOnce(Entity) -> Option<Affine3>,
) -> Affine3 {
    let Some(entity) = parent else {
        return Affine3::IDENTITY;
    };
    if let Some((id, matrix)) = *last
        && id == entity
    {
        return matrix;
    }
    let matrix = lookup(entity).unwrap_or(Affine3::IDENTITY);
    *last = Some((entity, matrix));
    matrix
}

#[cfg(test)]
thread_local! {
    static COMPOSITIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[inline]
fn compose(parent: Affine3, local: &Pose) -> Affine3 {
    #[cfg(test)]
    COMPOSITIONS.set(COMPOSITIONS.get() + 1);
    if local.rotation == [0.; 3] && local.scale == [1.; 3] {
        Affine3 {
            translation: parent.transform_point3(local.translation.into()),
            ..parent
        }
    } else {
        parent * local.affine()
    }
}

#[inline]
fn update_matrix(
    entity: Entity,
    local: &Pose,
    current: Option<Mut<WorldTransform>>,
    parent: Affine3,
    commands: &mut Commands,
) -> Affine3 {
    let model = compose(parent, local);
    if let Some(mut wt) = current {
        if wt.model != model {
            wt.model = model;
        }
    } else {
        commands.entity(entity).insert(WorldTransform { model });
    }
    model
}

/// Standalone propagation uses the caller's change tick. Only visit a dirty
/// subtree at its highest dirty node, just as in the scheduled path.
pub fn propagate_transforms(ecs: &mut EcsWorld, since_tick: Tick) {
    let dirty = ecs.last_change_tick_scope(since_tick, |ecs| {
        ecs.query_filtered::<Entity, (With<Pose>, NeedsTransform)>()
            .iter(ecs)
            .chain(
                ecs.removed::<Parent>()
                    .filter(|&e| ecs.get::<Pose>(e).is_some()),
            )
            .collect::<HashSet<_>>()
    });
    'roots: for &root in &dirty {
        let dest = parent(ecs, root);
        let mut cursor = dest;
        while let Some(e) = cursor {
            if dirty.contains(&e) {
                continue 'roots;
            }
            cursor = parent(ecs, e);
        }
        propagate_branch(ecs, root, dest);
    }
}

/// Newly mounted descendants need world-space bounds for this tick's LOD pass.
pub(super) fn propagate_mounted(ecs: &mut EcsWorld, spawned: &[Entity], owner: Option<Entity>) {
    let parent_model = owner
        .and_then(|e| ecs.get::<WorldTransform>(e))
        .map_or(Affine3::IDENTITY, |wt| wt.model);
    for &entity in spawned {
        if parent(ecs, entity) == owner {
            visit(ecs, entity, parent_model);
        }
    }
}

pub(super) fn propagate_branch(ecs: &mut EcsWorld, entity: Entity, dest: Option<Entity>) {
    let parent_model = dest
        .and_then(|e| ecs.get::<WorldTransform>(e))
        .map_or(Affine3::IDENTITY, |wt| wt.model);
    visit(ecs, entity, parent_model);
}

fn visit(ecs: &mut EcsWorld, entity: Entity, parent_model: Affine3) {
    // An authored chain can be much deeper than the native thread stack.
    let mut stack = smallvec::SmallVec::<[_; 4]>::new();
    stack.push((entity, parent_model));
    while let Some((entity, parent_model)) = stack.pop() {
        let Some(local) = ecs.get::<Pose>(entity) else {
            continue;
        };
        let base = placed_parent(parent_model, entity, parent(ecs, entity), |id| ecs.get(id));
        let model = compose(base, local);
        if let Some(mut wt) = ecs.get_mut::<WorldTransform>(entity) {
            if wt.model != model {
                wt.model = model;
            }
        } else {
            ecs.entity_mut(entity).insert(WorldTransform { model });
        }
        stack.extend(
            children(ecs, entity)
                .iter()
                .rev()
                .map(|&child| (child, model)),
        );
    }
}

type DerivedPose = crate::binding::Resolved<Pose>;
type NeedsResolvedTransform = Or<(
    Changed<DerivedPose>,
    Changed<WorldTransform>,
    Changed<Parent>,
    Without<WorldTransform>,
)>;
type ResolvedPoses<'w, 's> = ParamSet<
    'w,
    's,
    (
        Query<'static, 'static, Entity, (With<Pose>, With<DerivedPose>, NeedsResolvedTransform)>,
        Query<
            'static,
            'static,
            (
                &'static Pose,
                Option<&'static DerivedPose>,
                Option<&'static mut WorldTransform>,
            ),
        >,
    ),
>;

/// Propagates `Resolved<Pose>` changes (and base restoration on `Resolved<Pose>` removal)
/// immediately after `publish_volumes`. Skips stationary frames in O(1).
pub(crate) fn propagate_resolved_poses(
    mut removed: RemovedComponents<DerivedPose>,
    (parents, children): (Query<&Parent>, Query<&Children>),
    spaces: Query<&CellSpace>,
    mut queries: ResolvedPoses,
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
    for e in &queries.p0() {
        if branches.insert(e) {
            roots.push(e);
        }
    }
    let mut poses = queries.p1();
    if !removed.is_empty() {
        for e in removed.read() {
            if poses.contains(e) && branches.insert(e) {
                roots.push(e);
            }
        }
    }
    if roots.is_empty() {
        return;
    }
    let mut last_parent = None;
    let has_spaces = !spaces.is_empty();
    let base = |entity, matrix| {
        if has_spaces {
            let dest = parents.get(entity).ok().map(Parent::parent);
            placed_parent(matrix, entity, dest, |id| spaces.get(id).ok())
        } else {
            matrix
        }
    };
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
            poses.get(e).ok().and_then(|(_, _, wt)| wt).map(|wt| wt.model)
        });
        stack.push((root, matrix));
        while let Some((entity, parent)) = stack.pop() {
            let Ok((local, derived, current)) = poses.get_mut(entity) else {
                continue;
            };
            let effective = derived.map_or(local, |p| &p.0);
            let model =
                update_matrix(entity, effective, current, base(entity, parent), &mut commands);
            if let Ok(descendants) = children.get(entity) {
                stack.extend(descendants.iter().rev().map(|&e| (e, model)));
            }
        }
    }
}

/// Immediate propagation for standalone publish or gameplay retirement outside the frame schedule.
pub(crate) fn propagate_resolved_poses_now(ecs: &mut EcsWorld) {
    let mut root_set = HashSet::new();
    let mut roots = Vec::new();
    for e in ecs
        .query_filtered::<Entity, (With<Pose>, With<DerivedPose>)>()
        .iter(ecs)
    {
        if root_set.insert(e) {
            roots.push(e);
        }
    }
    for e in ecs.removed::<DerivedPose>() {
        if ecs.get::<Pose>(e).is_some() && root_set.insert(e) {
            roots.push(e);
        }
    }
    if roots.is_empty() {
        return;
    }
    let mut stack = smallvec::SmallVec::<[_; 8]>::new();
    'roots: for &root in &roots {
        let dest = parent(ecs, root);
        let mut cursor = dest;
        while let Some(e) = cursor {
            if root_set.contains(&e) {
                continue 'roots;
            }
            cursor = parent(ecs, e);
        }
        let parent_model = dest
            .and_then(|p| ecs.get::<WorldTransform>(p))
            .map_or(Affine3::IDENTITY, |wt| wt.model);
        stack.push((root, parent_model));
        while let Some((entity, parent_model)) = stack.pop() {
            let Some(base_pose) = ecs.get::<Pose>(entity).copied() else {
                continue;
            };
            let local = ecs.get::<DerivedPose>(entity).map_or(base_pose, |p| p.0);
            let basis = placed_parent(parent_model, entity, parent(ecs, entity), |id| ecs.get(id));
            let model = compose(basis, &local);
            if let Some(mut wt) = ecs.get_mut::<WorldTransform>(entity) {
                if wt.model != model {
                    wt.model = model;
                }
            } else {
                ecs.entity_mut(entity).insert(WorldTransform { model });
            }
            stack.extend(children(ecs, entity).iter().rev().map(|&child| (child, model)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{DetectChanges, Schedule};
    use crate::{
        fileloader::{
            cooked::{CellAsset, CellId, StreamingBucketConfig, WorldManifest},
            ecs_asset::{PersistentId, Record},
            mount::ColumnMap,
            uid::AssetUid,
            world_format::cell_codec::{MapEntry, Purpose, digest},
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
        for purpose in [Purpose::Edit, Purpose::Play, Purpose::Release] {
            let bytes = crate::fileloader::world_format::columns::fixture::encode(
                uid("map"),
                uid("root"),
                &cell,
                &Default::default(),
                purpose,
            )
            .unwrap();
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
            let file = ColumnMap::decode(uid("entry"), &entry.encode().unwrap()).unwrap();
            let root = file.prepare_cell(uid("root"), &bytes).unwrap();
            let w = World::from_column_map(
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
                .translation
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
        let result = w.spawn_source_records(
            FilePlacement {
                id: CellId::PERSISTENT,
                owner: None,
                local_offset: Default::default(),
                groups: None,
                models: &Default::default(),
                skip: None,
            },
            &records,
            &AssetStore::default(),
            TargetId(1),
        );
        assert!(result.is_err());
        assert_eq!(w.ecs.entity_count(), before);
        assert_eq!(children(&w.ecs, saved), [old]);
        assert_eq!(w.source_id_to_entity, [(1, saved)].into());
    }

    #[test]
    fn affine_dense_column_layout() {
        use crate::scene::WorldBounds;

        let mut ecs = EcsWorld::new();
        let ids: Vec<_> = ecs
            .spawn_batch(
                [(
                    Pose::default(),
                    WorldTransform::default(),
                    WorldBounds::default(),
                ); 64],
            )
            .collect();
        fn check<T: crate::ecs::Component>(ecs: &EcsWorld, ids: &[Entity], size: usize) {
            let info = ecs
                .components()
                .get_info(ecs.component_id::<T>().unwrap())
                .unwrap();
            let address = |e| std::ptr::from_ref(ecs.get::<T>(e).unwrap()).addr();
            let stride = address(ids[1]) - address(ids[0]);
            let bytes = ids.len() * info.layout().size();
            eprintln!(
                "{} rows={} stride={stride} inline={bytes}",
                std::any::type_name::<T>(),
                ids.len()
            );
            assert_eq!(info.layout().size(), size);
            for pair in ids.windows(2) {
                assert_eq!(address(pair[1]) - address(pair[0]), size);
            }
        }
        check::<Pose>(&ecs, &ids, 36);
        check::<WorldTransform>(&ecs, &ids, 48);
        check::<WorldBounds>(&ecs, &ids, 16);
    }

    #[test]
    fn affine_level_cell_and_nested_pose_keep_shear_and_fixed_sphere() {
        use crate::scene::{FilePlacement, LodSpec, WorldBounds};

        let mut w = World::new(WorldId(1));
        let level = Pose {
            translation: [11., -9., 3.],
            rotation: [0.1, -0.4, 0.5],
            scale: [-3., 1., 2.],
        };
        let offset = Pose {
            translation: [0., 5., 1.],
            rotation: [0., 0., std::f32::consts::FRAC_PI_4],
            scale: [2.; 3],
        };
        let root = Pose {
            translation: [2., 0., -7.],
            rotation: [0.6, -0.2, 0.],
            scale: [1., 2., -0.5],
        };
        let child = Pose {
            rotation: [0.1, 0.3, 0.7],
            ..root
        };
        let anchor = w.ecs.spawn(level).id();
        propagate_transforms(&mut w.ecs, Tick::new(0));
        let mut rows = [row(1, None, 0), row(2, Some(1), 0)];
        rows[0].put(root);
        rows[1].put(child);
        let center = [3., 4., -1.];
        rows[1].put(LodSpec {
            bounds_override: Some((center, 2.)),
            parent_group: Some(1),
            ..Default::default()
        });
        let (ids, _, _) = w
            .spawn_source_records(
                FilePlacement {
                    id: CellId(4),
                    owner: Some(anchor),
                    local_offset: offset,
                    groups: None,
                    models: &Default::default(),
                    skip: None,
                },
                &rows,
                &AssetStore::default(),
                TargetId(1),
            )
            .unwrap();
        let placement = level.matrices().0 * offset.matrices().0;
        assert!(
            w.ecs
                .get::<WorldTransform>(ids[1])
                .unwrap()
                .matrix()
                .abs_diff_eq(placement * root.matrices().0 * child.matrices().0, 2e-5)
        );
        let mut schedule = Schedule::default();
        schedule.add_systems(propagate_dirty_transforms);
        for dx in [0., 1.] {
            w.ecs.get_mut::<Pose>(ids[0]).unwrap().translation[0] = root.translation[0] + dx;
            schedule.run(&mut w.ecs);
            let parent = placement * Mat4::from_translation(glam::Vec3::X * dx) * root.matrices().0;
            for (e, expected) in [(ids[0], parent), (ids[1], parent * child.matrices().0)] {
                let model = w.ecs.get::<WorldTransform>(e).unwrap().matrix();
                assert!(
                    model.abs_diff_eq(expected, 2e-5),
                    "{model:?} vs {expected:?}"
                );
                assert!(
                    live_model(&w.ecs, Some(e))
                        .unwrap()
                        .abs_diff_eq(expected, 2e-5)
                );
            }
            let bounds = w.ecs.get::<WorldBounds>(ids[1]).unwrap();
            assert!(
                bounds
                    .center
                    .abs_diff_eq(placement.transform_point3(center.into()), 1e-5)
            );
            // The longest column is shorter than the true stretch (6) after this shear.
            assert!((bounds.radius - 12.).abs() < 1e-4, "{bounds:?}");
        }
    }

    #[test]
    fn affine_restored_child_uses_live_parent_and_samples_its_model_at_mount() {
        use crate::scene::{FilePlacement, WorldBounds, components::mesh_definition::tests::tower};
        let mut world = World::new(WorldId(1));
        let store = AssetStore::default();
        let offset = Pose {
            translation: [-7., 1., 2.],
            rotation: [0.5, 0., -0.6],
            scale: [1., 3., -2.],
        };
        let parent_pose = Pose {
            rotation: [0., 0.3, 0.5],
            ..Default::default()
        };
        let child_pose = Pose {
            translation: [3., 2., 1.],
            ..Default::default()
        };
        let mut cell = CellAsset {
            name: "restore".into(),
            local_offset: offset,
            entities: vec![row(1, None, 0)],
            ..Default::default()
        };
        cell.entities[0].put(parent_pose);
        let p = world.mount_cell(&cell, &store, TargetId(1)).unwrap()[0];
        let (mut model, spec) = tower();
        model.aabb_min = [0.; 3];
        model.aabb_max = [2.; 3];
        cell.models.insert(model.uid, model);
        let mut child = row(2, Some(1), 0);
        child.put(child_pose);
        child.put(spec);
        cell.entities.push(child);
        COMPOSITIONS.set(0);
        let (ids, _, _) = world
            .spawn_source_records(
                FilePlacement {
                    id: cell.cell_id,
                    owner: None,
                    local_offset: offset,
                    groups: None,
                    models: &cell.models,
                    skip: Some(&[1].into()),
                },
                &cell.entities,
                &store,
                TargetId(1),
            )
            .unwrap();
        assert_eq!(COMPOSITIONS.get(), 1);
        let e = ids[0];
        assert_eq!(parent(&world.ecs, e), Some(p));
        let expected = offset.matrices().0 * parent_pose.matrices().0 * child_pose.matrices().0;
        assert!(
            world
                .ecs
                .get::<WorldTransform>(e)
                .unwrap()
                .matrix()
                .abs_diff_eq(expected, 1e-5)
        );
        let center = world.ecs.get::<WorldBounds>(e).unwrap().center;
        assert!(center.abs_diff_eq(expected.transform_point3(glam::Vec3::ONE), 1e-5));
    }

    #[test]
    fn affine_pose_rebase_preserves_world_matrix_or_rejects_shear_before_relinking() {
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
        let model = world.ecs.get::<WorldTransform>(child).unwrap().matrix();
        assert!(model.abs_diff_eq(original.matrices().0, 1e-5));

        assert!(rebase(&mut world, child, Some(other)).is_err());
        assert_eq!(world.ecs.get::<Parent>(child).unwrap().parent(), parent);
        assert_eq!(world.ecs.get::<Pose>(child), Some(&local));
        assert_eq!(children(&world.ecs, parent), [child]);
        assert!(children(&world.ecs, other).is_empty());
        assert_eq!(
            world.ecs.get::<WorldTransform>(child).unwrap().matrix(),
            model
        );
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
    fn affine_dirty_roots_visit_overlapping_subtrees_once() {
        let mut ecs = EcsWorld::new();
        let root = ecs.spawn(Pose::default()).id();
        let middle = ecs.spawn((Parent(root), Pose::default())).id();
        let leaf = ecs.spawn((Parent(middle), Pose::default())).id();
        let sibling = ecs.spawn((Parent(root), Pose::default())).id();
        let independent = ecs.spawn(Pose::default()).id();
        let mut schedule = Schedule::default();
        schedule.set_executor(crate::ecs::schedule::SingleThreadedExecutor::new());
        schedule.add_systems(propagate_dirty_transforms);
        let mut run = |ecs: &mut EcsWorld, expected| {
            COMPOSITIONS.set(0);
            schedule.run(ecs);
            assert_eq!(COMPOSITIONS.get(), expected);
        };
        run(&mut ecs, 5);
        let tick = |ecs: &EcsWorld, e: Entity| {
            ecs.entity(e)
                .get_ref::<WorldTransform>()
                .unwrap()
                .last_changed()
        };
        let untouched = tick(&ecs, independent);
        let same = tick(&ecs, sibling);
        run(&mut ecs, 0);
        for e in [middle, leaf] {
            ecs.get_mut::<Pose>(e).unwrap().translation[1] = 2.;
        }
        run(&mut ecs, 2);
        assert_eq!(tick(&ecs, sibling), same);
        assert_eq!(
            ecs.get::<WorldTransform>(leaf).unwrap().model.translation.y,
            4.
        );
        for e in [root, middle, leaf, sibling] {
            ecs.get_mut::<Pose>(e).unwrap().translation[0] = 1.;
        }
        run(&mut ecs, 4);
        assert_eq!(tick(&ecs, independent), untouched);
        assert_eq!(
            ecs.get::<WorldTransform>(leaf).unwrap().model.translation.x,
            3.
        );
        ecs.get_mut::<Pose>(leaf).unwrap().translation[0] = 2.;
        run(&mut ecs, 1);
        run(&mut ecs, 0);
        eprintln!(
            "compositions: initial 5, idle 0, branch + leaf 2, overlapping root 4, leaf 1, idle 0"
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
            assert_eq!(wt.matrix(), expected);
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
            assert_eq!(wt.matrix(), offset.matrices().0);
        }
    }
}
