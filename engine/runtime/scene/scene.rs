use crate::ecs::{
    BevyChildren, Bundle, ChildOf, Component, EcsWorld, EcsWorldExt, Entity, Schedule, Tick,
    WorldInstanceId,
};
use crate::fileloader::{
    cooked::{
        CellAsset, CellId, IblAsset, LightData, MeshAsset, PreparedRecord, ReflectionProbe,
        ResolvedMaterialV2, SceneAsset, WorldManifest,
    },
    ecs_asset::{PersistentId, Record},
};
use crate::foundation::math::{Affine3, Mat4, Vec3};
use crate::foundation::{
    CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::residency::AssetLifecycleManager;
use std::collections::HashMap;
use streaming::lod_cut::{
    FixedBounds, FixedPlacement, LightmapLease,
    rules::{LodRule, LodRuleTable, RuleEdit},
};

pub mod animation;
pub mod assets;
#[path = "components/components.rs"]
pub mod components;
pub mod hierarchy;
pub mod mesh_descriptors;
#[path = "streaming/streaming.rs"]
pub mod streaming;

pub use crate::application::FrameView;
pub use crate::render::material::{DynamicMaterial, ParamHandle};
pub use assets::{AssetHandle, AssetStore};
pub use components::{
    BakedLightOccluder, CellBox, Level, Lightmap, LodSpec, PlanarReflection, Pose,
    TransformAnimator,
};
pub use mesh_descriptors::{MeshDescriptors, MeshHandle, MeshKey, MeshRemap, MeshRenderer};
pub use streaming::{
    ActiveCell, Cell, CellMembership, CellRuntime, CellStatus, DataLayerMembership,
    EntityAssetLeases, GroupResidencyState, GroupResidencyTable, HlodMember, HlodProxy,
    LevelActivity, LevelStatus, Lod, LodLeases, LodState, MeshRenderFlags, PRIORITY_CRITICAL,
    PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL, StreamRequest, StreamingSource,
    StreamingStepOutput, WorldBounds, WorldStreamingState, step_cells, step_lod_residency_and_cut,
};

#[derive(Component, Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "components::DisplayName", into = "components::DisplayName")]
pub struct Name(pub String);

/// File-created entities are indexed by ActiveCell. Gameplay may also attach
/// CellMembership to its own entities, which have no source record.
#[derive(Component)]
struct FileEntity;

type GameplayMembers = crate::ecs::query::QueryState<
    (Entity, &'static CellMembership),
    crate::ecs::Without<FileEntity>,
>;

/// Reused across placement runs. Recursive Level teardown uses its own buffers.
#[derive(Default)]
struct UnmountWork {
    entities: Vec<Entity>,
    leaving: crate::ecs::entity::EntityHashSet,
    gameplay: Option<GameplayMembers>,
}

/// Consecutive ready siblings commonly belong to one HLOD group. Keep just
/// the current run, and publish it before any nested teardown or removal hook.
#[derive(Default)]
struct DepartingChildren {
    parent: Option<u32>,
    count: u16,
}

impl DepartingChildren {
    fn apply(&mut self, ecs: &mut EcsWorld, proxy: Option<u32>) {
        let parent = self.parent.take();
        let count = std::mem::take(&mut self.count);
        if (parent.is_some() || proxy.is_some())
            && let Some(mut table) = ecs.get_resource_mut::<GroupResidencyTable>()
        {
            if let Some(id) = parent
                && let Some(group) = table.get_mut(id)
            {
                group.ready_children = group.ready_children.saturating_sub(count);
            }
            if let Some(id) = proxy
                && let Some(group) = table.get_mut(id)
            {
                group.self_ready = false;
            }
        }
    }
}

/// Mount-time context only. Local parents refer to rows in this file, while
/// its roots may attach to a pre-existing Level placement.
struct FilePlacement<'a> {
    id: CellId,
    owner: Option<Entity>,
    local_offset: Transform,
    groups: Option<&'a HashMap<u32, u32>>,
    decoded: Option<&'a crate::fileloader::mount::MapCell>,
    models: &'a std::collections::BTreeMap<
        crate::fileloader::uid::AssetUid,
        components::MeshDefinition,
    >,
    skip: Option<&'a std::collections::HashSet<u32>>,
}

/// World-space affine map. In particular, Affine3A would round this up to 64 bytes.
#[derive(Component, Debug, Clone, Copy, PartialEq, Default)]
#[repr(transparent)]
pub struct WorldTransform {
    pub model: Affine3,
}

impl WorldTransform {
    pub fn matrix(&self) -> Mat4 {
        self.model.into()
    }
}

impl From<Mat4> for WorldTransform {
    fn from(model: Mat4) -> Self {
        Self {
            model: Affine3::from_mat4(model),
        }
    }
}

const _: () = {
    assert!(size_of::<Pose>() == 36);
    assert!(size_of::<WorldTransform>() == 48);
    assert!(size_of::<WorldBounds>() == 16);
};

pub use crate::ecs::{BevyChildren as Children, ChildOf as Parent};

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "components::Visible", into = "components::Visible")]
pub struct Visibility(pub bool);

/// Read-only projection for editor and script clients. Never an ECS component.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshProjection {
    pub mesh: AssetHandle<MeshAsset>,
    pub materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub render_layer_mask: u32,
}

/// Per-entity custom shader parameters mapped directly to `Object.custom_data` (`array<vec4<f32>, 2>`).
/// Mutating this component never breaks material SRP batching.
#[derive(Component, Debug, Clone, Copy, Default, PartialEq)]
pub struct RenderCustomData(pub [[f32; 4]; 2]);

/// Per-world rendering parameters. Wind and custom values are published via
/// user_globals. Built-in lighting controls are copied to each view instead.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalRenderParams {
    /// `(dir.x, dir.y, dir.z, strength)` wind vector for WPO foliage/cloth shaders.
    pub wind: [f32; 4],
    /// Up to 8 user-defined `vec4<f32>` global shader slots.
    pub custom: [[f32; 4]; 8],
    /// 0 selects the primary bake, 1 the alternate. Single-state assets ignore it.
    pub baked_lighting_blend: f32,
}

impl Default for GlobalRenderParams {
    fn default() -> Self {
        Self {
            wind: [1.0, 0.0, 0.0, 0.0],
            custom: [[0.0; 4]; 8],
            baked_lighting_blend: 0.0,
        }
    }
}

impl GlobalRenderParams {
    pub(crate) fn bounded_lighting_blend(value: f32) -> f32 {
        if value.is_finite() {
            value.clamp(0., 1.)
        } else {
            0.
        }
    }
}

#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Light(pub LightData);

#[derive(Component, Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(
    from = "components::EnvironmentSpec",
    into = "components::EnvironmentSpec"
)]
pub struct Environment {
    pub ibl: Option<AssetHandle<IblAsset>>,
    pub skybox_intensity: f32,
    pub ibl_intensity: f32,
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
    pub probe: Option<ReflectionProbe>,
}

impl Default for Environment {
    fn default() -> Self {
        Self {
            ibl: None,
            skybox_intensity: 1.0,
            ibl_intensity: 1.0,
            ambient_color: [0.15, 0.18, 0.24],
            ambient_intensity: 0.25,
            probe: None,
        }
    }
}

#[derive(Component, Debug, Clone, Copy)]
pub struct Camera {
    pub pose: CameraPose,
    pub pipeline: PipelineId,
    pub target: TargetId,
    pub exposure: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Viewport {
    pub target: TargetId,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone)]
pub struct GameView {
    pub id: ViewId,
    pub world: WorldId,
    pub viewport: Viewport,
    pub cameras: Vec<Entity>,
    pub main_camera: Entity,
    /// Temporary vertical viewing span for the main viewport, in world units.
    pub orthographic_height: Option<f32>,
}

/// A runtime entity captured together with its originating world instance.
/// Use this for references that can survive a world switch or a slot reload.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntityHandle {
    instance: WorldInstanceId,
    entity: Entity,
}

pub struct World {
    pub post_process: crate::render::PostProcessSettings,
    pub bypass_post_process: bool,
    pub global_params: GlobalRenderParams,
    pub id: WorldId,
    pub instance_id: WorldInstanceId,
    pub ecs: EcsWorld,
    pub systems: Schedule,
    pub(crate) frame_systems: Option<Box<crate::application::WorldSchedules>>,
    #[cfg(feature = "ecs-monitor")]
    pub(crate) monitor: Option<Box<crate::ecs::monitor::Capture>>,
    pub views: Vec<GameView>,
    pub last_sync_tick: Tick,
    pub needs_full_sync: bool,
    pub source_id_to_entity: HashMap<u32, Entity>,
}

impl World {
    pub fn new(id: WorldId) -> Self {
        let mut ecs = EcsWorld::new();
        ecs.insert_resource(streaming::level::MountedFiles::default());
        Self {
            post_process: Default::default(),
            bypass_post_process: false,
            global_params: GlobalRenderParams::default(),
            id,
            instance_id: WorldInstanceId::next(),
            ecs,
            systems: Schedule::default(),
            frame_systems: None,
            #[cfg(feature = "ecs-monitor")]
            monitor: None,
            views: Vec::new(),
            last_sync_tick: Tick::new(0),
            needs_full_sync: true,
            source_id_to_entity: HashMap::new(),
        }
    }

    pub fn entity_for_source_id(&self, cell: CellId, id: u32) -> Option<Entity> {
        if cell.is_persistent() {
            self.source_id_to_entity.get(&id).copied()
        } else {
            self.mounted_entity_for_source(cell, id)
        }
    }

    pub fn init_world_streaming(&mut self, manifest: impl Into<std::sync::Arc<WorldManifest>>) {
        let manifest = manifest.into();
        if !manifest.world_uid.is_nil() {
            self.set_root_scene_uid(manifest.world_uid);
        }
        let state = WorldStreamingState::from_manifest(manifest);
        let table = GroupResidencyTable::from_manifest(&state.manifest, &state.active_data_layers);
        self.ecs.insert_resource(state);
        self.ecs.insert_resource(table);
        self.create_cell_controls();
    }

    pub fn streaming_state(&self) -> Option<&WorldStreamingState> {
        self.ecs.get_resource::<WorldStreamingState>()
    }

    pub fn streaming_state_mut(&mut self) -> Option<crate::ecs::Mut<'_, WorldStreamingState>> {
        self.ecs.get_resource_mut::<WorldStreamingState>()
    }

    pub fn group_residency(&self) -> Option<&GroupResidencyTable> {
        self.ecs.get_resource::<GroupResidencyTable>()
    }

    pub fn group_residency_mut(&mut self) -> Option<crate::ecs::Mut<'_, GroupResidencyTable>> {
        self.ecs.get_resource_mut::<GroupResidencyTable>()
    }

    /// Capture a local entity in its source world before passing it to another system.
    pub fn entity_handle(&self, entity: Entity) -> Option<EntityHandle> {
        self.ecs.contains_entity(entity).then_some(EntityHandle {
            instance: self.instance_id,
            entity,
        })
    }

    pub fn resolve_entity(&self, handle: EntityHandle) -> Option<Entity> {
        (handle.instance == self.instance_id && self.ecs.contains_entity(handle.entity))
            .then_some(handle.entity)
    }

    pub fn validate(&self) -> Result<()> {
        for v in &self.views {
            ensure(v.world == self.id, "GameView belongs to another World")?;
            ensure(
                v.viewport.width > 0 && v.viewport.height > 0,
                "empty Viewport",
            )?;
            ensure(
                v.cameras.contains(&v.main_camera),
                "MainCamera missing from GameView",
            )?;
            for (i, e) in v.cameras.iter().enumerate() {
                ensure(!v.cameras[..i].contains(e), "duplicate Camera in GameView")?;
                let camera = self
                    .ecs
                    .get::<Camera>(*e)
                    .ok_or_else(|| crate::foundation::Error("Camera entity missing".into()))?;
                ensure(camera.pose.valid(), "invalid camera projection")?;
            }
        }
        Ok(())
    }

    pub fn set_parent(&mut self, child: Entity, parent: Entity) -> Result<()> {
        hierarchy::reparent(&mut self.ecs, child, Some(parent), None)
    }

    fn remap_groups(&mut self, entity: Entity, ids: &HashMap<u32, u32>) {
        if let Some(mut member) = self.ecs.get_mut::<HlodMember>(entity) {
            member.0 = ids[&member.0];
        }
        if let Some(mut proxy) = self.ecs.get_mut::<HlodProxy>(entity) {
            proxy.0 = ids[&proxy.0];
        }
    }

    // Procedural geometry and HLOD placeholders have no model descriptor.
    fn install_procedural_lod(
        &mut self,
        entity: Entity,
        spec: &LodSpec,
        position: [f32; 3],
        placement: Affine3,
        renderer: bool,
    ) -> Result<()> {
        if spec.levels.is_empty()
            && spec.parent_group.is_none()
            && spec.represents_group.is_none()
            && (!renderer || spec.lod_range.is_none())
        {
            return Ok(());
        }
        let bounds = match spec.bounds_override {
            Some((center, radius)) => WorldBounds::placed(placement, center, radius),
            None => WorldBounds {
                center: Vec3::from_array(position),
                radius: 1.,
            },
        };
        let max_range = spec.effective_range(None);
        let scale = spec.distance_scale;
        let mut e = self.ecs.entity_mut(entity);
        e.insert((Lod::single(max_range, scale), bounds));
        if spec.bounds_override.is_some() {
            e.insert(FixedBounds);
        }
        if let Some(id) = spec.parent_group {
            e.insert(HlodMember(id));
        }
        if let Some(id) = spec.represents_group {
            e.insert(HlodProxy(id));
        }
        if !spec.levels.is_empty() || renderer {
            let rule = LodRule::from_lod(spec).map_err(|e| crate::foundation::Error(e.into()))?;
            // Model handles always have a nonzero generation in the high word.
            self.ecs
                .get_resource_or_init::<LodRuleTable>()
                .queue(RuleEdit::Mount {
                    entity,
                    source: u64::from(entity.index_u32()),
                    rule,
                    max_range,
                    scale,
                });
        }
        Ok(())
    }

    fn spawn_at(
        &mut self,
        bundle: impl Bundle,
        owner: Option<Entity>,
        space: Option<&hierarchy::CellSpace>,
    ) -> Entity {
        match (owner, space) {
            (None, None) => self.ecs.spawn(bundle).id(),
            (Some(parent), None) => self.ecs.spawn((bundle, ChildOf(parent))).id(),
            (None, Some(space)) => self.ecs.spawn((bundle, space.clone())).id(),
            (Some(parent), Some(space)) => self
                .ecs
                .spawn((bundle, ChildOf(parent), space.clone()))
                .id(),
        }
    }

    fn spawn_cell_records(
        &mut self,
        placement: FilePlacement<'_>,
        records: &[Record],
        prepared: Vec<PreparedRecord>,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<(Vec<Entity>, Vec<Entity>, Option<Entity>)> {
        let FilePlacement {
            id: cell_id,
            owner,
            local_offset,
            groups,
            decoded,
            models,
            skip,
        } = placement;
        let include = |row: &Record| skip.is_none_or(|ids| !ids.contains(&row.id));
        if decoded.is_some() {
            for row in &prepared {
                if let Some(lod) = &row.lod {
                    for g in [lod.parent_group, lod.represents_group]
                        .into_iter()
                        .flatten()
                    {
                        ensure(
                            groups.map_or_else(
                                || {
                                    self.group_residency()
                                        .is_some_and(|table| table.get(g).is_some())
                                },
                                |ids| ids.contains_key(&g),
                            ),
                            "Cell references unknown HLOD group",
                        )?;
                    }
                }
            }
        }
        let edit = decoded.map_or_else(
            || self.source_editing(),
            |file| {
                file.file.entry.purpose
                    == crate::fileloader::world_format::cell_codec::Purpose::Edit
            },
        );
        // Flat Level files normally arrive in order and can spawn directly with
        // their placement parent. Queue shuffled roots with the other links.
        let defer_roots = owner.is_some()
            && !prepared
                .iter()
                .filter(|r| r.hierarchy.parent.is_none())
                .map(|r| r.hierarchy.order)
                .is_sorted();
        let mut source_models = Vec::new();
        let mut fixed_spheres = Vec::new();
        let mut prepared = prepared.into_iter();
        let mut parents = Vec::new();
        let mut spawned = Vec::with_capacity(records.len());
        let mut cameras = Vec::new();
        let mut main_camera = None;

        let offset = local_offset.affine();
        let placement = owner
            .and_then(|e| self.ecs.get::<WorldTransform>(e))
            .map_or(offset, |wt| wt.model * offset);
        // Pure translations can be folded into the existing writable root Pose.
        // More general offsets can introduce shear. Share the immutable space
        // across this instance and apply it only at its hierarchy boundary.
        let space = (local_offset.rotation != [0.; 3] || local_offset.scale != [1.; 3])
            .then(|| hierarchy::CellSpace::new(cell_id, offset));
        let result = (|| -> Result<()> {
            for (index, row) in records.iter().enumerate() {
                let PreparedRecord {
                    render: e,
                    hierarchy,
                    lod,
                } = match prepared.next() {
                    Some(record) => record,
                    None => PreparedRecord::project(row)?,
                };
                if !include(row) {
                    continue;
                }
                let mut local_pose = e.transform;
                if space.is_none() && e.parent.is_none() && offset.translation != Vec3::ZERO {
                    local_pose.translation =
                        (Vec3::from_array(local_pose.translation) + offset.translation).to_array();
                }
                let base = (
                    Name(e.name),
                    local_pose,
                    WorldTransform::default(),
                    Visibility(e.visible),
                    CellMembership(cell_id),
                    FileEntity,
                    PersistentId(e.id),
                );
                let order = hierarchy.order;
                let root_parent = owner.filter(|_| e.parent.is_none() && !defer_roots);
                let refs = decoded.map(|file| &file.data.instances[index]);
                let model = e.mesh_renderer.as_ref().and_then(|m| models.get(&m.mesh));
                let uses_model = model.is_some() || refs.is_some_and(|r| r.model.is_some());
                let entity = if edit {
                    self.spawn_at((base, hierarchy), root_parent, space.as_ref())
                } else {
                    self.spawn_at(base, root_parent, space.as_ref())
                };
                spawned.push(entity);
                if let Some(spec) = &lod {
                    if let Some((center, radius)) = spec.bounds_override {
                        if offset != Affine3::IDENTITY && row.components.contains_key("falx.level")
                        {
                            self.ecs
                                .entity_mut(entity)
                                .insert(streaming::level::LevelOffset(offset));
                        }
                        if owner.is_some() {
                            fixed_spheres.push((
                                entity,
                                WorldBounds {
                                    center: center.into(),
                                    radius,
                                },
                            ));
                        }
                    }
                    if !uses_model {
                        self.install_procedural_lod(
                            entity,
                            spec,
                            local_pose.translation,
                            placement,
                            e.mesh_renderer.is_some(),
                        )?;
                        if let Some(ids) = groups {
                            self.remap_groups(entity, ids);
                        }
                    }
                    // Only the edit World needs exact inheritance/override provenance.
                    // Level anchors still use their authored streaming distances.
                    if decoded.is_some_and(|f| {
                        f.file.entry.purpose
                            == crate::fileloader::world_format::cell_codec::Purpose::Edit
                    }) || row.components.contains_key("falx.level")
                    {
                        self.ecs.entity_mut(entity).insert(spec.clone());
                    }
                }
                if decoded.is_none()
                    && let Some(spec) = e.mesh_renderer
                {
                    if let Some(definition) = model {
                        source_models.push((entity, definition, spec, lod));
                    } else {
                        MeshRenderer::install_geometry(&mut self.ecs, entity, spec)?;
                    }
                }
                if e.parent.is_some() || defer_roots {
                    parents.push((entity, e.parent, order));
                }
                for (key, value) in &row.components {
                    if !PreparedRecord::projected(key) {
                        (components::registry().get(key)?.insert)(&mut self.ecs, entity, value)?;
                    }
                }

                if let Some(light) = e.light {
                    self.ecs.try_insert_component(entity, Light(light))?;
                }
                if let Some(env) = e.environment {
                    self.ecs.try_insert_component(
                        entity,
                        Environment {
                            ibl: env.ibl.map(|uid| store.ibl_handle(uid)),
                            skybox_intensity: env.skybox_intensity,
                            ibl_intensity: env.ibl_intensity,
                            ambient_color: env.ambient_color,
                            ambient_intensity: env.ambient_intensity,
                            probe: env.probe,
                        },
                    )?;
                }
                if let Some(anim) = e.animator {
                    self.ecs.try_insert_component(
                        entity,
                        TransformAnimator {
                            clip: store.animation_handle(anim.clip),
                            time: 0.0,
                            speed: anim.speed,
                            playing: anim.playing,
                            looping: anim.looping,
                        },
                    )?;
                }
                if let Some(cam) = e.camera {
                    components::CameraSpec::from(cam).install_for_target(
                        &mut self.ecs,
                        entity,
                        target,
                    );
                    cameras.push(entity);
                    if cam.is_main || main_camera.is_none() {
                        main_camera = Some(entity);
                    }
                }
            }

            if !parents.is_empty() {
                // Only resolve within this placement. During an edit restore,
                // a sibling or parent can already be resident in the same file.
                let local: HashMap<_, _> = records
                    .iter()
                    .filter(|row| include(row))
                    .zip(&spawned)
                    .map(|(record, &entity)| (record.id, entity))
                    .collect();
                let mut links = Vec::with_capacity(parents.len());
                let mut restored = Vec::new();
                for (child, parent_id, order) in parents {
                    let missing =
                        || crate::foundation::Error("missing parent after filtering".into());
                    let p = match parent_id {
                        None => owner.ok_or_else(missing)?,
                        Some(id) => match local.get(&id) {
                            Some(&p) => p,
                            None => {
                                let p =
                                    self.entity_for_source_id(cell_id, id).ok_or_else(missing)?;
                                hierarchy::apply_source_order(&mut self.ecs, child, Some(p))?;
                                restored.push((child, p));
                                continue;
                            }
                        },
                    };
                    links.push((child, p, order));
                }
                hierarchy::attach_ordered(&mut self.ecs, &mut links)?;
                // A restored branch may start at an existing row inside the
                // file, outside the newly spawned roots below the Level.
                for (child, p) in restored {
                    hierarchy::propagate_branch(&mut self.ecs, child, Some(p));
                }
            }

            hierarchy::propagate_mounted(&mut self.ecs, &spawned, owner);
            // Both installation paths need the final world affine for the
            // first sampling sphere, including nested, non-origin models.
            let mut source_revisions = HashMap::new();
            for (entity, definition, spec, lod) in source_models {
                let version = match source_revisions.entry(definition.uid) {
                    std::collections::hash_map::Entry::Occupied(e) => *e.get(),
                    std::collections::hash_map::Entry::Vacant(e) => {
                        let bytes = serde_json::to_vec(definition)
                            .map_err(|e| crate::foundation::Error(e.to_string()))?;
                        let digest = crate::foundation::binary::sha256(&bytes);
                        *e.insert(u64::from_le_bytes(digest[..8].try_into().unwrap()))
                    }
                };
                streaming::install_source_revision(
                    &mut self.ecs,
                    entity,
                    definition,
                    spec,
                    lod.as_ref(),
                    version,
                    placement,
                )?;
                if let Some(ids) = groups {
                    self.remap_groups(entity, ids);
                }
            }
            if let Some(file) = decoded {
                let mut entities = spawned.iter().copied();
                let destinations: Vec<_> = records
                    .iter()
                    .map(|row| if include(row) { entities.next() } else { None })
                    .collect();
                streaming::install_placed_cell_models(
                    &mut self.ecs,
                    &file.file.entry.platform,
                    &file.data,
                    &destinations,
                    placement,
                )?;
                if let Some(ids) = groups {
                    for (&entity, refs) in destinations.iter().zip(&file.data.instances) {
                        if let Some(e) = entity
                            && refs.model.is_some()
                        {
                            self.remap_groups(e, ids);
                        }
                    }
                }
            }
            // Both source and decoded model selection are now known. A single
            // unbounded tier, or a pure Level anchor, has no LOD sphere to track.
            if let Some(owner) = owner
                && !fixed_spheres.is_empty()
            {
                let offset = std::sync::Arc::new(offset);
                for (entity, local) in fixed_spheres {
                    if self.ecs.get::<FixedBounds>(entity).is_some() {
                        self.ecs.entity_mut(entity).insert(FixedPlacement {
                            owner,
                            offset: offset.clone(),
                            local,
                        });
                    }
                }
            }
            Ok(())
        })();
        if let Err(error) = result {
            // A reverse-order cascade may have already consumed a child.
            // Publish no source IDs until every row and relation has succeeded.
            for entity in spawned.into_iter().rev() {
                let _ = self.ecs.try_despawn(entity);
            }
            return Err(error);
        }
        if cell_id.is_persistent() {
            self.source_id_to_entity.extend(
                records
                    .iter()
                    .filter(|r| include(r))
                    .zip(&spawned)
                    .map(|(r, &e)| (r.id, e)),
            );
        }
        streaming::source::install_domains(self, &spawned);
        Ok((spawned, cameras, main_camera))
    }

    fn release_entities_residency(
        &mut self,
        entities: &[Entity],
        lifecycle: &mut Option<&mut AssetLifecycleManager>,
        close_levels: bool,
        mut departed: Option<&mut streaming::demand::Departed>,
    ) {
        // Adjacent siblings usually have the same component layout. Only
        // probe absent receipt types and Level once per archetype run.
        let mut previous = None;
        let (mut level, mut lod, mut fixed, mut lightmap) = (false, false, false, false);
        let mut children = DepartingChildren::default();
        for &entity in entities {
            let Ok(owner) = self.ecs.get_entity_mut(entity) else {
                continue;
            };
            let layout = owner.location().archetype_id;
            if previous != Some(layout) {
                previous = Some(layout);
                level = close_levels && owner.get::<components::LevelSpec>().is_some();
                lod = owner.get::<LodLeases>().is_some();
                fixed = owner.get::<EntityAssetLeases>().is_some();
                lightmap = owner.get::<LightmapLease>().is_some();
            }
            let (parent, proxy) = if level {
                children.apply(&mut self.ecs, None);
                self.forget_placement(entity, lifecycle.as_deref_mut());
                // Nested teardown can run commands and invalidate the location.
                let Ok(owner) = self.ecs.get_entity_mut(entity) else {
                    continue;
                };
                Self::release_receipts(owner, lifecycle, departed.as_deref_mut(), true, true, true)
            } else if lod || fixed || lightmap {
                Self::release_receipts(
                    owner,
                    lifecycle,
                    departed.as_deref_mut(),
                    lod,
                    fixed,
                    lightmap,
                )
            } else {
                continue;
            };
            if parent.is_some() {
                if children.parent != parent {
                    children.apply(&mut self.ecs, None);
                    children.parent = parent;
                }
                children.count = children.count.saturating_add(1);
            }
            if proxy.is_some() {
                children.apply(&mut self.ecs, proxy);
            }
        }
        children.apply(&mut self.ecs, None);
    }

    fn release_receipts(
        mut owner: crate::ecs::world::EntityWorldMut<'_>,
        lifecycle: &mut Option<&mut AssetLifecycleManager>,
        mut departed: Option<&mut streaming::demand::Departed>,
        lod: bool,
        fixed: bool,
        lightmap: bool,
    ) -> (Option<u32>, Option<u32>) {
        if lightmap
            && let Some(lease) = owner
                .get_mut::<LightmapLease>()
                .and_then(|mut v| v.0.take())
        {
            if let Some(mut work) = owner.get_resource_mut::<streaming::lod_cut::BindingWork>() {
                work.retire_lightmap(lease.uid);
            }
            if let Some(mgr) = lifecycle.as_deref_mut() {
                mgr.release_lease(lease);
            }
        }
        let mut child_dec = None;
        let mut proxy_clear = None;
        let target = lod
            .then(|| owner.get::<LodState>().and_then(LodState::target_lod))
            .flatten();
        if lod && let Some(mut node) = owner.get_mut::<LodLeases>() {
            if let Some(batch) = departed.as_deref_mut() {
                batch.lod(&node, target);
            }
            if let Some(mgr) = lifecycle.as_deref_mut() {
                for (_, leases) in node.leased_lods.drain(..) {
                    for lease in leases {
                        mgr.release_lease(lease);
                    }
                }
            } else {
                node.leased_lods.clear();
            }
            let child = std::mem::take(&mut node.reported_ready_as_child);
            let proxy = std::mem::take(&mut node.reported_ready_as_proxy);
            if child {
                child_dec = owner.get::<HlodMember>().map(|m| m.0);
            }
            if proxy {
                proxy_clear = owner.get::<HlodProxy>().map(|m| m.0);
            }
        }
        if fixed && let Some(mut holder) = owner.get_mut::<EntityAssetLeases>() {
            if let Some(batch) = departed {
                batch.fixed(&holder);
            }
            if let Some(mgr) = lifecycle.as_deref_mut() {
                for lease in holder.leases.drain(..) {
                    mgr.release_lease(lease);
                }
            } else {
                holder.leases.clear();
            }
        }
        (child_dec, proxy_clear)
    }

    /// Releases every active `AssetLease` held by entities or streaming cells in this `World`
    /// (called prior to dropping/replacing the world on `load_scene` or PIE stop).
    pub fn release_all_leases(&mut self, lifecycle: &mut AssetLifecycleManager) {
        self.release_file_leases(lifecycle);
        streaming::demand::release(&mut self.ecs, lifecycle);
        streaming::lod_cut::release_pending(&mut self.ecs, lifecycle);
        let entities: Vec<Entity> = self.ecs.query::<Entity>().iter(&self.ecs).collect();
        let mut opt = Some(lifecycle);
        self.release_entities_residency(&entities, &mut opt, false, None);
        if let Some(mgr) = opt
            && let Some(mut state) = self.ecs.get_resource_mut::<WorldStreamingState>()
        {
            for b in &mut state.cells {
                if let Some(lease) = b.cell_lease.take() {
                    mgr.release_lease(lease);
                }
            }
        }
    }

    /// Unmounts all entities belonging to `cell_id`, releases all held `AssetLease`s,
    /// cleans scoped source ID maps & view camera lists, and triggers `RenderStateDelta::RemoveEntity`.
    pub fn unmount_cell(
        &mut self,
        cell_id: CellId,
        lifecycle: Option<&mut AssetLifecycleManager>,
    ) -> Vec<Entity> {
        let mut work = UnmountWork::default();
        self.unmount_siblings(&[cell_id], lifecycle, &mut work);
        work.entities
    }

    /// Remove a sorted run of Cells belonging to one placement. Each live
    /// sibling list, camera list and gameplay membership query is visited once.
    fn unmount_siblings(
        &mut self,
        ids: &[CellId],
        mut lifecycle: Option<&mut AssetLifecycleManager>,
        work: &mut UnmountWork,
    ) {
        debug_assert!(ids.windows(2).all(|w| w[0] < w[1]));
        let entities = &mut work.entities;
        entities.clear();
        let mut placement = None;
        let mut indexed = true;
        let mut flat = true;
        for &cell_id in ids {
            if let Some(cell) = self.take_mounted_cell(cell_id) {
                flat &= entities.is_empty() || placement == cell.placement;
                placement = cell.placement;
                entities.reserve(cell.source_id_to_entity.len());
                for entity in cell.source_id_to_entity.into_values() {
                    if let Ok(member) = self.ecs.get_entity(entity)
                        && member
                            .get::<CellMembership>()
                            .is_some_and(|m| m.0 == cell_id)
                    {
                        if flat && let Some(owner) = placement {
                            flat = member.get::<ChildOf>().is_some_and(|p| p.parent() == owner);
                        }
                        entities.push(entity);
                    }
                }
            } else {
                indexed = false;
            }
        }
        let checked = if indexed {
            let file_count = entities.len();
            entities.extend(
                work.gameplay
                    .get_or_insert_with(|| self.ecs.query_filtered())
                    .iter(&self.ecs)
                    .filter(|(_, m)| ids.binary_search(&m.0).is_ok())
                    .map(|(e, _)| e),
            );
            file_count
        } else {
            // A failed commit has no ActiveCell yet. This also covers the
            // initial persistent file, which is created with the World.
            entities.clear();
            entities.extend(
                self.ecs
                    .query::<(Entity, &CellMembership)>()
                    .iter(&self.ecs)
                    .filter(|(_, m)| ids.binary_search(&m.0).is_ok())
                    .map(|(e, _)| e),
            );
            flat = true;
            0
        };
        self.protect_survivors(entities, |w, child| {
            w.ecs
                .get::<CellMembership>(child)
                .is_some_and(|m| ids.binary_search(&m.0).is_ok())
        });
        let persistent = ids.iter().any(|id| id.is_persistent());
        let reorder = placement.filter(|&owner| {
            flat && entities.len() > 1
                && entities[checked..].iter().all(|&e| {
                    self.ecs
                        .get::<ChildOf>(e)
                        .is_some_and(|p| p.parent() == owner)
                })
        });
        let entity_set = &mut work.leaving;
        if persistent
            || reorder.is_some()
            || self
                .views
                .iter()
                .any(|v| v.cameras.iter().any(|&c| c != v.main_camera))
        {
            entity_set.extend(entities.iter().copied());
        }
        if persistent {
            self.source_id_to_entity
                .retain(|_, e| !entity_set.contains(e));
        }
        for view in &mut self.views {
            view.cameras
                .retain(|c| *c == view.main_camera || !entity_set.contains(c));
        }
        // ChildOf removes from the back of an ordered list. Move the departing
        // roots to the tail once, retaining every surviving sibling in order.
        // Nested files and reparented entities use the usual cascading path.
        if let Some(owner) = reorder
            && let Some(mut children) = self.ecs.get_mut::<BevyChildren>(owner)
        {
            let mut keep = 0;
            for i in 0..children.len() {
                if !entity_set.contains(&children[i]) {
                    if i != keep {
                        children.swap(i, keep);
                    }
                    keep += 1;
                }
            }
            if children.len() - keep == entities.len() {
                for (out, &child) in entities.iter_mut().zip(children[keep..].iter().rev()) {
                    *out = child;
                }
            }
        }
        entity_set.clear();
        // Visit receipts in sibling order too, rather than walking the source
        // map's arbitrary order across all the component tables.
        let mut departed = streaming::demand::Departed::default();
        self.release_entities_residency(entities, &mut lifecycle, true, Some(&mut departed));
        departed.submit(&mut self.ecs);
        for &e in entities.iter() {
            // Cascading relationships may have already removed descendants.
            let _ = self.ecs.try_despawn(e);
        }
    }

    /// Despawn the owned subtree, releasing leases and source maps. Ordinary
    /// linked children follow the parent. Other Cells and independently edited
    /// branches retain their own lifetime. Returns the removed rows in preorder.
    pub fn despawn_entity_tree(
        &mut self,
        root: Entity,
        mut lifecycle: Option<&mut AssetLifecycleManager>,
    ) -> Vec<Entity> {
        if !self.ecs.contains_entity(root) {
            return Vec::new();
        }
        let cell = self.ecs.get::<CellMembership>(root);
        let collected: Vec<_> = hierarchy::subtree_if(&self.ecs, root, |e| {
            e == root
                || (self.detached_path(e).is_none()
                    && self
                        .ecs
                        .get::<CellMembership>(e)
                        .is_none_or(|id| Some(id) == cell))
        })
        .collect();
        let set: std::collections::HashSet<Entity> = collected.iter().copied().collect();
        self.protect_survivors(&collected, |_, e| set.contains(&e));
        self.release_entities_residency(&collected, &mut lifecycle, true, None);
        self.source_id_to_entity.retain(|_, e| !set.contains(e));
        self.forget_mounted_entities(&set);
        for view in &mut self.views {
            view.cameras
                .retain(|c| !set.contains(c) || *c == view.main_camera);
        }
        for &e in collected.iter().rev() {
            if self.ecs.contains_entity(e) {
                self.ecs.despawn(e);
            }
        }
        collected
    }

    /// Instantiates a Stage 1 `WorldManifest` and its persistent `Cell 0` into a new `World`.
    #[allow(clippy::too_many_arguments)]
    pub fn from_world_manifest(
        id: WorldId,
        manifest: impl Into<std::sync::Arc<WorldManifest>>,
        persistent_cell: &CellAsset,
        store: &AssetStore,
        width: u32,
        height: u32,
        target: TargetId,
        view_id: ViewId,
    ) -> Result<Self> {
        let manifest = manifest.into();
        manifest.validate()?;
        let root = store.map_cell(&manifest, manifest.persistent_cell)?;
        let persistent_cell = root
            .as_ref()
            .map_or(persistent_cell, |r| r.data.cell.as_ref());
        if root.is_none() {
            persistent_cell.validate()?;
        }
        ensure(
            persistent_cell.cell_id.is_persistent(),
            "world entry must reference Cell 0",
        )?;
        let mut world = Self::new(id);
        world.post_process = manifest.post_process;
        world.init_world_streaming(manifest);
        let (_, cameras, main_camera) = world.spawn_cell_records(
            FilePlacement {
                id: CellId::PERSISTENT,
                owner: None,
                local_offset: persistent_cell.local_offset,
                groups: None,
                decoded: root.as_ref(),
                models: &persistent_cell.models,
                skip: None,
            },
            &persistent_cell.entities,
            if root.is_some() {
                persistent_cell.prepare_mount(true)?
            } else {
                Vec::new()
            },
            store,
            target,
        )?;
        world.finish_manifest(cameras, main_camera, width, height, target, view_id)
    }

    fn finish_manifest(
        mut self,
        mut cameras: Vec<Entity>,
        main_camera: Option<Entity>,
        width: u32,
        height: u32,
        target: TargetId,
        view_id: ViewId,
    ) -> Result<Self> {
        let id = self.id;
        let world = &mut self;
        let main_cam = match main_camera {
            Some(c) => c,
            None => {
                let c = world
                    .ecs
                    .spawn((
                        Name("MainCamera".into()),
                        Pose::default(),
                        CellMembership(CellId::PERSISTENT),
                        Camera {
                            pose: CameraPose::default(),
                            pipeline: PipelineId(2),
                            target,
                            exposure: 1.0,
                        },
                    ))
                    .id();
                cameras.push(c);
                c
            }
        };
        world.views.push(GameView {
            id: view_id,
            world: id,
            viewport: Viewport {
                target,
                width: width.max(1),
                height: height.max(1),
            },
            cameras,
            main_camera: main_cam,
            orthographic_height: None,
        });
        // The file rows already have world transforms. Only synthesize missing
        // matrices for Cell controls and any automatic camera.
        let now = world.ecs.read_change_tick();
        hierarchy::propagate_transforms(&mut world.ecs, now);
        world.validate()?;
        world.initialize_activity();
        Ok(self)
    }

    fn initialize_activity(&mut self) {
        // The fallback streaming camera is available only after view creation.
        // Resolve its own gates before using it to activate authored domains.
        streaming::StreamingActivitySystem(&mut self.ecs);
        if self.streaming_state().is_some() {
            streaming::step_domains(self);
            streaming::StreamingActivitySystem(&mut self.ecs);
        }
    }

    /// Instantiates a cooked `SceneAsset` into this `World` using indirect `AssetHandle`s.
    pub fn from_scene_asset(
        id: WorldId,
        scene: &SceneAsset,
        store: &AssetStore,
        width: u32,
        height: u32,
        target: TargetId,
        view_id: ViewId,
    ) -> Result<Self> {
        scene.validate()?;
        let mut world = Self::new(id);
        world.post_process = scene.post_process;
        world.init_source_streaming(scene);
        if cfg!(target_os = "android") && world.post_process.enabled() {
            log::info!(
                "Post-processing bypassed on Android Vulkan: compatibility mode. Project settings retained."
            );
        }
        let (_, mut cameras, main_camera) = world.spawn_cell_records(
            FilePlacement {
                id: CellId::PERSISTENT,
                owner: None,
                local_offset: Transform::default(),
                groups: None,
                decoded: None,
                models: &scene.models,
                skip: None,
            },
            &scene.entities,
            Vec::new(),
            store,
            target,
        )?;

        let main_cam = match main_camera {
            Some(c) => c,
            None => {
                let c = world
                    .ecs
                    .spawn((
                        Name("MainCamera".into()),
                        Pose::default(),
                        CellMembership(CellId::PERSISTENT),
                        Camera {
                            pose: CameraPose::default(),
                            pipeline: PipelineId(2),
                            target,
                            exposure: 1.0,
                        },
                    ))
                    .id();
                cameras.push(c);
                c
            }
        };

        world.views.push(GameView {
            id: view_id,
            world: id,
            viewport: Viewport {
                target,
                width: width.max(1),
                height: height.max(1),
            },
            cameras,
            main_camera: main_cam,
            orthographic_height: None,
        });
        let now = world.ecs.read_change_tick();
        hierarchy::propagate_transforms(&mut world.ecs, now);
        world.validate()?;
        world.initialize_activity();
        Ok(world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        AnimationClipAsset, AnimatorData, RenderBundle, TrackProperty, TransformTrack,
    };
    use crate::fileloader::uid::AssetUid;
    use std::sync::Arc;

    #[test]
    fn entity_handles_reject_foreign_worlds_reloads_and_reused_slots() {
        let mut source = World::new(WorldId(1));
        let local = source.ecs.spawn_empty().id();
        let handle = source.entity_handle(local).unwrap();
        assert_eq!(source.resolve_entity(handle), Some(local));
        for id in [WorldId(2), WorldId(1)] {
            let mut other = World::new(id);
            assert_eq!(other.ecs.spawn_empty().id(), local);
            assert_eq!(other.resolve_entity(handle), None);
        }
        let slot = source.ecs.despawn_no_free(local).unwrap();
        let new = source.ecs.spawn_at(slot, ()).unwrap().id();
        assert_ne!(new, local);
        assert_eq!(source.entity_handle(local), None);
        assert_eq!(source.resolve_entity(handle), None);
    }

    #[test]
    fn reparent_between_stationary_roots_reaches_lod_in_the_same_tick() {
        use crate::application::{Application, WorldCommand};
        struct Reparent(Entity, Entity);
        impl WorldCommand for Reparent {
            type Reply = Result<()>;
            fn apply(self, app: &mut Application) -> Self::Reply {
                app.worlds
                    .get_mut(&WorldId(1))
                    .unwrap()
                    .set_parent(self.0, self.1)
            }
        }
        let mut app = Application::default();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        let mut spawn = |x| {
            ecs.spawn(Pose {
                translation: [x, 0., 0.],
                ..Default::default()
            })
            .id()
        };
        let (west, east, child, leaf) = (spawn(10.), spawn(50.), spawn(2.), spawn(3.));
        app.dispatch(Reparent(child, west)).unwrap();
        app.dispatch(Reparent(leaf, child)).unwrap();
        app.frame(0.).unwrap();
        let x = |app: &Application| {
            app.worlds[&WorldId(1)]
                .ecs
                .get::<WorldTransform>(leaf)
                .unwrap()
                .model
                .translation
                .x
        };
        assert_eq!(x(&app), 15.);
        app.dispatch(Reparent(child, east)).unwrap();
        app.frame(0.).unwrap();
        assert_eq!(x(&app), 55.);
    }

    #[test]
    fn pose_animation_changes_only_play_and_skips_identical_samples() {
        use crate::ecs::DetectChanges;
        use crate::gameplay::{PlayConfig, WORLD_PLAY};

        let mut app = crate::application::Application::default();
        let clip = AssetUid::deterministic("test", "pose");
        let track = |property, start, end| TransformTrack {
            node_index: None,
            interpolation: Default::default(),
            target_node: String::new(),
            property,
            times: vec![0., 1.],
            values: vec![start, end],
        };
        let rotation = glam::Quat::from_euler(glam::EulerRot::XYZEx, 0.4, -0.2, 0.6);
        app.assets.upsert_animation(
            clip,
            Arc::new(AnimationClipAsset {
                name: "pose".into(),
                duration: 1.,
                looping: true,
                tracks: vec![
                    track(TrackProperty::Scale, [1.; 4], [3., 5., 7., 1.]),
                    track(
                        TrackProperty::RotationQuat,
                        glam::Quat::IDENTITY.to_array(),
                        rotation.to_array(),
                    ),
                ],
            }),
        );
        let authored = Pose {
            translation: [1., 2., 3.],
            ..Default::default()
        };
        let mut row = Record::new(1);
        row.put(Name("Actor".into()));
        row.put(components::Hierarchy {
            parent: None,
            order: 0,
        });
        row.put(authored);
        row.put(AnimatorData {
            clip,
            speed: 1.,
            playing: true,
            looping: true,
        });
        let scene = SceneAsset {
            entities: vec![row],
            ..Default::default()
        };
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let config = PlayConfig {
            world_id: WORLD_PLAY,
            ..Default::default()
        };
        app.start_play_session(config, None, &scene, 640, 480)
            .unwrap();
        let edit = WorldId(1);
        let original = app.worlds[&edit].source_id_to_entity[&1];
        let actor = app.worlds[&WORLD_PLAY].source_id_to_entity[&1];
        let tick = |w: &World| {
            w.ecs
                .entity(actor)
                .get_ref::<Pose>()
                .unwrap()
                .last_changed()
        };
        let initial = tick(&app.worlds[&WORLD_PLAY]);
        app.simulate(0.5).unwrap();
        let play = &app.worlds[&WORLD_PLAY];
        let sampled = *play.ecs.get::<Pose>(actor).unwrap();
        assert_eq!(sampled.translation, authored.translation);
        assert_eq!(sampled.scale, [2., 3., 4.]);
        let expected = Mat4::from_scale_rotation_translation(
            Vec3::new(2., 3., 4.),
            glam::Quat::IDENTITY.slerp(rotation, 0.5),
            Vec3::from_array(authored.translation),
        );
        assert!(
            play.ecs
                .get::<WorldTransform>(actor)
                .unwrap()
                .matrix()
                .abs_diff_eq(expected, 1e-5)
        );
        let saved = Record::capture(&play.ecs, actor).unwrap();
        assert_eq!(saved.require::<Pose>().unwrap(), sampled);
        let changed = tick(play);
        assert_ne!(changed, initial);
        app.simulate(0.).unwrap();
        assert_eq!(tick(&app.worlds[&WORLD_PLAY]), changed);
        app.stop_play_session(Some(edit));
        assert_eq!(app.worlds[&edit].ecs.get::<Pose>(original), Some(&authored));
        assert_eq!(scene.entities[0].require::<Pose>().unwrap(), authored);
    }

    #[test]
    fn hierarchy_propagates_dirty_subtrees_and_animations_step_smoothly() {
        let store = AssetStore::default();
        let clip_uid = AssetUid::deterministic("test", "/assets/anim/move");
        store.upsert_animation(
            clip_uid,
            Arc::new(AnimationClipAsset {
                name: "slide".into(),
                duration: 2.0,
                looping: true,
                tracks: vec![TransformTrack {
                    node_index: None,
                    interpolation: Default::default(),
                    target_node: "Parent".into(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 2.0],
                    values: vec![[0.0, 0.0, 0.0, 0.0], [4.0, 0.0, 0.0, 0.0]],
                }],
            }),
        );
        let scene = SceneAsset {
            models: Default::default(),
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
            name: "HierarchyTest".into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Parent".into(),
                    transform: Pose::default(),
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: None,
                    animator: Some(AnimatorData {
                        clip: clip_uid,
                        speed: 1.0,
                        playing: true,
                        looping: true,
                    }),
                }
                .record(0),
                RenderBundle {
                    id: 2,
                    parent: Some(1),
                    name: "Child".into(),
                    transform: Pose {
                        translation: [0.0, 2.0, 0.0],
                        ..Default::default()
                    },
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(1),
            ],
        };
        let mut app = crate::application::Application::default();
        app.assets = store;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let world = app.worlds.get_mut(&WorldId(1)).unwrap();
        world.last_sync_tick = world.ecs.change_tick();
        world.ecs.clear_trackers();
        app.game(1.0).unwrap();
        let world = &app.worlds[&WorldId(1)];
        let child = world.source_id_to_entity[&2];
        let wt = world.ecs.get::<WorldTransform>(child).unwrap();
        let pos = wt.model.transform_point3(glam::Vec3::ZERO);
        assert!(
            (pos.x - 2.0).abs() < 1e-4 && (pos.y - 2.0).abs() < 1e-4,
            "{pos:?}"
        );
    }
}
