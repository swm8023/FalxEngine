use crate::ecs::{
    BevyChildren, ChildOf, Component, EcsWorld, EcsWorldExt, Entity, Schedule, Tick,
    WorldInstanceId, ecs_stage,
};
use crate::fileloader::{
    cooked::{
        AnimationClipAsset, IblAsset, LightData, Lightmap, LodMetric, MeshAsset, ReflectionProbe,
        ResolvedMaterialV2, SceneAsset, SectionAsset, SectionId, WorldManifest,
    },
    ecs_asset::Record,
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{
    CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::residency::{AssetLifecycleManager, AssetLoadMode};
use components::{DataLayersSpec, Hierarchy, LoadModeSpec, LodSpec, MeshRendererSpec};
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
pub use streaming::{
    ActiveCell, AuthoredVisibility, Cell, CellMembership, CellRuntime, CellStatus,
    DataLayerMembership, EntityAssetLeases, GroupResidencyState, GroupResidencyTable,
    LevelActivity, LevelStatus, LodCutNode, LodTierRef, MeshRenderFlags, PRIORITY_CRITICAL,
    PRIORITY_HIGH, PRIORITY_LOW, PRIORITY_NORMAL, SectionBoxRuntime, SectionBoxStatus,
    SectionMembership, StreamRequest, StreamingSource, StreamingStepOutput, WorldStreamingState,
    step_lod_residency_and_cut, step_section_boxes, step_world_streaming,
};

#[derive(Component, Debug, Clone, PartialEq, Eq)]
pub struct Name(pub String);

#[derive(Component, Debug, Clone, Copy, PartialEq)]
pub struct LocalTransform(pub Transform);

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

/// Global/view-level shader parameters uploaded to `@group(0) @binding(12) user_globals`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobalRenderParams {
    /// `(dir.x, dir.y, dir.z, strength)` wind vector for WPO foliage/cloth shaders.
    pub wind: [f32; 4],
    /// Up to 8 user-defined `vec4<f32>` global shader slots.
    pub custom: [[f32; 4]; 8],
}

impl Default for GlobalRenderParams {
    fn default() -> Self {
        Self {
            wind: [1.0, 0.0, 0.0, 0.0],
            custom: [[0.0; 4]; 8],
        }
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

    pub fn update(&mut self, store: &AssetStore, dt: f32) {
        animation::bind_clips(&mut self.ecs, store);
        ecs_stage!(
            self,
            "step_animations",
            animation::step_animations(&mut self.ecs, dt)
        );
        ecs_stage!(self, "Schedule::run", self.systems.run(&mut self.ecs));
        ecs_stage!(
            self,
            "propagate_transforms",
            hierarchy::propagate_transforms(&mut self.ecs, self.last_sync_tick)
        );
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
        let _ = self.ecs.get::<BevyChildren>(parent);
        self.ecs.try_insert_component(child, ChildOf(parent))?;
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
        row: &Record,
        world_pos: [f32; 3],
        local_offset: Transform,
    ) -> Result<Option<LodCutNode>> {
        let Some(lod) = row.read::<LodSpec>()? else {
            return Ok(None);
        };
        let mr = row.read::<MeshRendererSpec>()?;
        let render_flags = MeshRenderFlags::from_spec(mr.as_ref());

        let tiers: Vec<LodTierRef> = if !lod.levels.is_empty() {
            lod.levels
                .iter()
                .enumerate()
                .map(|(index, lvl)| {
                    let mesh = if lvl.mesh.is_nil() {
                        mr.as_ref()
                            .and_then(|r| r.mesh_for_lod(index))
                            .unwrap_or_default()
                    } else {
                        lvl.mesh
                    };
                    let positional = mr
                        .as_ref()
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
                mr.materials,
                lod.lod_range,
            )]
        } else {
            Vec::new()
        };

        // Non-mesh entities using `falx.lod` strictly for spatial `lod_range` bucketing
        // (e.g. local point lights, behaviors, or UI) do not attach a renderable `LodCutNode`.
        if tiers.is_empty() && lod.represents_group.is_none() && lod.parent_group.is_none() {
            return Ok(None);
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

        Ok(Some(LodCutNode {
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
        }))
    }

    fn spawn_section_records(
        &mut self,
        section_id: SectionId,
        local_offset: Transform,
        records: &[Record],
        store: &AssetStore,
        target: TargetId,
    ) -> Result<(Vec<Entity>, Vec<Entity>, Option<Entity>)> {
        let mut id_map = HashMap::with_capacity(records.len());
        let mut spawned = Vec::with_capacity(records.len());
        let mut cameras = Vec::new();
        let mut main_camera = None;

        for row in records {
            let e = crate::fileloader::cooked::RenderBundle::project(row)?;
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
            let lod_node = Self::build_lod_cut_node(row, local_transform.translation, local_offset)?;
            let initial_vis = if lod_node.is_some() { false } else { e.visible };

            let entity = self
                .ecs
                .spawn((
                    Name(e.name.clone()),
                    LocalTransform(local_transform),
                    Visibility(initial_vis),
                    AuthoredVisibility(e.visible),
                    SectionMembership(section_id),
                    load_mode,
                    DataLayerMembership {
                        layer_ids: data_layer_ids,
                    },
                    EntityAssetLeases::default(),
                ))
                .id();
            id_map.insert(e.id, entity);
            spawned.push(entity);
            self.section_source_id_to_entity
                .insert((section_id, e.id), entity);
            if section_id.is_persistent() {
                self.source_id_to_entity.insert(e.id, entity);
            }
            row.install(&mut self.ecs, entity)?;

            if let Some(node) = lod_node {
                self.ecs.try_insert_component(entity, node)?;
            } else if let Some(mr) = &e.mesh_renderer {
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
                self.ecs.try_insert_component(
                    entity,
                    Camera {
                        pose: cam.pose,
                        pipeline: PipelineId(2),
                        target,
                        exposure: cam.exposure,
                    },
                )?;
                cameras.push(entity);
                if cam.is_main || main_camera.is_none() {
                    main_camera = Some(entity);
                }
            }
        }

        for row in records {
            if let Some(parent_id) = row.require::<Hierarchy>()?.parent {
                let child = id_map[&row.id];
                let parent = id_map[&parent_id];
                self.set_parent(child, parent)?;
            }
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
        let entities: Vec<Entity> = self
            .ecs
            .query::<(Entity, &SectionMembership)>()
            .iter(&self.ecs)
            .filter(|(_, m)| m.0 == section_id)
            .map(|(e, _)| e)
            .collect();

        self.forget_cell(section_id);
        for &e in &entities {
            if self.ecs.get::<components::LevelSpec>(e).is_some() {
                self.forget_placement(e, lifecycle.as_deref_mut());
            }
            self.release_entity_residency(e, &mut lifecycle);
        }
        self.section_source_id_to_entity
            .retain(|(sid, _), _| *sid != section_id);
        if section_id.is_persistent() {
            let set: std::collections::HashSet<Entity> = entities.iter().copied().collect();
            self.source_id_to_entity.retain(|_, e| !set.contains(e));
        }
        let entity_set: std::collections::HashSet<Entity> = entities.iter().copied().collect();
        for view in &mut self.views {
            view.cameras.retain(|c| !entity_set.contains(c) || *c == view.main_camera);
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
            view.cameras.retain(|c| !set.contains(c) || *c == view.main_camera);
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
        let mut world =
            World::from_scene_asset(WorldId(1), &scene, &store, 640, 480, TargetId(1), ViewId(1))
                .unwrap();
        world.last_sync_tick = world.ecs.change_tick();
        world.ecs.clear_trackers();
        world.update(&store, 1.0);
        let child = world.source_id_to_entity[&2];
        let wt = world.ecs.get::<WorldTransform>(child).unwrap();
        let pos = wt.model.transform_point3(glam::Vec3::ZERO);
        assert!(
            (pos.x - 2.0).abs() < 1e-4 && (pos.y - 2.0).abs() < 1e-4,
            "{pos:?}"
        );
    }
}
