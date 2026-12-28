//! World-local model metadata. A decoded file owns a temporary remap, while
//! installed entities retain their own references independently of Cell membership.
//! No descriptor holds loaded geometry, leases or the committed MeshBinding.
use super::components::{LodMeshRef, MaterialOverride, MeshDefinition, MeshDraw, MeshRendererSpec};
use crate::{
    ecs::{Component, EcsWorld, Entity, Resource, lifecycle::HookContext, world::DeferredWorld},
    fileloader::{cooked::Lightmap, ecs_asset::ComponentFields, uid::AssetUid},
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

struct Descriptor {
    key: MeshKey,
    generation: u32,
    references: usize,
    model: MeshDefinition,
}

/// The legacy lists are present only for unmigrated source projections.
#[derive(Default, Hash, PartialEq, Eq)]
struct Assignments {
    named: Vec<MaterialOverride>,
    base: Vec<Option<AssetUid>>,
    tiers: Vec<LodMeshRef>,
}

impl Assignments {
    fn positions(&self, lod: u8) -> &[Option<AssetUid>] {
        match lod.checked_sub(1).and_then(|i| self.tiers.get(i as usize)) {
            Some(LodMeshRef::Positional { materials, .. }) => materials,
            Some(LodMeshRef::Mesh(_)) => &[],
            None => &self.base,
        }
    }
}

#[derive(Resource, Default)]
pub struct MeshDescriptors {
    by_key: HashMap<MeshKey, MeshHandle>,
    models: Vec<Option<Descriptor>>,
    free: Vec<u32>,
    overrides: HashMap<Arc<Assignments>, u32>,
    lists: Vec<Option<(Arc<Assignments>, usize)>>,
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

    /// Version is the effective per-model revision, including resolved legacy inputs.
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

    fn register(&mut self, file: &str, key: MeshKey, model: MeshDefinition) -> Result<MeshHandle> {
        if let Some(h) = self.find(&key) {
            let entry = self.models[h.slot as usize].as_mut().unwrap();
            if entry.model != model {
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
        model.validate(file, 0)?;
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

    fn drop_model(&mut self, h: MeshHandle) {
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
    fn acquire_list(&mut self, list: Assignments) -> Result<u32> {
        if list == Assignments::default() {
            return Ok(0);
        }
        if let Some(&id) = self.overrides.get(&list) {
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
        let list = Arc::new(list);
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

    fn list(&self, renderer: &CompactMeshRenderer) -> Option<&Assignments> {
        let i = renderer.list().checked_sub(1)?;
        Some(&self.lists[i as usize].as_ref().unwrap().0)
    }

    pub fn resolve(
        &self,
        renderer: &CompactMeshRenderer,
        lod: u8,
        gameplay: &[MaterialOverride],
    ) -> Result<MeshDraw> {
        let model = self.get(renderer.model).ok_or_else(stale)?;
        let overrides = self.list(renderer);
        model.draw(
            lod,
            overrides.map_or(&[], |v| v.positions(lod)),
            overrides.map_or(&[], |v| &v.named),
            gameplay,
        )
    }
}

const CAST: u32 = 1 << 31;
const RECEIVE: u32 = 1 << 30;
const LIST_MASK: u32 = RECEIVE - 1;

/// Logical renderer for the compact installation path. Retain before replacing,
/// and release on discard, including despawn. No persistent runtime indices.
#[derive(Component, Debug)]
#[component(immutable, on_discard = discard_renderer)]
pub struct CompactMeshRenderer {
    model: MeshHandle,
    flags_and_list: u32,
    pub render_layer_mask: u32,
}

#[derive(Component, Clone, Copy, Debug)]
pub struct MeshExtras {
    pub lightmap: Option<Lightmap>,
    pub reflection_plane: Option<[f32; 4]>,
}

fn discard_renderer(mut world: DeferredWorld, context: HookContext) {
    let renderer = world.get::<CompactMeshRenderer>(context.entity).unwrap();
    let (h, id) = (renderer.model, renderer.list());
    if let Some(mut table) = world.get_resource_mut::<MeshDescriptors>()
        && table.get(h).is_some()
    {
        table.drop_list(id);
        table.drop_model(h);
    }
}

impl CompactMeshRenderer {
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
        table
            .get(model)
            .ok_or_else(stale)?
            .validate_renderer("install", source_id, &spec)?;
        let mut flags_and_list = table.acquire_list(Assignments {
            named: spec.material_overrides,
            base: spec.materials,
            tiers: spec.lod_meshes,
        })?;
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
        if world.get::<super::MeshRenderer>(entity).is_some() {
            <MeshRendererSpec as ComponentFields>::remove(world, entity);
        }
        let mut e = world.entity_mut(entity);
        if spec.lightmap.is_some() || spec.reflection_plane.is_some() {
            e.insert(MeshExtras {
                lightmap: spec.lightmap,
                reflection_plane: spec.reflection_plane,
            });
        } else {
            e.remove::<MeshExtras>();
        }
        e.insert(Self {
            model,
            flags_and_list,
            render_layer_mask: spec.render_layer_mask,
        });
        Ok(())
    }

    pub fn remove(world: &mut EcsWorld, entity: Entity) {
        world.entity_mut(entity).remove::<(Self, MeshExtras)>();
    }

    pub fn project(
        &self,
        table: &MeshDescriptors,
        extras: Option<&MeshExtras>,
    ) -> Result<MeshRendererSpec> {
        let mesh = table.key(self.model).ok_or_else(stale)?.uid;
        let list = table.list(self);
        Ok(MeshRendererSpec {
            mesh,
            materials: list.map_or_else(Vec::new, |v| v.base.clone()),
            material_overrides: list.map_or_else(Vec::new, |v| v.named.clone()),
            lod_meshes: list.map_or_else(Vec::new, |v| v.tiers.clone()),
            render_layer_mask: self.render_layer_mask,
            cast_shadow: self.cast_shadow(),
            receive_shadow: self.receive_shadow(),
            lightmap: extras.and_then(|v| v.lightmap),
            reflection_plane: extras.and_then(|v| v.reflection_plane),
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
fn legacy_heap(tiers: &[LodMeshRef]) -> usize {
    tiers
        .iter()
        .map(|t| match t {
            LodMeshRef::Mesh(_) => 0,
            LodMeshRef::Positional { materials, .. } => buffer(materials),
        })
        .sum()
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
                + size_of::<Assignments>()
                + buffer(&a.base)
                + buffer(&a.tiers)
                + legacy_heap(&a.tiers)
                + buffer(&a.named)
                + a.named.iter().map(|v| v.slot.capacity()).sum::<usize>();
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
            AssetStore, CellMembership, MeshRenderer,
            components::mesh_definition::tests::{tower, uid},
            streaming::lod_cut::MeshBinding,
        },
    };

    fn capture(world: &EcsWorld, e: Entity) -> MeshRendererSpec {
        Record::capture(world, e).unwrap().require().unwrap()
    }

    #[test]
    fn tower_two_cells_and_detached_owner() {
        let (mut def, mut spec) = tower();
        let legacy = spec.clone();
        def.uid = uid("tower");
        spec.mesh = def.uid;
        spec.lod_meshes.clear();
        spec.materials.clear();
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
            CompactMeshRenderer::install(&mut world, e, index.unwrap(), spec.clone()).unwrap();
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
        edited.reflection_plane = Some([0., 1., 0., 0.]);
        edited.render_layer_mask = 32;
        edited.receive_shadow = false;
        edited.lightmap = Some(Lightmap {
            texture: uid("bake"),
            uv_transform: [1., 1., 0., 0.],
            scale: 1.,
            dual_state: false,
            baked_model: None,
        });
        CompactMeshRenderer::install(&mut world, detached, handle, edited.clone()).unwrap();
        assert_eq!(capture(&world, detached), edited);
        assert!(world.get::<MeshRenderer>(detached).is_none());
        assert!(world.get::<MeshBinding>(detached).is_none());
        let draw = |world: &EcsWorld, e: Entity, lod| {
            let r = world.get::<CompactMeshRenderer>(e).unwrap();
            world
                .resource::<MeshDescriptors>()
                .resolve(r, lod, &[])
                .unwrap()
        };
        let table = world.resource::<MeshDescriptors>();
        assert_eq!(table.references(handle), 10000);
        assert_eq!(table.overrides.len(), 1);
        assert_eq!(size_of::<CompactMeshRenderer>(), 16);
        println!(
            "10000 towers: inline compact={} extras={} compat={} binding={} table={} heap={:?}",
            size_of::<CompactMeshRenderer>(),
            size_of::<MeshExtras>(),
            size_of::<MeshRenderer>(),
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
        CompactMeshRenderer::install(&mut world, detached, handle, spec.clone()).unwrap();
        assert_eq!(capture(&world, detached), spec);
        assert!(world.get::<MeshExtras>(detached).is_none());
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

        let compatibility = legacy.renderer(None);
        println!(
            "compat: logical heap={} positional heap={} extra meshes heap={} extra column={} authored column={}",
            buffer(&spec.renderer(None).materials),
            buffer(&compatibility.materials),
            legacy_heap(&legacy.lod_meshes) + std::mem::size_of_val(legacy.lod_meshes.as_slice()),
            size_of::<Box<[LodMeshRef]>>(),
            size_of::<crate::scene::AuthoredMaterialOverrides>()
        );
    }

    #[test]
    fn reimport_legacy_projection_rejects_stale_and_conflicting_handles() {
        let (def, spec) = tower();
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
            CompactMeshRenderer::install(&mut world, e, old, spec.clone()).unwrap();
        }
        assert_eq!(world.resource::<MeshDescriptors>().overrides.len(), 1);
        world.resource_mut::<MeshDescriptors>().release(a).unwrap();
        CompactMeshRenderer::install(&mut world, x, new, spec.clone()).unwrap();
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
        assert!(CompactMeshRenderer::install(&mut world, x, new, invalid).is_err());
        assert_eq!(capture(&world, x), spec);
        let row = Record::capture(&world, y).unwrap();
        row.install(&mut world, y).unwrap();
        assert!(world.get::<CompactMeshRenderer>(y).is_none());
        assert_eq!(capture(&world, y), spec);
        assert!(CompactMeshRenderer::install(&mut world, x, old, spec.clone()).is_err());
        assert_eq!(capture(&world, x), spec);
        CompactMeshRenderer::remove(&mut world, x);
        assert!(world.resource::<MeshDescriptors>().is_empty());
        assert!(world.resource::<MeshDescriptors>().overrides.is_empty());
    }
}
