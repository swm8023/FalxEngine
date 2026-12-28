use crate::ecs::{
    BevyChildren, ChildOf, Component, EcsWorld, EcsWorldExt, Entity, Schedule, Tick,
    WorldInstanceId,
};
use crate::fileloader::{
    cooked::{
        AnimationClipAsset, IblAsset, LightData, Lightmap, LodMetric, MeshAsset, PreparedRecord,
        ReflectionProbe, ResolvedMaterialV2, SceneAsset, SectionAsset, SectionId, WorldManifest,
    },
    ecs_asset::{FalxComponent, PersistentId, Record},
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{
    CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::residency::{AssetLifecycleManager, AssetLoadMode};
use components::{
    CameraSpec, DataLayersSpec, DisplayName, LoadModeSpec, LodSpec, MeshRendererSpec, Pose, Visible,
};
use smallvec::SmallVec;
use std::collections::HashMap;

pub mod animation;
pub mod assets;
#[path = "components/components.rs"]
pub mod components;
pub mod hierarchy;
#[path = "streaming/streaming.rs"]
pub mod streaming;

pub use crate::render::material::{DynamicMaterial, ParamHandle};
pub use assets::{AssetHandle, AssetStore};
pub use components::BakedLightOccluder;
pub use streaming::{
    ActiveCell, AuthoredVisibility, Cell, CellMembership, CellRuntime, CellStatus,
    DataLayerMembership, EntityAssetLeases, GroupResidencyState, GroupResidencyTable,
    LevelActivity, LevelStatus, LodCutNode, LodTierRef, MeshRenderFlags, PRIORITY_CRITICAL,
    PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL, SectionBoxRuntime, SectionBoxStatus,
    SectionMembership, StreamRequest, StreamingSource, StreamingStepOutput, WorldStreamingState,
    step_lod_residency_and_cut, step_section_boxes,
};

#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct Name(pub String);

#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct LocalTransform(pub Transform);

/// File-created entities are indexed by ActiveCell. Gameplay may also attach
/// CellMembership to its own entities, which have no source record.
#[derive(Component)]
struct FileEntity;

#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct WorldTransform {
    pub model: Mat4,
    pub normal_to_world: Mat4,
}

impl Default for WorldTransform {
    fn default() -> Self {
        Self {
            model: Mat4::IDENTITY,
            normal_to_world: Mat4::IDENTITY,
        }
    }
}

pub use crate::ecs::{BevyChildren as Children, ChildOf as Parent};

#[derive(Component, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Visibility(pub bool);

#[derive(Component, Debug, Clone, PartialEq)]
pub struct MeshRenderer {
    pub mesh: AssetHandle<MeshAsset>,
    pub materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    pub reflection_plane: Option<[f32; 4]>,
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
        if value.is_finite() { value.clamp(0., 1.) } else { 0. }
    }
}

#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct Light(pub LightData);

#[derive(Component, Debug, Clone, Copy, PartialEq)]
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

#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct TransformAnimator {
    pub clip: AssetHandle<AnimationClipAsset>,
    pub time: f32,
    pub speed: f32,
    pub playing: bool,
    pub looping: bool,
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
    #[cfg(feature = "ecs-monitor")]
    pub(crate) monitor: Option<Box<crate::ecs::monitor::Capture>>,
    pub views: Vec<GameView>,
    pub last_sync_tick: Tick,
    pub needs_full_sync: bool,
    pub source_id_to_entity: HashMap<u32, Entity>,
    pub section_source_id_to_entity: HashMap<(SectionId, u32), Entity>,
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
            #[cfg(feature = "ecs-monitor")]
            monitor: None,
            views: Vec::new(),
            last_sync_tick: Tick::new(0),
            needs_full_sync: true,
            source_id_to_entity: HashMap::new(),
            section_source_id_to_entity: HashMap::new(),
        }
    }

    pub fn entity_for_source_id(&self, section: SectionId, id: u32) -> Option<Entity> {
        self.section_source_id_to_entity
            .get(&(section, id))
            .copied()
            .or_else(|| {
                if section.is_persistent() {
                    self.source_id_to_entity.get(&id).copied()
                } else {
                    None
                }
            })
    }

    pub fn init_world_streaming(&mut self, manifest: WorldManifest) {
        if !manifest.world_uid.is_nil() {
            self.set_root_scene_uid(manifest.world_uid);
        }
        let state = WorldStreamingState::from_manifest(manifest.clone());
        let active_layers = state.active_data_layers.clone();
        let table = GroupResidencyTable::from_manifest(&manifest, &active_layers);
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
            let mut seen = std::collections::HashSet::new();
            for e in &v.cameras {
                ensure(seen.insert(*e), "duplicate Camera in GameView")?;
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
        ensure(
            child != parent && self.ecs.contains_entity(child) && self.ecs.contains_entity(parent),
            "invalid hierarchy parent link",
        )?;
        // Prevent cycles when reparenting.
        let mut cursor = Some(parent);
        while let Some(ancestor) = cursor {
            ensure(ancestor != child, "hierarchy parent cycle")?;
            cursor = self.ecs.get::<ChildOf>(ancestor).map(|c| c.parent());
        }
        if self
            .ecs
            .get::<ChildOf>(child)
            .is_some_and(|p| p.parent() == parent)
        {
            return Ok(());
        }
        self.ecs.try_insert_component(child, ChildOf(parent))?;
        // Reparenting changes the world pose even if both transforms are clean.
        if self.ecs.get::<WorldTransform>(child).is_some()
            && let Some(mut local) = self.ecs.get_mut::<LocalTransform>(child)
        {
            use crate::ecs::DetectChangesMut;
            local.set_changed();
        }
        Ok(())
    }

    fn compose_section_offset(offset: Transform, local: Transform) -> Transform {
        if offset == Transform::default() {
            return local;
        }
        Transform {
            translation: offset.point(local.translation),
            rotation: [
                offset.rotation[0] + local.rotation[0],
                offset.rotation[1] + local.rotation[1],
                offset.rotation[2] + local.rotation[2],
            ],
            scale: [
                offset.scale[0] * local.scale[0],
                offset.scale[1] * local.scale[1],
                offset.scale[2] * local.scale[2],
            ],
        }
    }

    fn build_lod_tier_ref(
        metric: LodMetric,
        hysteresis_ratio: f32,
        preload_margin_ratio: f32,
        mesh: crate::fileloader::uid::AssetUid,
        materials: Vec<Option<crate::fileloader::uid::AssetUid>>,
        threshold: f32,
    ) -> LodTierRef {
        let (exit_threshold, preload_margin) = match metric {
            LodMetric::Distance => {
                let exit = threshold * (1.0 + hysteresis_ratio);
                let raw_margin = threshold * preload_margin_ratio;
                let margin = if preload_margin_ratio > 0.0 {
                    raw_margin.max(10.0).min(threshold * 0.5)
                } else {
                    0.0
                };
                (exit, margin)
            }
            LodMetric::ScreenSize => {
                let exit = (threshold * (1.0 - hysteresis_ratio)).max(0.0);
                let margin = threshold * preload_margin_ratio;
                (exit, margin)
            }
        };
        LodTierRef {
            mesh,
            materials,
            enter_threshold: threshold,
            exit_threshold,
            preload_margin,
        }
    }

    fn build_lod_cut_node(
        lod: Option<&LodSpec>,
        mr: Option<&MeshRendererSpec>,
        world_pos: [f32; 3],
        local_offset: Transform,
    ) -> Option<LodCutNode> {
        let lod = lod?;
        let render_flags = MeshRenderFlags::from_spec(mr);

        let tiers: Vec<LodTierRef> = if !lod.levels.is_empty() {
            lod.levels
                .iter()
                .enumerate()
                .map(|(index, lvl)| {
                    let mesh = if lvl.mesh.is_nil() {
                        mr.and_then(|r| r.mesh_for_lod(index)).unwrap_or_default()
                    } else {
                        lvl.mesh
                    };
                    let positional = mr
                        .filter(|_| lvl.mesh.is_nil() && lvl.materials.is_empty())
                        .map_or_else(
                            || lvl.materials.clone(),
                            |r| r.materials_for_lod(index).to_vec(),
                        );
                    Self::build_lod_tier_ref(
                        lod.metric,
                        lod.hysteresis_ratio,
                        lod.preload_margin_ratio,
                        mesh,
                        positional,
                        lvl.threshold,
                    )
                })
                .collect()
        } else if let Some(mr) = mr {
            vec![Self::build_lod_tier_ref(
                lod.metric,
                lod.hysteresis_ratio,
                lod.preload_margin_ratio,
                mr.mesh,
                mr.materials.clone(),
                lod.lod_range,
            )]
        } else {
            Vec::new()
        };

        // Non-mesh entities using `falx.lod` strictly for spatial `lod_range` bucketing
        // (e.g. local point lights, behaviors, or UI) do not attach a renderable `LodCutNode`.
        if tiers.is_empty() && lod.represents_group.is_none() && lod.parent_group.is_none() {
            return None;
        }

        let (own_center, own_radius, use_live_transform) = match lod.bounds_override {
            Some((center, radius)) => (Vec3::from_array(local_offset.point(center)), radius, false),
            None => (Vec3::from_array(world_pos), 1.0, true),
        };
        let entry_lod = if tiers.is_empty() {
            0
        } else {
            lod.entry_lod.min((tiers.len() - 1) as u8)
        };

        Some(LodCutNode {
            metric: lod.metric,
            own_center,
            own_radius,
            use_live_transform,
            max_range: lod.lod_range,
            represents_group: lod.represents_group,
            parent_group_id: lod.parent_group,
            entry_lod,
            tiers,
            render_flags,
            target_lod: None,
            active_lod: None,
            leased_lods: SmallVec::new(),
            reported_ready_as_child: false,
            reported_ready_as_proxy: false,
        })
    }

    fn spawn_section_records(
        &mut self,
        section_id: SectionId,
        local_offset: Transform,
        records: &[Record],
        prepared: Vec<PreparedRecord>,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<(Vec<Entity>, Vec<Entity>, Option<Entity>)> {
        let mut prepared = prepared.into_iter();
        let mut parents = Vec::new();
        let mut spawned = Vec::with_capacity(records.len());
        let mut cameras = Vec::new();
        let mut main_camera = None;

        for row in records {
            let PreparedRecord {
                render: e,
                hierarchy,
                lod,
            } = match prepared.next() {
                Some(record) => record,
                None => PreparedRecord::project(row)?,
            };
            let local_transform = if e.parent.is_none() {
                Self::compose_section_offset(local_offset, e.transform)
            } else {
                e.transform
            };
            let load_mode = row
                .read::<LoadModeSpec>()?
                .map_or(AssetLoadMode::Auto, |m| m.mode);
            let data_layer_ids = row
                .read::<DataLayersSpec>()?
                .map(|dl| {
                    self.ecs
                        .get_resource::<WorldStreamingState>()
                        .map_or_else(Vec::new, |s| s.resolve_data_layer_ids(&dl.layers))
                })
                .unwrap_or_default();
            let lod_node = Self::build_lod_cut_node(
                lod.as_ref(),
                e.mesh_renderer.as_ref(),
                local_transform.translation,
                local_offset,
            );
            let initial_vis = if lod_node.is_some() { false } else { e.visible };

            let base = (
                Name(e.name.clone()),
                LocalTransform(local_transform),
                Visibility(initial_vis),
                AuthoredVisibility(e.visible),
                SectionMembership(section_id),
                FileEntity,
                load_mode,
                DataLayerMembership {
                    layer_ids: data_layer_ids,
                },
                EntityAssetLeases::default(),
                PersistentId(e.id),
                DisplayName { value: e.name },
                hierarchy,
                Pose {
                    translation: e.transform.translation,
                    rotation: e.transform.rotation,
                    scale: e.transform.scale,
                },
            );
            let entity = if row.components.contains_key(Visible::KEY) {
                self.ecs.spawn((base, Visible { value: e.visible })).id()
            } else {
                self.ecs.spawn(base).id()
            };
            if let Some(parent) = e.parent {
                parents.push((entity, parent));
            }
            spawned.push(entity);
            self.section_source_id_to_entity
                .insert((section_id, e.id), entity);
            if section_id.is_persistent() {
                self.source_id_to_entity.insert(e.id, entity);
            }
            for (key, value) in &row.components {
                if !PreparedRecord::projected(key) {
                    (components::registry().get(key)?.insert)(&mut self.ecs, entity, value)?;
                }
            }

            if lod_node.is_none()
                && let Some(mr) = &e.mesh_renderer
            {
                let mesh = store.mesh_handle(mr.mesh);
                let materials = mr
                    .materials
                    .iter()
                    .map(|opt| opt.map(|uid| store.material_handle(uid)))
                    .collect();
                self.ecs.try_insert_component(
                    entity,
                    MeshRenderer {
                        mesh,
                        materials,
                        cast_shadow: mr.cast_shadow,
                        receive_shadow: mr.receive_shadow,
                        lightmap: mr.lightmap,
                        reflection_plane: mr.reflection_plane,
                        render_layer_mask: mr.render_layer_mask,
                    },
                )?;
            }
            match (e.mesh_renderer, lod, lod_node) {
                (Some(mr), Some(lod), Some(node)) => {
                    self.ecs.try_insert_component(entity, (mr, lod, node))?
                }
                (mr, lod, node) => {
                    if let Some(mr) = mr {
                        self.ecs.try_insert_component(entity, mr)?;
                    }
                    if let Some(lod) = lod {
                        self.ecs.try_insert_component(entity, lod)?;
                    }
                    if let Some(node) = node {
                        self.ecs.try_insert_component(entity, node)?;
                    }
                }
            }
            if let Some(light) = e.light {
                self.ecs
                    .try_insert_component(entity, (light, Light(light)))?;
            }
            if let Some(env) = e.environment {
                self.ecs.try_insert_component(
                    entity,
                    (
                        env,
                        Environment {
                            ibl: env.ibl.map(|uid| store.ibl_handle(uid)),
                            skybox_intensity: env.skybox_intensity,
                            ibl_intensity: env.ibl_intensity,
                            ambient_color: env.ambient_color,
                            ambient_intensity: env.ambient_intensity,
                            probe: env.probe,
                        },
                    ),
                )?;
            }
            if let Some(anim) = e.animator {
                self.ecs.try_insert_component(
                    entity,
                    (
                        anim,
                        TransformAnimator {
                            clip: store.animation_handle(anim.clip),
                            time: 0.0,
                            speed: anim.speed,
                            playing: anim.playing,
                            looping: anim.looping,
                        },
                    ),
                )?;
            }
            if let Some(cam) = e.camera {
                self.ecs.try_insert_component(
                    entity,
                    (
                        CameraSpec::from(cam),
                        Camera {
                            pose: cam.pose,
                            pipeline: PipelineId(2),
                            target,
                            exposure: cam.exposure,
                        },
                    ),
                )?;
                cameras.push(entity);
                if cam.is_main || main_camera.is_none() {
                    main_camera = Some(entity);
                }
            }
        }

        for (child, parent_id) in parents {
            let parent = self.section_source_id_to_entity[&(section_id, parent_id)];
            self.set_parent(child, parent)?;
        }

        streaming::source::install_domains(self, &spawned);
        Ok((spawned, cameras, main_camera))
    }

    fn release_entity_residency(
        &mut self,
        entity: Entity,
        lifecycle: &mut Option<&mut AssetLifecycleManager>,
    ) {
        let mut child_dec = None;
        let mut proxy_clear = None;
        if let Some(mut node) = self.ecs.get_mut::<LodCutNode>(entity) {
            if let Some(mgr) = lifecycle.as_deref_mut() {
                for (_, leases) in node.leased_lods.drain(..) {
                    for lease in leases {
                        mgr.release_lease(lease);
                    }
                }
            } else {
                node.leased_lods.clear();
            }
            if node.reported_ready_as_child {
                node.reported_ready_as_child = false;
                child_dec = node.parent_group_id;
            }
            if node.reported_ready_as_proxy {
                node.reported_ready_as_proxy = false;
                proxy_clear = node.represents_group;
            }
        }
        if let Some(mut holder) = self.ecs.get_mut::<EntityAssetLeases>(entity) {
            if let Some(mgr) = lifecycle.as_deref_mut() {
                for lease in holder.leases.drain(..) {
                    mgr.release_lease(lease);
                }
            } else {
                holder.leases.clear();
            }
        }
        if let Some(mut table) = self.ecs.get_resource_mut::<GroupResidencyTable>() {
            if let Some(gid) = child_dec
                && let Some(g) = table.get_mut(gid)
            {
                g.ready_children = g.ready_children.saturating_sub(1);
            }
            if let Some(gid) = proxy_clear
                && let Some(g) = table.get_mut(gid)
            {
                g.self_ready = false;
            }
        }
    }

    /// Releases every active `AssetLease` held by entities or streaming boxes in this `World`
    /// (called prior to dropping/replacing the world on `load_scene` or PIE stop).
    pub fn release_all_leases(&mut self, lifecycle: &mut AssetLifecycleManager) {
        self.release_file_leases(lifecycle);
        streaming::demand::release(&mut self.ecs, lifecycle);
        let entities: Vec<Entity> = self.ecs.query::<Entity>().iter(&self.ecs).collect();
        let mut opt = Some(lifecycle);
        for entity in entities {
            self.release_entity_residency(entity, &mut opt);
        }
        if let Some(mgr) = opt
            && let Some(mut state) = self.ecs.get_resource_mut::<WorldStreamingState>()
        {
            for b in &mut state.boxes {
                if let Some(lease) = b.section_lease.take() {
                    mgr.release_lease(lease);
                }
            }
        }
    }

    /// Incrementally mounts a Stage 2 `SectionAsset` into this persistent `World` with ZERO
    /// eager heavy Mesh/Texture fetches.
    pub fn mount_section(
        &mut self,
        section: &SectionAsset,
        store: &AssetStore,
        target: TargetId,
    ) -> Result<Vec<Entity>> {
        self.mount_cell(section, store, target)
    }

    /// Unmounts all entities belonging to `section_id`, releases all held `AssetLease`s,
    /// cleans scoped source ID maps & view camera lists, and triggers `RenderStateDelta::RemoveEntity`.
    pub fn unmount_section(
        &mut self,
        section_id: SectionId,
        mut lifecycle: Option<&mut AssetLifecycleManager>,
    ) -> Vec<Entity> {
        let mut entities = Vec::new();
        if let Some(cell) = self.take_mounted_cell(section_id) {
            entities.reserve(cell.source_id_to_entity.len());
            for (source, entity) in cell.source_id_to_entity {
                self.section_source_id_to_entity
                    .remove(&(section_id, source));
                if self
                    .ecs
                    .get::<SectionMembership>(entity)
                    .is_some_and(|m| m.0 == section_id)
                {
                    entities.push(entity);
                }
            }
            entities.extend(
                self.ecs
                    .query_filtered::<(Entity, &SectionMembership), crate::ecs::Without<FileEntity>>()
                    .iter(&self.ecs)
                    .filter(|(_, m)| m.0 == section_id)
                    .map(|(e, _)| e),
            );
        } else {
            // A failed commit has no ActiveCell yet. This also covers the
            // initial persistent file, which is created with the World.
            entities.extend(
                self.ecs
                    .query::<(Entity, &SectionMembership)>()
                    .iter(&self.ecs)
                    .filter(|(_, m)| m.0 == section_id)
                    .map(|(e, _)| e),
            );
            self.section_source_id_to_entity
                .retain(|(sid, _), _| *sid != section_id);
        }
        for &e in &entities {
            if self.ecs.get::<components::LevelSpec>(e).is_some() {
                self.forget_placement(e, lifecycle.as_deref_mut());
            }
            self.release_entity_residency(e, &mut lifecycle);
        }
        let entity_set: std::collections::HashSet<Entity> = entities.iter().copied().collect();
        if section_id.is_persistent() {
            self.source_id_to_entity
                .retain(|_, e| !entity_set.contains(e));
        }
        for view in &mut self.views {
            view.cameras
                .retain(|c| !entity_set.contains(c) || *c == view.main_camera);
        }
        for &e in &entities {
            if self.ecs.contains_entity(e) {
                self.ecs.despawn(e);
            }
        }
        entities
    }

    /// Deterministically despawns `root` and its entire descendant hierarchy, releasing leases
    /// and cleaning all source maps and camera tables.
    pub fn despawn_entity_tree(
        &mut self,
        root: Entity,
        mut lifecycle: Option<&mut AssetLifecycleManager>,
    ) -> Vec<Entity> {
        if !self.ecs.contains_entity(root) {
            return Vec::new();
        }
        let mut stack = vec![root];
        let mut collected = Vec::new();
        while let Some(e) = stack.pop() {
            collected.push(e);
            if let Some(children) = self.ecs.get::<BevyChildren>(e) {
                for &child in children.iter() {
                    stack.push(child);
                }
            }
        }
        for &e in &collected {
            if self.ecs.get::<components::LevelSpec>(e).is_some() {
                self.forget_placement(e, lifecycle.as_deref_mut());
            }
            self.release_entity_residency(e, &mut lifecycle);
        }
        let set: std::collections::HashSet<Entity> = collected.iter().copied().collect();
        self.source_id_to_entity.retain(|_, e| !set.contains(e));
        self.section_source_id_to_entity
            .retain(|_, e| !set.contains(e));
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

    /// Instantiates a Stage 1 `WorldManifest` and its persistent `Section 0` into a new `World`.
    #[allow(clippy::too_many_arguments)]
    pub fn from_world_manifest(
        id: WorldId,
        manifest: WorldManifest,
        persistent_section: &SectionAsset,
        store: &AssetStore,
        width: u32,
        height: u32,
        target: TargetId,
        view_id: ViewId,
    ) -> Result<Self> {
        manifest.validate()?;
        persistent_section.validate()?;
        ensure(
            persistent_section.section_id.is_persistent(),
            "world entry must reference Cell 0",
        )?;
        let mut world = Self::new(id);
        world.post_process = manifest.post_process;
        world.init_world_streaming(manifest);
        let (_, mut cameras, main_camera) = world.spawn_section_records(
            SectionId::PERSISTENT,
            persistent_section.local_offset,
            &persistent_section.entities,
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
                        LocalTransform(Transform::default()),
                        SectionMembership(SectionId::PERSISTENT),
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
        hierarchy::propagate_transforms(&mut world.ecs, Tick::new(0));
        world.validate()?;
        Ok(world)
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
        let (_, mut cameras, main_camera) = world.spawn_section_records(
            SectionId::PERSISTENT,
            Transform::default(),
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
                        LocalTransform(Transform::default()),
                        SectionMembership(SectionId::PERSISTENT),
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
        hierarchy::propagate_transforms(&mut world.ecs, Tick::new(0));
        world.validate()?;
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
            ecs.spawn(LocalTransform(Transform {
                translation: [x, 0., 0.],
                ..Default::default()
            }))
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
                .w_axis
                .x
        };
        assert_eq!(x(&app), 15.);
        app.dispatch(Reparent(child, east)).unwrap();
        app.frame(0.).unwrap();
        assert_eq!(x(&app), 55.);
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
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
            name: "HierarchyTest".into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Parent".into(),
                    transform: Transform::default(),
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
                    transform: Transform {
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
