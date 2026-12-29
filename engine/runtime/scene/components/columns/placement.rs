//! File preparation is independent of the World. Only the scene adapter
//! knows which columns require a target, placement, store or model tables.
use super::super::persistence::MainCamera;
use super::models::{Renderer, Selection, Tables};
use super::*;
use crate::{
    ecs::ColumnBatch,
    fileloader::cooked::{AnimationClipAsset, IblAsset},
    fileloader::ecs_asset::PersistentId,
    fileloader::world_format::{
        CellId,
        cell_codec::MapEntry,
        column_install::{InstalledColumns, LocalEntities, PreparedCell},
        columns::{Batch, CellColumns, Column, HierarchyBatches},
    },
    foundation::{
        TargetId,
        math::{Affine3, Vec3},
    },
    scene::{
        AssetHandle, AssetStore, CellMembership, FileEntity, HlodMember, HlodProxy, Lod,
        MeshDescriptors, WorldBounds, WorldTransform,
        hierarchy::{self, CellSpace},
        mesh_descriptors::MeshColumnRemap,
        streaming::{
            level::LevelOffset,
            lod_cut::{
                FixedBounds, FixedPlacement,
                rules::{LodRuleTable, RuleEdit},
            },
        },
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

/// Values provided by the committing World. No external Level is opened here.
/// Root files use manifest group IDs directly. Nested maps supply a full remap.
pub struct ScenePlacement<'a> {
    pub cell_id: CellId,
    pub owner: Option<Entity>,
    pub groups: Option<&'a HashMap<u32, u32>>,
    pub target: TargetId,
    pub store: &'a AssetStore,
}

impl<'a> ScenePlacement<'a> {
    pub fn new(cell_id: CellId, store: &'a AssetStore) -> Self {
        Self {
            cell_id,
            owner: None,
            groups: None,
            target: TargetId::default(),
            store,
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RemapStats {
    pub models: usize,
    pub overrides: usize,
    pub rules: usize,
    pub groups: usize,
    pub rule_users: usize,
}

/// All columns are owned and typed. No borrowed directory or World slots.
pub struct PreparedScene {
    cell: PreparedCell,
    pub dependencies: Vec<Dependency>,
    platform: String,
    purpose: Purpose,
    tables: Tables,
    batches: Vec<SceneBatch>,
    cameras: Vec<u32>,
}

/// The caller retains these entities for unload, or transfers them to its
/// ActiveCell. Pending rules are private until the Cell transaction succeeds.
#[must_use]
pub struct StagedScene {
    pub columns: InstalledColumns,
    pub remaps: RemapStats,
    pub cameras: Vec<Entity>,
    pub main_camera: Option<Entity>,
    rules: Vec<RuleEdit>,
}

impl StagedScene {
    /// Queue only after all fallible work. The existing apply_lod_rules system
    /// links consumers before selection and unlinks removed ones on teardown.
    pub fn publish_rules(&mut self, world: &mut EcsWorld) -> Result<()> {
        self.columns.check_world(world)?;
        if !self.rules.is_empty() {
            let mut table = world.get_resource_or_init::<LodRuleTable>();
            for edit in self.rules.drain(..) {
                table.queue(edit);
            }
        }
        Ok(())
    }

    /// Rollback before publication drops pending rule edits. Normal teardown
    /// uses the same discard hooks for model, list and relationship ownership.
    pub fn unload(&mut self, world: &mut EcsWorld) -> Result<()> {
        self.columns.unload(world)?;
        self.rules.clear();
        self.cameras.clear();
        self.main_camera = None;
        Ok(())
    }
}

struct SceneBatch {
    poses: Vec<Pose>,
    hierarchy: Vec<Hierarchy>,
    cameras: Vec<CameraSpec>,
    renderers: Vec<Renderer>,
    lod: Vec<Selection>,
    selected: bool,
    environment: Vec<EnvironmentSpec>,
    animators: Vec<TransformAnimator>,
    behaviors: Vec<Behaviors>,
    level: bool,
    extra: ColumnBatch,
}

fn take<'a, T: FalxComponent>(batch: &mut Batch<'a>) -> Option<Column<'a>> {
    let i = batch.columns.iter().position(|v| v.key == T::KEY)?;
    Some(batch.columns.swap_remove(i))
}

fn require<'a, T: FalxComponent>(batch: &mut Batch<'a>) -> Result<Column<'a>> {
    take::<T>(batch).ok_or_else(|| Error(format!("missing column {}", T::KEY)))
}

fn asset_values<T: assets::AssetRow>(batch: &mut Batch<'_>, deps: &[Dependency]) -> Result<Vec<T>> {
    if let Some(c) = take::<T::Component>(batch) {
        return assets::read(&c, batch.ids.len(), deps);
    }
    Ok(Vec::new())
}

impl SceneBatch {
    fn prepare(
        batch: &mut Batch<'_>,
        hierarchy: Vec<Hierarchy>,
        deps: &[Dependency],
        tables: &Tables,
        purpose: Purpose,
        checked: &mut HashSet<(u32, u32)>,
    ) -> Result<Self> {
        let count = batch.ids.len();
        for key in [Name::KEY, Visibility::KEY] {
            if !batch.columns.iter().any(|v| v.key == key) {
                return Err(Error(format!("missing column {key}")));
            }
        }
        let poses = require::<Pose>(batch)?.read_fixed::<Pose>()?;
        require::<Hierarchy>(batch)?;
        let mut cameras = Vec::new();
        if let Some(c) = take::<Camera>(batch) {
            cameras = c.read_fixed::<CameraSpec>()?;
            ensure(
                cameras.iter().all(|v| v.is_main == cameras[0].is_main),
                "mixed camera layout",
            )?;
        }
        let mut renderers = Vec::new();
        if let Some(c) = take::<MeshRenderer>(batch) {
            renderers = c
                .data
                .chunks_exact(Renderer::WIDTH)
                .map(Renderer::read)
                .collect::<Result<_>>()?;
        }
        let mut lod = Vec::new();
        if let Some(c) = take::<LodSpec>(batch) {
            lod = variable_rows(&c.data, count)?
                .map(|v| Selection::read(v, None))
                .collect::<Result<_>>()?;
        }
        let level = batch.columns.iter().any(|v| v.key == Level::KEY);
        let mut selected = false;
        let mut shape = None;
        for (i, &id) in batch.ids.iter().enumerate() {
            let model = if let Some(v) = renderers.get(i) {
                let m = &tables.models[v.model as usize].1;
                if let Some(list) = v.overrides
                    && checked.insert((v.model, list))
                {
                    m.validate_overrides("Cell", id, &tables.overrides[list as usize])?;
                }
                Some(m)
            } else {
                None
            };
            if let Some(v) = lod.get_mut(i) {
                selected = v.resolve(model, tables)?;
                ensure(
                    v.source.is_none() || level || purpose == Purpose::Edit,
                    "unexpected source LOD",
                )?;
                ensure(v.source.is_some() || selected, "empty runtime LOD column")?;
                let layout = (
                    selected,
                    v.source.is_some(),
                    v.fixed.is_some(),
                    v.member.is_some(),
                    v.proxy.is_some(),
                );
                ensure(*shape.get_or_insert(layout) == layout, "mixed LOD layout")?;
            } else if model.is_some_and(|m| m.levels.len() > 1 || m.lod.lod_range.is_some()) {
                return Err(Error(format!(
                    "entity {id} missing column {}",
                    LodSpec::KEY
                )));
            }
        }
        let mut extra = ColumnBatch::new(count);
        macro_rules! install {
            ($($ty:ty),+) => { $(
                let values = asset_values::<$ty>(batch, deps)?;
                if !values.is_empty() { extra.push(values); }
            )+ };
        }
        install!(Lightmap, Level, UiDocument, Image, Text);
        let animators = asset_values::<TransformAnimator>(batch, deps)?;
        let characters = asset_values::<CharacterAnimator>(batch, deps)?;
        if !characters.is_empty() {
            ensure(
                animators.is_empty(),
                "only a single animator may drive a Pose",
            )?;
            extra.push(characters);
        }
        Ok(Self {
            poses,
            hierarchy,
            cameras,
            renderers,
            lod,
            selected,
            level,
            extra,
            environment: asset_values(batch, deps)?,
            animators,
            behaviors: asset_values(batch, deps)?,
        })
    }
}

impl MapEntry {
    /// Decode uncompressed v8 data with the immutable directory's identity,
    /// purpose and platform. Suitable for off-thread preparation.
    pub fn prepare_cell_v8(
        &self,
        uid: AssetUid,
        raw: &[u8],
        registry: &Registry,
    ) -> Result<PreparedScene> {
        self.prepare_bound_cell(uid, uid, raw, registry)
    }

    // Isolated Play owns private cache keys. Check the wire UID against the
    // original address, and the digest and local Cell ID against this directory.
    pub(crate) fn prepare_bound_cell(
        &self,
        uid: AssetUid,
        wire_uid: AssetUid,
        raw: &[u8],
        registry: &Registry,
    ) -> Result<PreparedScene> {
        let mut tables = Tables::default();
        let (cell, tree) =
            self.decode_cell_v8_with_tables(uid, wire_uid, raw, registry, &mut tables)?;
        let prepared = PreparedScene::prepare(
            cell,
            tree,
            tables,
            registry,
            self.purpose,
            self.platform.clone(),
        )?;
        for group in &prepared.tables.groups {
            if !self.manifest.groups.iter().any(|g| g.group_id == *group) {
                return Err(Error(format!("Cell {uid}: unknown HLOD group {group}")));
            }
        }
        Ok(prepared)
    }
}

impl PreparedScene {
    /// For standalone files. Map consumers use MapEntry::prepare_cell_v8.
    pub fn decode(
        file: &str,
        raw: &[u8],
        registry: &Registry,
        purpose: Purpose,
        platform: &str,
    ) -> Result<Self> {
        let mut tables = Tables::default();
        let cell = CellColumns::decode_with_tables(file, raw, registry, &mut tables)?;
        let tree = cell.hierarchy_batches()?;
        if purpose != Purpose::Edit {
            ensure(
                !cell
                    .batches
                    .iter()
                    .flat_map(|b| &b.columns)
                    .any(|v| v.key == EditorOnly::KEY),
                "unexpected editor row",
            )?;
        }
        Self::prepare(cell, tree, tables, registry, purpose, platform.into())
    }

    fn prepare(
        mut cell: CellColumns<'_>,
        tree: HierarchyBatches,
        tables: Tables,
        registry: &Registry,
        purpose: Purpose,
        platform: String,
    ) -> Result<Self> {
        let file = cell.uid.to_string();
        tables.check(&cell)?;
        let mut checked = HashSet::new();
        let mut batches = Vec::with_capacity(cell.batches.len());
        let mut keys = HashMap::new();
        let mut shapes = Vec::new();
        if cell
            .batches
            .iter()
            .flat_map(|b| &b.columns)
            .any(|c| c.key == Behaviors::KEY)
        {
            for (i, batch) in cell.batches.iter().enumerate() {
                for &id in &batch.ids {
                    keys.insert(id, i);
                }
                shapes.push(batch.columns.iter().map(|c| c.key).collect::<Vec<_>>());
            }
        }
        let mut camera_ids = HashSet::new();
        for (i, (batch, links)) in cell.batches.iter_mut().zip(tree.links).enumerate() {
            let values = SceneBatch::prepare(
                batch,
                links,
                &cell.dependencies,
                &tables,
                purpose,
                &mut checked,
            )
            .map_err(|e| Error(format!("Cell {file} batch {i}: {e}")))?;
            if !values.cameras.is_empty() {
                camera_ids.extend(batch.ids.iter().copied());
            }
            batches.push(values);
        }
        let cameras = if camera_ids.is_empty() {
            Vec::new()
        } else {
            tree.order
                .iter()
                .filter(|id| camera_ids.contains(*id))
                .copied()
                .collect()
        };
        for value in batches.iter().flat_map(|b| &b.behaviors) {
            value.visit_references(|id, key| {
                if let Some(key) = key
                    && !shapes[keys[&id]].contains(&key)
                {
                    return Err(Error(format!("Cell {file}: entity {id} missing {key}")));
                }
                Ok(())
            })?;
        }
        let dependencies = std::mem::take(&mut cell.dependencies);
        let cell = PreparedCell::from_columns(&file, cell, registry)?;
        Ok(Self {
            cell,
            platform,
            purpose,
            dependencies,
            tables,
            batches,
            cameras,
        })
    }

    pub fn file(&self) -> &PreparedCell {
        &self.cell
    }

    /// Called inside a structural commit. No external requests or rule edits
    /// are published here. Each successful renderer owns its references.
    pub fn stage(self, world: &mut EcsWorld, placement: ScenePlacement<'_>) -> Result<StagedScene> {
        self.stage_with(world, placement, |_, _, _| Ok(()))
    }

    /// Let the transaction contribute placement-specific columns (e.g.
    /// activity) to the final bundle, without a second structural change.
    pub fn stage_with(
        self,
        world: &mut EcsWorld,
        placement: ScenePlacement<'_>,
        mut extend: impl FnMut(&[PersistentId], &[Entity], &mut ColumnBatch) -> Result<()>,
    ) -> Result<StagedScene> {
        let Self {
            cell,
            platform,
            purpose,
            dependencies: _,
            tables,
            batches,
            cameras,
        } = self;
        let file = cell.uid.to_string();
        let offset = cell.local_offset.affine();
        let parent = match placement.owner {
            Some(owner) => {
                world
                    .get::<WorldTransform>(owner)
                    .ok_or_else(|| Error(format!("Cell {file}: missing placement transform")))?
                    .model
            }
            None => Affine3::IDENTITY,
        };
        let space = (cell.local_offset.rotation != [0.; 3] || cell.local_offset.scale != [1.; 3])
            .then(|| CellSpace::new(placement.cell_id, offset));
        let groups = tables
            .groups
            .iter()
            .map(|id| match placement.groups {
                Some(map) => map
                    .get(id)
                    .copied()
                    .ok_or_else(|| Error(format!("Cell {file}: missing group {id}"))),
                None => Ok(*id),
            })
            .collect::<Result<Vec<_>>>()?;
        let remaps = RemapStats {
            models: tables.models.len(),
            overrides: tables.overrides.len(),
            rules: tables.rules.len(),
            groups: groups.len(),
            rule_users: 0,
        };
        let meshes = if tables.models.is_empty() {
            None
        } else {
            Some(
                world
                    .get_resource_or_init::<MeshDescriptors>()
                    .remap_columns(&file, &platform, tables.models, tables.overrides)?,
            )
        };
        let mut work = Work {
            placement,
            edit: purpose == Purpose::Edit,
            space,
            offset: Arc::new(offset),
            placed: parent * offset,
            meshes,
            groups,
            rules: tables.rules,
            animations: HashMap::new(),
            ibls: HashMap::new(),
            pending: Vec::new(),
            links: Vec::new(),
            spheres: Vec::new(),
            remaps,
        };
        let mut batches = batches.into_iter();
        let result = cell.install_with(world, |source, entities, ids| {
            let batch = batches.next().expect("one scene adapter per batch");
            let mut values = work.columns(batch, entities, ids)?;
            extend(source, ids, &mut values)?;
            Ok(values)
        });
        // A failed reservation has already despawned its initialized prefix.
        // Temporary remap holds span construction, including all insertion hooks.
        if let Some(map) = work.meshes.take() {
            map.release(&mut world.resource_mut::<MeshDescriptors>())?;
        }
        let mut columns = result?;
        if let Err(error) = hierarchy::attach_ordered(world, &mut work.links) {
            columns.unload(world)?;
            return Err(error);
        }
        {
            hierarchy::propagate_mounted(world, columns.entities(), work.placement.owner);
            for (entity, handle) in work.spheres {
                let model = world.get::<WorldTransform>(entity).unwrap().model;
                let sphere = if let Some(handle) = handle {
                    let definition = world.resource::<MeshDescriptors>().get(handle).unwrap();
                    WorldBounds::from_model(model, definition)
                } else {
                    WorldBounds {
                        center: model.translation,
                        radius: 1.,
                    }
                };
                *world.get_mut::<WorldBounds>(entity).unwrap() = sphere;
            }
        }
        let cameras: Vec<_> = cameras
            .into_iter()
            .map(|id| columns.entity(id).unwrap())
            .collect();
        // The old source path selects the last explicit main, otherwise the
        // first camera. Batch keys and file-local IDs have no ordering role.
        let main_camera = cameras
            .iter()
            .rev()
            .find(|&&e| world.get::<MainCamera>(e).is_some())
            .or_else(|| cameras.first())
            .copied();
        Ok(StagedScene {
            columns,
            remaps: work.remaps,
            rules: work.pending,
            main_camera,
            cameras,
        })
    }
}

struct Work<'a> {
    placement: ScenePlacement<'a>,
    edit: bool,
    space: Option<CellSpace>,
    offset: Arc<Affine3>,
    placed: Affine3,
    meshes: Option<MeshColumnRemap>,
    animations: HashMap<AssetUid, AssetHandle<AnimationClipAsset>>,
    ibls: HashMap<AssetUid, AssetHandle<IblAsset>>,
    groups: Vec<u32>,
    rules: Vec<(
        crate::fileloader::world_format::cell_codec::RuleTableEntry,
        crate::scene::streaming::lod_cut::rules::LodRule,
    )>,
    pending: Vec<RuleEdit>,
    links: Vec<(Entity, Entity, u32)>,
    spheres: Vec<(Entity, Option<crate::scene::MeshHandle>)>,
    remaps: RemapStats,
}

impl Work<'_> {
    fn columns(
        &mut self,
        scene: SceneBatch,
        entities: &mut LocalEntities,
        ids: &[Entity],
    ) -> Result<ColumnBatch> {
        let SceneBatch {
            mut extra,
            mut poses,
            hierarchy,
            cameras,
            renderers,
            lod,
            selected,
            level,
            mut animators,
            environment,
            behaviors,
        } = scene;
        let n = ids.len();
        for ((&entity, link), pose) in ids.iter().zip(&hierarchy).zip(&mut poses) {
            let parent = match link.parent {
                Some(id) => Some(entities.resolve(id)?),
                None => {
                    if self.space.is_none() && self.offset.translation != Vec3::ZERO {
                        pose.translation = (Vec3::from_array(pose.translation)
                            + self.offset.translation)
                            .to_array();
                    }
                    self.placement.owner
                }
            };
            if let Some(parent) = parent {
                self.links.push((entity, parent, link.order));
            }
        }
        if self.edit {
            extra.push(hierarchy);
        }
        if let Some(space) = &self.space {
            extra.push(vec![space.clone(); n]);
        }
        extra.push(poses);
        extra.push(vec![WorldTransform::default(); n]);
        extra.push(vec![CellMembership(self.placement.cell_id); n]);
        extra.push((0..n).map(|_| FileEntity).collect());
        if !cameras.is_empty() {
            if cameras[0].is_main {
                extra.push_marker::<MainCamera>();
            }
            extra.push(
                cameras
                    .into_iter()
                    .map(|c| Camera {
                        target: self.placement.target,
                        ..c.into()
                    })
                    .collect(),
            );
        }
        if !animators.is_empty() {
            for item in &mut animators {
                let uid = item.clip.uid;
                item.clip = *self
                    .animations
                    .entry(uid)
                    .or_insert_with(|| self.placement.store.animation_handle(uid));
            }
            extra.push(animators);
        }
        if !environment.is_empty() {
            extra.push(
                environment
                    .into_iter()
                    .map(|v| {
                        let mut item = Environment::from(v);
                        item.ibl = v.ibl.map(|id| {
                            *self
                                .ibls
                                .entry(id)
                                .or_insert_with(|| self.placement.store.ibl_handle(id))
                        });
                        item
                    })
                    .collect(),
            );
        }
        if !behaviors.is_empty() {
            for value in &behaviors {
                value.visit_references(|id, _| entities.resolve(id).map(drop))?;
            }
            extra.push(behaviors);
        }
        let mut models = Vec::with_capacity(renderers.len());
        if !renderers.is_empty() {
            let meshes = self
                .meshes
                .as_ref()
                .ok_or_else(|| Error("missing model remap".into()))?;
            for r in renderers {
                models.push(meshes.renderer(r.model, r.overrides, r.cast, r.receive, r.layer)?);
            }
        }
        if selected {
            self.selection(&mut extra, ids, &models, &lod);
        }
        if let Some(first) = lod.first() {
            if level && first.fixed.is_some() && *self.offset != Affine3::IDENTITY {
                extra.push((0..n).map(|_| LevelOffset(*self.offset)).collect());
            }
            if first.source.is_some() {
                extra.push(lod.into_iter().map(|v| v.source.unwrap()).collect());
            }
        }
        if !models.is_empty() {
            extra.push(models);
        }
        Ok(extra)
    }

    fn selection(
        &mut self,
        batch: &mut ColumnBatch,
        ids: &[Entity],
        models: &[MeshRenderer],
        lod: &[Selection],
    ) {
        let mut inputs = Vec::with_capacity(ids.len());
        let mut spheres = Vec::with_capacity(ids.len());
        let mut placed = Vec::new();
        for (i, (&entity, item)) in ids.iter().zip(lod).enumerate() {
            let handle = models.get(i).map(MeshRenderer::handle);
            let max_range = item.range.unwrap_or(f32::MAX);
            inputs.push(Lod::single(max_range, item.scale));
            if let Some((center, radius)) = item.fixed {
                spheres.push(WorldBounds::placed(self.placed, center, radius));
                if let Some(owner) = self.placement.owner {
                    placed.push(FixedPlacement {
                        owner,
                        offset: self.offset.clone(),
                        local: WorldBounds {
                            center: center.into(),
                            radius,
                        },
                    });
                }
            } else {
                self.spheres.push((entity, handle));
                spheres.push(WorldBounds::default());
            }
            if let Some(rule) = item.default.or(item.custom) {
                let source = handle.expect("validated model rule").rule_source();
                self.remaps.rule_users += 1;
                self.pending.push(RuleEdit::Mount {
                    entity,
                    source,
                    rule: self.rules[rule as usize].1.clone(),
                    max_range,
                    scale: item.scale,
                });
                if let Some(custom) = item.custom {
                    self.pending.push(RuleEdit::Override {
                        entity,
                        rule: Some(self.rules[custom as usize].1.clone()),
                    });
                }
            }
        }
        batch.push(inputs);
        batch.push(spheres);
        if lod[0].fixed.is_some() {
            batch.push((0..ids.len()).map(|_| FixedBounds).collect());
        }
        if !placed.is_empty() {
            batch.push(placed);
        }
        if lod[0].member.is_some() {
            batch.push(
                lod.iter()
                    .map(|v| HlodMember(self.groups[v.member.unwrap() as usize]))
                    .collect(),
            );
        }
        if lod[0].proxy.is_some() {
            batch.push(
                lod.iter()
                    .map(|v| HlodProxy(self.groups[v.proxy.unwrap() as usize]))
                    .collect(),
            );
        }
        // Lod requires LodState and LodLeases. The ECS constructors initialize
        // both exactly once, with no active, target or prefetch tier.
    }
}
