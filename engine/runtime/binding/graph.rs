//! Only structural changes re-resolve declarations. Effective points can move
//! without recompiling a program or changing an installed set of writers.
use super::{
    ActiveBinding, BindingOwner, ProgramCache, Resolution, SampleId, VolumeBinding, resolve,
};
use crate::{
    ecs::{Changed, Entity, Or, Query, RemovedComponents, ResMut, Resource, With},
    fileloader::{
        cooked::LightKind,
        ecs_asset::{FalxComponent, PersistentId},
        uid::AssetUid,
    },
    scene::{
        Camera, CellMembership, EntityHandle, Environment, Light, LocalTransform, SoftEntityRef,
        Volume, VolumeListener, VolumeSampleMode, VolumeSamplePoint, World,
        components::registry,
        streaming::{demand, volume::Index},
    },
    volume::{CompiledTable, VolumeStats},
};
use glam::Mat4;
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Default, Resource)]
pub(crate) struct Changes(BTreeSet<Entity>);

type ChangedOwner = (
    With<VolumeBinding>,
    Or<(
        Changed<VolumeBinding>,
        Changed<PersistentId>,
        Changed<CellMembership>,
    )>,
);

pub(crate) fn collect_changes(
    declarations: Query<Entity, ChangedOwner>,
    mut removed: RemovedComponents<VolumeBinding>,
    mut changes: ResMut<Changes>,
) {
    changes.0.extend(&declarations);
    changes.0.extend(removed.read());
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Address {
    Path(AssetUid, Vec<u32>),
    // Runtime declarations can belong to a Cell without a PersistentId.
    Local(Entity, u32),
}

#[derive(Default)]
struct Watch {
    owners: BTreeSet<BindingOwner>,
    entity: Option<Entity>,
}

struct Link {
    address: Option<Address>,
    target: Option<Entity>,
    components: u8,
}

const POSE: u8 = 1;
const LIGHT: u8 = 2;
const ENV: u8 = 4;

#[derive(Default)]
struct Selection {
    dirty: bool,
    active: Vec<(BindingOwner, SampleId)>,
    points: Vec<VolumeSamplePoint>,
    errors: Vec<String>,
    conflicts: usize,
    waiting: usize,
}

#[derive(Default)]
struct Target {
    owners: BTreeSet<BindingOwner>,
    available: u8,
    components: u8,
    pose: Selection,
    other: Selection,
}

impl Target {
    fn invalidate(&mut self) {
        self.pose.dirty = true;
        self.other.dirty = true;
    }
}

#[derive(Default)]
pub(crate) struct Graph {
    declarations: HashMap<Entity, Vec<Link>>,
    addresses: HashMap<Address, Watch>,
    targets: BTreeMap<Entity, Target>,
    // A table generation owns all slots, even for otherwise unchanged groups.
    generation: u64,
    light: ProgramCache<Light>,
    environment: ProgramCache<Environment>,
    pose: ProgramCache<LocalTransform>,
}

impl World {
    /// An explicit listener wins even on the sun. Only an unconfigured
    /// directional light ignores local volumes by default.
    pub(crate) fn volume_listener_point(&self, target: EntityHandle) -> Option<VolumeSamplePoint> {
        if let Some(listener) = self.ecs.get::<VolumeListener>(target.entity) {
            return self.volume_sample_point(target, listener);
        }
        let mut listener = VolumeListener::default();
        if self
            .ecs
            .get::<Light>(target.entity)
            .is_some_and(|l| l.0.kind == LightKind::Directional)
        {
            listener.mode = VolumeSampleMode::World;
        }
        self.volume_sample_point(target, &listener)
    }
}

impl Graph {
    /// Remove all executable routes when a project layout is withdrawn. Keep
    /// address watches so the next valid layout can rebind existing declarations.
    pub(crate) fn retire(&mut self, world: &mut World) {
        let roots = crate::scene::hierarchy::pose_roots(&mut world.ecs);
        for &entity in self.targets.keys() {
            if let Ok(mut row) = world.ecs.get_entity_mut(entity) {
                row.remove::<(
                    super::Bound<Light>,
                    super::Resolved<Light>,
                    super::Bound<Environment>,
                    super::Resolved<Environment>,
                    super::Bound<LocalTransform>,
                    super::Resolved<LocalTransform>,
                )>();
            }
        }
        crate::scene::hierarchy::publish_poses(&mut world.ecs, roots);
        self.generation = 0;
        self.light = Default::default();
        self.environment = Default::default();
        self.pose = Default::default();
    }

    pub fn has_pose_targets(&self) -> bool {
        self.targets.values().any(|t| t.components & POSE != 0)
    }

    /// Validate live mappings against a proposed generation before committing
    /// any of its slots. An unloaded group will return to the waiting set.
    pub fn check_replacement(
        &self,
        world: &World,
        previous: &CompiledTable,
        next: &CompiledTable,
    ) -> crate::foundation::Result<()> {
        if previous.generation() == next.generation() {
            return Ok(());
        }
        for (&target, t) in &self.targets {
            for (owner, _) in t.pose.active.iter().chain(&t.other.active) {
                let Some(d) = world
                    .ecs
                    .get::<VolumeBinding>(owner.entity)
                    .and_then(|b| b.declarations.get(owner.index))
                else {
                    continue;
                };
                if next.group_id(&d.group).is_ok()
                    && let Err(error) = d.mappings(next, registry())
                    && d.mappings(previous, registry()).is_ok()
                {
                    return Err(crate::foundation::Error(format!(
                        "Volume target {target:?}, owner {owner:?}, group '{}': {error}",
                        d.group
                    )));
                }
            }
        }
        Ok(())
    }

    fn detach(&mut self, e: Entity) {
        let Some(links) = self.declarations.remove(&e) else {
            return;
        };
        for (index, link) in links.into_iter().enumerate() {
            let owner = BindingOwner { entity: e, index };
            if let Some(address) = link.address {
                let watch = self.addresses.get_mut(&address).unwrap();
                watch.owners.remove(&owner);
                if watch.owners.is_empty() {
                    self.addresses.remove(&address);
                }
            }
            if let Some(target) = link.target {
                let old = self.targets.get_mut(&target).unwrap();
                old.owners.remove(&owner);
                old.invalidate();
            }
        }
    }

    fn attach(&mut self, e: Entity, world: &World) {
        let Some(binding) = world.ecs.get::<VolumeBinding>(e) else {
            return;
        };
        let mut links = Vec::new();
        for (index, d) in binding.declarations.iter().enumerate() {
            let owner = BindingOwner { entity: e, index };
            let address = match &d.target {
                SoftEntityRef::SelfEntity => None,
                SoftEntityRef::Local { source_id } => Some(match world.instance_path(e) {
                    Some(mut path) => {
                        *path.last_mut().unwrap() = *source_id;
                        Address::Path(AssetUid::NIL, path)
                    }
                    None => Address::Local(e, *source_id),
                }),
                SoftEntityRef::InstancePath { root, path } => {
                    Some(Address::Path(*root, path.clone()))
                }
            };
            let target = if let Some(address) = &address {
                let watch = self.addresses.entry(address.clone()).or_default();
                watch.owners.insert(owner);
                watch.entity
            } else {
                (d.target == SoftEntityRef::SelfEntity).then_some(e)
            };
            let mut components = 0;
            for key in d.accepted.iter().chain(d.rules.iter().map(|r| &r.target)) {
                if d.disabled.contains(key) {
                    continue;
                }
                components |= match key.component.as_str() {
                    LocalTransform::KEY => POSE,
                    Light::KEY => LIGHT,
                    Environment::KEY => ENV,
                    _ => 0,
                };
            }
            if let Some(target) = target {
                let t = self.targets.entry(target).or_default();
                t.owners.insert(owner);
                t.components |= components;
                t.invalidate();
            }
            links.push(Link {
                target,
                address,
                components,
            });
        }
        self.declarations.insert(e, links);
    }

    pub fn reconcile(&mut self, world: &mut World, table: &CompiledTable, stats: &mut VolumeStats) {
        let changes = std::mem::take(&mut world.ecs.resource_mut::<Changes>().0);
        for e in changes {
            self.detach(e);
            self.attach(e, world);
        }
        // A single lookup per distinct path handles preload, detach, removal
        // and reappearance with a different Entity generation. No pin is held.
        for (address, watch) in &mut self.addresses {
            let entity = match address {
                Address::Path(root, path) if root.is_nil() || *root == world.root_scene_uid() => {
                    world.resolve_instance_path(path).filter(|&e| {
                        world.entity_handle(e).is_some() && demand::active(&world.ecs, e)
                    })
                }
                Address::Local(e, source_id) => world
                    .entity_handle(*e)
                    .and_then(|h| {
                        world.resolve_soft_entity(
                            h,
                            &SoftEntityRef::Local {
                                source_id: *source_id,
                            },
                        )
                    })
                    .map(|h| h.entity),
                _ => None,
            };
            if entity.is_none() {
                stats.waiting += watch.owners.len();
            }
            if watch.entity == entity {
                continue;
            }
            for &owner in &watch.owners {
                let link = &mut self.declarations.get_mut(&owner.entity).unwrap()[owner.index];
                if let Some(prev) = link.target {
                    let t = self.targets.get_mut(&prev).unwrap();
                    t.owners.remove(&owner);
                    t.invalidate();
                }
                link.target = entity;
                if let Some(next) = entity {
                    let t = self.targets.entry(next).or_default();
                    t.owners.insert(owner);
                    t.components |= link.components;
                    t.invalidate();
                }
            }
            watch.entity = entity;
        }
        self.targets
            .retain(|&e, _| world.entity_handle(e).is_some());
        if self.generation != table.generation() {
            self.generation = table.generation();
            self.pose = Default::default();
            self.light = Default::default();
            self.environment = Default::default();
            for t in self.targets.values_mut() {
                t.invalidate();
            }
        }
    }

    pub fn point(&self, e: Entity, sample: SampleId, pose: bool) -> Option<VolumeSamplePoint> {
        let target = self.targets.get(&e)?;
        let selection = if pose { &target.pose } else { &target.other };
        selection.points.get(sample.0 as usize).copied()
    }

    /// A pose-only route consumed the pre-rotation point. Mixed declarations
    /// display the post-pose point and retain both points in their field traces.
    pub fn declaration_point(
        &self,
        target: Entity,
        owner: BindingOwner,
    ) -> Option<VolumeSamplePoint> {
        let t = self.targets.get(&target)?;
        [&t.other, &t.pose].into_iter().find_map(|selection| {
            // prepare visits owners in BTreeSet order.
            let i = selection
                .active
                .binary_search_by_key(&owner, |&(o, _)| o)
                .ok()?;
            let (_, sample) = selection.active[i];
            selection.points.get(sample.0 as usize).copied()
        })
    }

    pub fn prepare(
        &mut self,
        world: &mut World,
        table: &CompiledTable,
        index: &Index,
        before: Option<&HashMap<Entity, Mat4>>,
        stats: &mut VolumeStats,
        errors: &mut Vec<String>,
    ) {
        let mask = if before.is_some() { POSE } else { LIGHT | ENV };
        let mut active = Vec::new();
        for (&target, t) in &mut self.targets {
            if t.components & mask == 0 {
                continue;
            }
            let handle = world.entity_handle(target).unwrap();
            let light = world.ecs.get::<Light>(target);
            let available = (u8::from(world.ecs.get::<LocalTransform>(target).is_some()) * POSE)
                | (u8::from(light.is_some()) * LIGHT)
                | (u8::from(world.ecs.get::<Environment>(target).is_some()) * ENV);
            if t.available != available {
                t.available = available;
                t.invalidate();
            }
            let state = if before.is_some() {
                &mut t.pose
            } else {
                &mut t.other
            };
            state.points.clear();
            active.clear();
            let mut inherited = None;
            for &owner in &t.owners {
                let link = &self.declarations[&owner.entity][owner.index];
                if link.components & mask == 0 {
                    continue;
                }
                if link.components & mask & !available != 0 {
                    stats.waiting += 1;
                }
                if link.components & mask & available == 0 {
                    continue;
                }
                let declaration = &world
                    .ecs
                    .get::<VolumeBinding>(owner.entity)
                    .unwrap()
                    .declarations[owner.index];
                let Some(holder) = world.entity_handle(owner.entity) else {
                    continue;
                };
                if holder != handle && !demand::active(&world.ecs, owner.entity) {
                    continue;
                }
                let point = match &declaration.sampling {
                    Some(listener) => world.volume_sample_point_for(holder, handle, listener),
                    None => *inherited.get_or_insert_with(|| world.volume_listener_point(handle)),
                };
                let Some(mut point) = point else {
                    continue;
                };
                if let Some(poses) = before
                    && let Some(h) = point.source
                    && let Some(model) = poses.get(&h.entity)
                    && world.ecs.get::<Camera>(h.entity).is_none()
                {
                    point.position = Some(model.w_axis.truncate());
                }
                if world.ecs.get::<Volume>(owner.entity).is_some()
                    && !index.includes(owner.entity, point, stats)
                {
                    continue;
                }
                let id = state
                    .points
                    .iter()
                    .position(|p| p.layer_mask == point.layer_mask && p.source == point.source)
                    .unwrap_or_else(|| {
                        state.points.push(point);
                        state.points.len() - 1
                    });
                active.push((owner, SampleId(id as u64)));
            }
            if state.dirty || state.active != active {
                state.dirty = false;
                state.active.clone_from(&active);
                state.errors.clear();
                state.waiting = 0;
                let bindings = active.iter().filter_map(|&(owner, sample)| {
                    let declaration = &world
                        .ecs
                        .get::<VolumeBinding>(owner.entity)
                        .unwrap()
                        .declarations[owner.index];
                    if table.group_id(&declaration.group).is_err() {
                        state.waiting += 1;
                        state.errors.push(format!(
                            "{owner:?}: waiting for group {}",
                            declaration.group
                        ));
                        return None;
                    }
                    Some(ActiveBinding {
                        owner,
                        sample,
                        declaration,
                    })
                });
                let resolution = resolve(table, registry(), bindings).unwrap_or_else(|e| {
                    state.errors.push(e.0);
                    Resolution {
                        fields: Vec::new(),
                        conflicts: Default::default(),
                    }
                });
                state.conflicts = resolution.conflicts.len();
                if let Err(e) = resolution.check_conflicts() {
                    state.errors.push(format!("{target:?}: {e}"));
                }
                let mut installed = |result: crate::foundation::Result<bool>| match result {
                    Ok(true) => stats.rebinds += 1,
                    Err(e) => state.errors.push(format!("{target:?}: {e}")),
                    _ => {}
                };
                if before.is_some() {
                    installed(
                        self.pose
                            .install(&mut world.ecs, target, table, &resolution),
                    );
                } else {
                    if t.components & LIGHT != 0 {
                        installed(
                            self.light
                                .install(&mut world.ecs, target, table, &resolution),
                        );
                    }
                    if t.components & ENV != 0 {
                        installed(self.environment.install(
                            &mut world.ecs,
                            target,
                            table,
                            &resolution,
                        ));
                    }
                }
            }
            stats.conflicts += state.conflicts;
            stats.waiting += state.waiting;
            errors.extend_from_slice(&state.errors);
        }
        if before.is_none() {
            self.targets.retain(|_, t| !t.owners.is_empty());
            stats.programs = self.pose.len() + self.light.len() + self.environment.len();
        }
    }
}
