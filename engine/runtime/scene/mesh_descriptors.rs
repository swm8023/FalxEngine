//! World-local model metadata. A decoded file owns a temporary remap, while
//! installed entities retain their own references independently of Cell membership.
//! No descriptor holds loaded geometry, leases or the committed MeshBinding.
use super::components::{MaterialOverride, MeshDefinition, MeshDraw, MeshRendererSpec};
use crate::{
    ecs::{Component, EcsWorld, Entity, Resource, lifecycle::HookContext, world::DeferredWorld},
    fileloader::uid::AssetUid,
    foundation::{Error, Result, collections::HashMap},
};
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

#[derive(Clone, Debug, Hash, Eq, PartialEq)]
pub struct MeshKey {
    pub uid: AssetUid,
    pub version: u64,
    pub platform: Arc<str>,
}

/// Borrowed identity, not a lease. Generations also distinguish independent Worlds.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct MeshHandle {
    slot: u32,
    generation: u32,
}

impl MeshHandle {
    /// World-local identity of this model revision for scoped default edits.
    pub fn rule_source(self) -> u64 {
        (u64::from(self.generation) << 32) | u64::from(self.slot)
    }
}

#[must_use = "release the remap after the batch is installed or cancelled"]
pub struct MeshRemap(Vec<MeshHandle>);
impl MeshRemap {
    pub fn handle(&self, local: usize) -> Option<MeshHandle> {
        self.0.get(local).copied()
    }
}

/// One temporary reference per file table row. Insertion hooks acquire the
/// actual users, including when only a subset of a file is restored.
#[must_use = "release the temporary references on both success and rollback"]
pub(crate) struct MeshColumnRemap {
    models: MeshRemap,
    lists: Vec<u32>,
}

impl MeshColumnRemap {
    pub(crate) fn renderer(
        &self,
        model: u32,
        list: Option<u32>,
        cast: bool,
        receive: bool,
        layer: u32,
    ) -> Result<MeshRenderer> {
        let model = self.models.handle(model as usize).ok_or_else(stale)?;
        let mut flags_and_list = match list {
            Some(i) => *self.lists.get(i as usize).ok_or_else(stale)?,
            None => 0,
        };
        if cast {
            flags_and_list |= CAST;
        }
        if receive {
            flags_and_list |= RECEIVE;
        }
        Ok(MeshRenderer {
            model,
            flags_and_list,
            render_layer_mask: layer,
        })
    }

    pub(crate) fn release(self, table: &mut MeshDescriptors) -> Result<()> {
        for id in self.lists {
            table.drop_list(id);
        }
        table.release(self.models)
    }
}

struct Descriptor {
    key: MeshKey,
    generation: u32,
    references: usize,
    model: MeshDefinition,
    // A direct procedural geometry gets its range names from the loaded payload.
    geometry_only: bool,
}

type Assignments = Arc<[MaterialOverride]>;

#[derive(Resource, Default)]
pub struct MeshDescriptors {
    by_key: HashMap<MeshKey, MeshHandle>,
    models: Vec<Option<Descriptor>>,
    free: Vec<u32>,
    overrides: HashMap<Assignments, u32>,
    lists: Vec<Option<(Assignments, usize)>>,
    free_lists: Vec<u32>,
}

fn stale() -> Error {
    Error("stale or foreign MeshHandle".into())
}

impl MeshDescriptors {
    pub fn len(&self) -> usize {
        self.by_key.len()
    }
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }
    pub fn override_count(&self) -> usize {
        self.overrides.len()
    }
    fn descriptor(&self, h: MeshHandle) -> Option<&Descriptor> {
        self.models
            .get(h.slot as usize)?
            .as_ref()
            .filter(|m| m.generation == h.generation)
    }
    pub fn get(&self, h: MeshHandle) -> Option<&MeshDefinition> {
        Some(&self.descriptor(h)?.model)
    }
    pub fn key(&self, h: MeshHandle) -> Option<&MeshKey> {
        Some(&self.descriptor(h)?.key)
    }
    pub fn find(&self, key: &MeshKey) -> Option<MeshHandle> {
        self.by_key.get(key).copied()
    }
    pub fn references(&self, h: MeshHandle) -> usize {
        self.descriptor(h).map_or(0, |m| m.references)
    }

    /// Version is the effective per-model revision, including geometry and slot metadata.
    /// The caller may discard its entire decode buffer after registration.
    pub fn remap(
        &mut self,
        file: &str,
        platform: &str,
        models: impl IntoIterator<Item = (u64, MeshDefinition)>,
    ) -> Result<MeshRemap> {
        let mut handles = MeshRemap(Vec::new());
        for (version, model) in models {
            match self.register(
                file,
                MeshKey {
                    uid: model.uid,
                    version,
                    platform: platform.into(),
                },
                model,
                false,
            ) {
                Ok(h) => handles.0.push(h),
                Err(e) => {
                    self.release(handles)?;
                    return Err(e);
                }
            }
        }
        Ok(handles)
    }

    pub(crate) fn remap_columns(
        &mut self,
        file: &str,
        platform: &str,
        models: Vec<(u64, MeshDefinition)>,
        lists: Vec<Vec<MaterialOverride>>,
    ) -> Result<MeshColumnRemap> {
        let mut remap = MeshColumnRemap {
            models: self.remap(file, platform, models)?,
            lists: Vec::with_capacity(lists.len()),
        };
        for list in lists {
            match self.acquire_list(list) {
                Ok(id) => remap.lists.push(id),
                Err(e) => {
                    remap.release(self)?;
                    return Err(e);
                }
            }
        }
        Ok(remap)
    }

    /// Repeated source instances share the descriptor without copying its levels or strings.
    pub(crate) fn retain_source(
        &mut self,
        version: u64,
        model: &MeshDefinition,
    ) -> Result<MeshRemap> {
        let key = MeshKey {
            uid: model.uid,
            version,
            platform: "preview".into(),
        };
        if let Some(handle) = self.find(&key) {
            if self.get(handle) != Some(model) {
                return Err(Error(format!(
                    "source: conflicting Mesh definition for {key:?}"
                )));
            }
            return self.retain(handle);
        }
        self.register("source", key, model.clone(), false)
            .map(|handle| MeshRemap(vec![handle]))
    }

    fn register(
        &mut self,
        file: &str,
        key: MeshKey,
        model: MeshDefinition,
        geometry_only: bool,
    ) -> Result<MeshHandle> {
        if let Some(h) = self.find(&key) {
            let entry = self.models[h.slot as usize].as_mut().unwrap();
            if entry.model != model || entry.geometry_only != geometry_only {
                return Err(Error(format!(
                    "{file}: conflicting Mesh definition for {key:?}"
                )));
            }
            entry.references += 1;
            return Ok(h);
        }
        if key.platform.is_empty() {
            return Err(Error(format!("{file}: missing Mesh platform")));
        }
        if !geometry_only {
            model.validate(file, 0)?;
        }
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let generation = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_add(1))
            .map_err(|_| Error("Mesh generation exhausted".into()))?;
        let slot = match self.free.pop() {
            Some(slot) => slot,
            None => {
                let index = u32::try_from(self.models.len())
                    .map_err(|_| Error("Mesh table full".into()))?;
                self.models.push(None);
                index
            }
        };
        let h = MeshHandle { slot, generation };
        self.by_key.insert(key.clone(), h);
        self.models[slot as usize] = Some(Descriptor {
            key,
            generation,
            references: 1,
            model,
            geometry_only,
        });
        Ok(h)
    }

    /// Hold a model across deferred work. Use release on completion or cancellation.
    pub fn retain(&mut self, h: MeshHandle) -> Result<MeshRemap> {
        self.descriptor(h).ok_or_else(stale)?;
        self.models[h.slot as usize].as_mut().unwrap().references += 1;
        Ok(MeshRemap(vec![h]))
    }

    pub fn release(&mut self, batch: MeshRemap) -> Result<()> {
        if batch.0.iter().any(|&h| self.get(h).is_none()) {
            return Err(stale());
        }
        for h in batch.0 {
            self.drop_model(h);
        }
        Ok(())
    }

    pub(super) fn drop_model(&mut self, h: MeshHandle) {
        let slot = &mut self.models[h.slot as usize];
        let entry = slot.as_mut().unwrap();
        entry.references -= 1;
        if entry.references == 0 {
            self.by_key.remove(&entry.key);
            *slot = None;
            self.free.push(h.slot);
        }
    }

    // Private one-based index. Its lifetime is exactly the lifetime of the
    // immutable ECS component. It never appears in handles or async messages.
    fn acquire_list(&mut self, list: Vec<MaterialOverride>) -> Result<u32> {
        if list.is_empty() {
            return Ok(0);
        }
        if let Some(&id) = self.overrides.get(list.as_slice()) {
            self.lists[id as usize - 1].as_mut().unwrap().1 += 1;
            return Ok(id);
        }
        let id = if let Some(id) = self.free_lists.pop() {
            id
        } else {
            if self.lists.len() >= LIST_MASK as usize {
                return Err(Error("Mesh override table full".into()));
            }
            self.lists.push(None);
            self.lists.len() as u32
        };
        let list: Assignments = list.into();
        self.overrides.insert(list.clone(), id);
        self.lists[id as usize - 1] = Some((list, 1));
        Ok(id)
    }

    fn drop_list(&mut self, id: u32) {
        if id == 0 {
            return;
        }
        let slot = &mut self.lists[id as usize - 1];
        let (value, refs) = slot.as_mut().unwrap();
        *refs -= 1;
        if *refs == 0 {
            self.overrides.remove(value);
            *slot = None;
            self.free_lists.push(id);
        }
    }

    pub(crate) fn geometry_only(&self, h: MeshHandle) -> bool {
        self.descriptor(h).is_some_and(|m| m.geometry_only)
    }

    pub(crate) fn list(&self, renderer: &MeshRenderer) -> Option<&Arc<[MaterialOverride]>> {
        let i = renderer.list().checked_sub(1)?;
        Some(&self.lists[i as usize].as_ref().unwrap().0)
    }

    pub fn resolve(
        &self,
        renderer: &MeshRenderer,
        lod: u8,
        gameplay: &[MaterialOverride],
    ) -> Result<MeshDraw> {
        let model = self.get(renderer.model).ok_or_else(stale)?;
        model.draw(
            lod,
            self.list(renderer).map_or(&[], |a| a.as_ref()),
            gameplay,
        )
    }
}

const CAST: u32 = 1 << 31;
const RECEIVE: u32 = 1 << 30;
const LIST_MASK: u32 = RECEIVE - 1;

/// Logical renderer for the compact installation path. Retain before replacing,
/// and release on discard, including despawn. No persistent runtime indices.
#[derive(Component, Debug, PartialEq, Eq)]
#[component(immutable, on_insert = retain_renderer, on_discard = discard_renderer)]
pub struct MeshRenderer {
    model: MeshHandle,
    flags_and_list: u32,
    pub render_layer_mask: u32,
}

// Transfer ownership only after a complete row is visible. Dropping an
// uninstalled batch therefore never needs access to a World.
fn retain_renderer(mut world: DeferredWorld, context: HookContext) {
    let renderer = world.get::<MeshRenderer>(context.entity).unwrap();
    let (h, id) = (renderer.model, renderer.list());
    let mut table = world.resource_mut::<MeshDescriptors>();
    let model = table.models[h.slot as usize].as_mut().unwrap();
    debug_assert_eq!(model.generation, h.generation);
    model.references += 1;
    if id != 0 {
        table.lists[id as usize - 1].as_mut().unwrap().1 += 1;
    }
}

fn discard_renderer(mut world: DeferredWorld, context: HookContext) {
    let renderer = world.get::<MeshRenderer>(context.entity).unwrap();
    let (h, id) = (renderer.model, renderer.list());
    if let Some(mut table) = world.get_resource_mut::<MeshDescriptors>()
        && table.get(h).is_some()
    {
        table.drop_list(id);
        table.drop_model(h);
    }
}

impl MeshRenderer {
    pub fn handle(&self) -> MeshHandle {
        self.model
    }
    pub fn cast_shadow(&self) -> bool {
        self.flags_and_list & CAST != 0
    }
    pub fn receive_shadow(&self) -> bool {
        self.flags_and_list & RECEIVE != 0
    }
    fn list(&self) -> u32 {
        self.flags_and_list & LIST_MASK
    }

    pub fn install(
        world: &mut EcsWorld,
        entity: Entity,
        model: MeshHandle,
        spec: MeshRendererSpec,
    ) -> Result<()> {
        world
            .get_entity(entity)
            .map_err(|_| Error(format!("missing entity {entity:?}")))?;
        let source_id = world
            .get::<crate::fileloader::ecs_asset::PersistentId>(entity)
            .map_or_else(|| entity.index().index(), |id| id.0);
        let mut table = world
            .get_resource_mut::<MeshDescriptors>()
            .ok_or_else(stale)?;
        if table.geometry_only(model) {
            spec.validate()?;
            if table.key(model).ok_or_else(stale)?.uid != spec.mesh {
                return Err(stale());
            }
        } else {
            table
                .get(model)
                .ok_or_else(stale)?
                .validate_renderer("install", source_id, &spec)?;
        }
        // Keep both values alive across discard when replacing the last user.
        let list = table.acquire_list(spec.material_overrides)?;
        let mut flags_and_list = list;
        table.models[model.slot as usize]
            .as_mut()
            .unwrap()
            .references += 1;
        if spec.cast_shadow {
            flags_and_list |= CAST;
        }
        if spec.receive_shadow {
            flags_and_list |= RECEIVE;
        }
        world.entity_mut(entity).insert(Self {
            model,
            flags_and_list,
            render_layer_mask: spec.render_layer_mask,
        });
        let mut table = world.resource_mut::<MeshDescriptors>();
        table.drop_list(list);
        table.drop_model(model);
        Ok(())
    }

    /// Create or update an unsaved renderer. Reuse an existing model identity for edits.
    pub fn install_geometry(
        world: &mut EcsWorld,
        entity: Entity,
        spec: MeshRendererSpec,
    ) -> Result<()> {
        let previous = world.get::<Self>(entity).map(Self::handle);
        let mut table = world.get_resource_or_init::<MeshDescriptors>();
        if let Some(handle) =
            previous.filter(|h| table.key(*h).is_some_and(|key| key.uid == spec.mesh))
        {
            return Self::install(world, entity, handle, spec);
        }
        let key = MeshKey {
            uid: spec.mesh,
            version: 0,
            platform: "procedural".into(),
        };
        let handle = if let Some(handle) = table.find(&key) {
            return Self::install(world, entity, handle, spec);
        } else {
            table.register(
                "geometry",
                key,
                MeshDefinition {
                    cluster_rendering: true,
                    uid: spec.mesh,
                    aabb_min: [-0.5; 3],
                    aabb_max: [0.5; 3],
                    levels: vec![super::components::MeshLevel {
                        geometry: spec.mesh,
                        ranges: vec![],
                        exceptions: vec![],
                    }],
                    slots: vec![],
                    lod: super::components::MeshLodDefaults::from_lod(None),
                },
                true,
            )?
        };
        let result = Self::install(world, entity, handle, spec);
        world.resource_mut::<MeshDescriptors>().drop_model(handle);
        result
    }

    /// Read only the committed draw, with an initial geometry preview before the first frame.
    pub fn projection(world: &EcsWorld, entity: Entity) -> Option<super::MeshProjection> {
        use super::{AssetHandle, streaming::lod_cut::MeshBinding};
        let r = world.get::<Self>(entity)?;
        let binding = world.get::<MeshBinding>(entity);
        let (mesh, materials) = if let Some(b) = binding {
            (
                b.mesh_uid()?,
                b.materials()
                    .iter()
                    .map(|m| m.map(AssetHandle::unresolved))
                    .collect(),
            )
        } else {
            let table = world.get_resource::<MeshDescriptors>()?;
            let model = table.get(r.handle())?;
            let draw = table.resolve(r, model.lod.entry_lod, &[]).ok()?;
            (
                draw.geometry,
                draw.ranges
                    .into_iter()
                    .map(|range| range.material.map(AssetHandle::unresolved))
                    .collect(),
            )
        };
        Some(super::MeshProjection {
            mesh: AssetHandle::unresolved(mesh),
            materials,
            cast_shadow: r.cast_shadow(),
            receive_shadow: r.receive_shadow(),
            render_layer_mask: r.render_layer_mask,
        })
    }

    pub fn remove(world: &mut EcsWorld, entity: Entity) {
        world.entity_mut(entity).remove::<Self>();
    }

    pub fn project(&self, table: &MeshDescriptors) -> Result<MeshRendererSpec> {
        let mesh = table.key(self.model).ok_or_else(stale)?.uid;
        let list = table.list(self);
        Ok(MeshRendererSpec {
            mesh,
            material_overrides: list.map_or_else(Vec::new, |v| v.to_vec()),
            render_layer_mask: self.render_layer_mask,
            cast_shadow: self.cast_shadow(),
            receive_shadow: self.receive_shadow(),
        })
    }
}

/// Owned capacity in bytes, excluding allocator rounding, metadata and ECS column slack.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MeshMemory {
    pub containers: usize,
    pub model_heap: usize,
    pub override_heap: usize,
}

fn buffer<T>(values: &Vec<T>) -> usize {
    values.capacity() * size_of::<T>()
}

impl MeshDescriptors {
    pub fn memory(&self) -> MeshMemory {
        let mut bytes = MeshMemory {
            containers: self.by_key.allocation_size()
                + self.overrides.allocation_size()
                + buffer(&self.models)
                + buffer(&self.lists)
                + buffer(&self.free)
                + buffer(&self.free_lists),
            ..Default::default()
        };
        // Two Arc counters per distinct allocation. Keys share the platform
        // string with their reverse lookup, overrides share the list payload.
        let header = 2 * size_of::<usize>();
        let slots = |slots: &Vec<crate::fileloader::cooked::MaterialSlot>| {
            buffer(slots)
                + slots
                    .iter()
                    .map(|v| v.id.capacity() + v.display_name.capacity())
                    .sum::<usize>()
        };
        for desc in self.models.iter().flatten() {
            let m = &desc.model;
            bytes.model_heap += header
                + desc
                    .key
                    .platform
                    .len()
                    .next_multiple_of(align_of::<usize>())
                + buffer(&m.lod.thresholds)
                + slots(&m.slots)
                + buffer(&m.levels);
            for l in &m.levels {
                bytes.model_heap += slots(&l.exceptions)
                    + buffer(&l.ranges)
                    + l.ranges.iter().map(String::capacity).sum::<usize>();
            }
        }
        for a in self.overrides.keys() {
            bytes.override_heap += header
                + std::mem::size_of_val(a.as_ref())
                + a.iter().map(|v| v.slot.capacity()).sum::<usize>();
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        fileloader::{
            cooked::CellId,
            ecs_asset::{PersistentId, Record},
        },
        residency::AssetLifecycleManager,
        scene::{
            AssetStore, CellMembership, Lightmap, PlanarReflection,
            components::mesh_definition::tests::{tower, uid},
            streaming::lod_cut::MeshBinding,
        },
    };

    fn capture(world: &EcsWorld, e: Entity) -> MeshRendererSpec {
        Record::capture(world, e).unwrap().require().unwrap()
    }

    #[test]
    fn tower_two_cells_and_detached_owner() {
        let (def, spec) = tower();
        let stone = uid("stone");
        let mut world = EcsWorld::new();
        world.init_resource::<MeshDescriptors>();
        world.init_resource::<AssetLifecycleManager>();
        let store = AssetStore::default();
        world.insert_resource(store.clone());
        let before = store.mesh_slot_count();
        let mut other = def.clone();
        other.uid = uid("annex");
        let mut local = world.resource_mut::<MeshDescriptors>();
        let a = local.remap("A", "win", [(1, def.clone())]).unwrap();
        let b = local
            .remap("B", "win", [(1, other), (1, def.clone())])
            .unwrap();
        let handle = a.handle(0).unwrap();
        assert_eq!(Some(handle), b.handle(1));
        assert!(b.handle(2).is_none());
        assert_eq!(local.references(handle), 2);
        let mut entities = Vec::new();
        for n in 0..10000 {
            let (cell, index) = if n < 5000 {
                (1, a.handle(0))
            } else {
                (2, b.handle(1))
            };
            let e = world
                .spawn((PersistentId(n + 1), CellMembership(CellId(cell))))
                .id();
            MeshRenderer::install(&mut world, e, index.unwrap(), spec.clone()).unwrap();
            entities.push(e);
        }
        let mut table = world.resource_mut::<MeshDescriptors>();
        table.release(a).unwrap();
        table.release(b).unwrap();
        assert_eq!(table.len(), 1);
        assert_eq!(table.references(handle), 10000);
        assert_eq!(table.key(handle).unwrap().uid, def.uid);
        assert!(table.overrides.is_empty());
        let detached = entities[0];
        let mut edited = spec.clone();
        edited.set_material("10", None, Some(uid("copper")));
        let mirror = PlanarReflection {
            plane: [0., 1., 0., 0.],
        };
        edited.render_layer_mask = 32;
        edited.receive_shadow = false;
        let map = Lightmap {
            texture: uid("bake"),
            uv_transform: [1., 1., 0., 0.],
            scale: 1.,
            dual_state: false,
            baked_model: None,
        };
        world.entity_mut(detached).insert((map, mirror));
        MeshRenderer::install(&mut world, detached, handle, edited.clone()).unwrap();
        assert_eq!(capture(&world, detached), edited);
        assert!(world.get::<MeshBinding>(detached).is_none());
        let draw = |world: &EcsWorld, e: Entity, lod| {
            let r = world.get::<MeshRenderer>(e).unwrap();
            world
                .resource::<MeshDescriptors>()
                .resolve(r, lod, &[])
                .unwrap()
        };
        let table = world.resource::<MeshDescriptors>();
        assert_eq!(table.references(handle), 10000);
        assert_eq!(table.overrides.len(), 1);
        assert_eq!(size_of::<MeshRenderer>(), 16);
        println!(
            "10000 towers: inline renderer={} lightmap={} planar={} binding={} table={} heap={:?}",
            size_of::<MeshRenderer>(),
            size_of::<Lightmap>(),
            size_of::<PlanarReflection>(),
            size_of::<MeshBinding>(),
            size_of::<MeshDescriptors>(),
            table.memory()
        );
        for &e in &entities[1..] {
            assert_eq!(draw(&world, e, 0).ranges[0].material, Some(stone));
        }
        assert_eq!(draw(&world, detached, 2).ranges.len(), 1);
        world.entity_mut(detached).remove::<CellMembership>();
        let members = |world: &mut EcsWorld, cell| {
            world
                .query::<(Entity, &CellMembership)>()
                .iter(world)
                .filter_map(|(e, owner)| (owner.0 == CellId(cell)).then_some(e))
                .collect::<Vec<_>>()
        };
        let first = members(&mut world, 1);
        assert_eq!(first.len(), 4999);
        for e in first {
            world.despawn(e);
        }
        assert_eq!(world.resource::<MeshDescriptors>().references(handle), 5001);
        assert_eq!(
            draw(&world, detached, 2).ranges[0].material,
            Some(uid("copper"))
        );
        let second = members(&mut world, 2);
        assert_eq!(second.len(), 5000);
        for e in second {
            assert_eq!(draw(&world, e, 1).ranges[1].material, Some(stone));
            world.despawn(e);
        }
        assert_eq!(world.resource::<MeshDescriptors>().references(handle), 1);
        MeshRenderer::install(&mut world, detached, handle, spec.clone()).unwrap();
        assert_eq!(capture(&world, detached), spec);
        assert_eq!(world.get::<Lightmap>(detached), Some(&map));
        assert_eq!(world.get::<PlanarReflection>(detached), Some(&mirror));
        assert_eq!(draw(&world, detached, 2).ranges[0].material, Some(stone));
        assert_eq!(store.mesh_slot_count(), before);
        let mut lifecycle = world.resource_mut::<AssetLifecycleManager>();
        assert_eq!(lifecycle.entries().count(), 0);
        assert!(lifecycle.drain_actions().is_empty());
        world.despawn(detached);
        let mut table = world.resource_mut::<MeshDescriptors>();
        assert!(table.is_empty() && table.overrides.is_empty());
        assert!(table.get(handle).is_none());
        println!("released heap={:?}", table.memory());
        let new = table.remap("A", "win", [(2, def)]).unwrap();
        let next = new.handle(0).unwrap();
        assert_eq!(handle.slot, next.slot);
        assert_ne!(handle, next);
        assert!(table.get(handle).is_none());
        let pending = table.retain(next).unwrap();
        table.release(new).unwrap();
        assert!(table.get(next).is_some());
        table.release(pending).unwrap();
        assert!(table.get(next).is_none());
    }

    #[test]
    fn reimport_rejects_stale_and_conflicting_handles() {
        let (def, mut spec) = tower();
        spec.set_material("10", None, Some(uid("paint")));
        let mut world = EcsWorld::new();
        world.init_resource::<MeshDescriptors>();
        let mut table = world.resource_mut::<MeshDescriptors>();
        let a = table.remap("A", "win", [(1, def.clone())]).unwrap();
        let old = a.handle(0).unwrap();
        assert_eq!(table.find(table.key(old).unwrap()), Some(old));
        let mut foreign = MeshDescriptors::default();
        let foreign_batch = foreign
            .remap("other world", "win", [(1, def.clone())])
            .unwrap();
        assert!(foreign.get(old).is_none());
        assert!(table.get(foreign_batch.handle(0).unwrap()).is_none());
        foreign.release(foreign_batch).unwrap();
        let mut changed = def.clone();
        changed.slots[0].default_material = Some(uid("red"));
        assert!(
            table
                .remap("bad", "win", [(1, def.clone()), (1, changed.clone())])
                .is_err()
        );
        assert_eq!(table.references(old), 1);
        let b = table.remap("B", "win", [(2, changed.clone())]).unwrap();
        let c = table.remap("C", "web", [(2, changed)]).unwrap();
        let new = b.handle(0).unwrap();
        assert_ne!(old, new);
        assert_ne!(Some(new), c.handle(0));
        assert_eq!(table.len(), 3);
        table.release(c).unwrap();
        let x = world.spawn(PersistentId(1)).id();
        let y = world.spawn(PersistentId(2)).id();
        for e in [x, y] {
            MeshRenderer::install(&mut world, e, old, spec.clone()).unwrap();
        }
        assert_eq!(world.resource::<MeshDescriptors>().overrides.len(), 1);
        world.resource_mut::<MeshDescriptors>().release(a).unwrap();
        MeshRenderer::install(&mut world, x, new, spec.clone()).unwrap();
        world.resource_mut::<MeshDescriptors>().release(b).unwrap();
        let table = world.resource::<MeshDescriptors>();
        assert_eq!(
            table.get(old).unwrap().slots[0].default_material,
            Some(uid("stone"))
        );
        assert_eq!(
            table.get(new).unwrap().slots[0].default_material,
            Some(uid("red"))
        );
        assert_eq!(capture(&world, x), spec);
        let mut invalid = spec.clone();
        invalid.set_material("20", Some(2), Some(uid("invalid")));
        assert!(MeshRenderer::install(&mut world, x, new, invalid).is_err());
        assert_eq!(capture(&world, x), spec);
        let row = Record::capture(&world, y).unwrap();
        row.install(&mut world, y).unwrap();
        assert_eq!(world.get::<MeshRenderer>(y).unwrap().handle(), old);
        assert_eq!(capture(&world, y), spec);
        MeshRenderer::remove(&mut world, y);
        assert!(MeshRenderer::install(&mut world, x, old, spec.clone()).is_err());
        assert_eq!(capture(&world, x), spec);
        MeshRenderer::remove(&mut world, x);
        assert!(world.resource::<MeshDescriptors>().is_empty());
        assert!(world.resource::<MeshDescriptors>().overrides.is_empty());
    }
}
