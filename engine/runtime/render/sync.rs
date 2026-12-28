use crate::ecs::{
    Added, Changed, Component, DetectChanges, EcsWorld, EcsWorldExt, Entity, Or, Ref, Resource,
    With, query::QueryState,
};
use crate::fileloader::cooked::{
    DEFAULT_RENDER_LAYER_MASK, IblAsset, LightData, Lightmap, MeshAsset, ReflectionProbe,
    ResolvedMaterialV2,
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, WorldId, ensure};
use crate::scene::streaming::{
    DataLayerMembership, LevelActivity, LodCutNode, SourceActivity, WorldStreamingState,
    demand::active, lod_cut::MeshBinding,
};
use crate::scene::{
    AssetHandle, AssetStore, CompactMeshRenderer, Environment, GlobalRenderParams, Light,
    MeshExtras, MeshRenderer, RenderCustomData, Visibility, World, WorldTransform,
};
use std::collections::{HashMap, HashSet};

/// Bucket 1: WorldTransform matrix delta (most frequent: animations, gizmos, camera/parent motion).
#[derive(Clone, Copy, Debug)]
pub struct TransformDelta {
    pub entity: Entity,
    pub model: Mat4,
    pub normal_to_world: Mat4,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshProxyDesc {
    pub skin: Option<super::skinning::SkinPose>,
    pub mesh: AssetHandle<MeshAsset>,
    pub materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    pub visible: bool,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    pub reflection_plane: Option<[f32; 4]>,
    pub render_layer_mask: u32,
    pub custom_data: [[f32; 4]; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnvironmentProxyDesc {
    pub ibl: Option<AssetHandle<IblAsset>>,
    pub skybox_intensity: f32,
    pub ibl_intensity: f32,
    pub ambient_color: [f32; 3],
    pub ambient_intensity: f32,
    pub probe: Option<ReflectionProbe>,
}

impl Default for EnvironmentProxyDesc {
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

/// Bucket 2: Coarse-grained RenderState delta covering all entity rendering options & lifecycle.
/// Note: Asset content updates happen orthogonally inside `AssetStore` / `GpuResourceCache` via
/// indirect handles and NEVER flow through `SceneDelta`.
#[derive(Clone, Debug)]
pub enum RenderStateDelta {
    UpsertMesh(Entity, MeshProxyDesc),
    RemoveMesh(Entity),
    UpsertLight(Entity, LightData),
    RemoveLight(Entity),
    UpsertEnvironment(Entity, EnvironmentProxyDesc),
    RemoveEnvironment(Entity),
    RemoveEntity(Entity),
}

#[derive(Clone)]
pub struct SceneDelta {
    pub world: WorldId,
    pub view_layers: crate::scene::streaming::lod_cut::RenderViewLayers,
    pub reset: bool,
    pub assets: AssetStore,
    pub global_params: GlobalRenderParams,
    pub baked_light_occlusion: super::BakedLightOcclusion,
    pub transforms: Vec<TransformDelta>,
    pub render_states: Vec<RenderStateDelta>,
}

#[derive(Clone, Copy, Debug)]
pub struct RenderCamera {
    pub orthographic_height: Option<f32>,
    pub post_process: super::PostProcessSettings,
    pub view_key: u64,
    pub dt: f32,
    pub pose: CameraPose,
    pub pipeline: PipelineId,
    pub target: TargetId,
    pub exposure: f32,
}

type Renderers = Or<(With<MeshRenderer>, With<CompactMeshRenderer>)>;
type MeshChanges = (
    Renderers,
    Or<(
        Changed<MeshRenderer>,
        Changed<CompactMeshRenderer>,
        Changed<MeshExtras>,
        Changed<Visibility>,
        Changed<MeshBinding>,
        Changed<super::skinning::SkinPose>,
        Changed<RenderCustomData>,
        Added<LodCutNode>,
    )>,
);

type GateChanges = Or<(
    Changed<LevelActivity>,
    Changed<SourceActivity>,
    Changed<DataLayerMembership>,
)>;

/// Keep the query state and entity scratch space with this ECS World. The
/// outgoing delta owns only the changes consumed by the renderer this frame.
#[derive(Resource, Default)]
struct ExtractionCache(Option<Box<ExtractionQueries>>);

struct ExtractionQueries {
    transforms: QueryState<(Entity, Ref<'static, WorldTransform>)>,
    meshes: QueryState<Entity, Renderers>,
    mesh_changes: QueryState<Entity, MeshChanges>,
    gates: QueryState<Entity, GateChanges>,
    layered: QueryState<(Entity, &'static DataLayerMembership)>,
    lights: QueryState<(Entity, Ref<'static, Light>)>,
    environments: QueryState<(Entity, Ref<'static, Environment>)>,
    layers: Option<HashSet<u16>>,
    dirty_gates: Vec<Entity>,
    dirty_meshes: Vec<Entity>,
    removed: Vec<Entity>,
}

impl ExtractionQueries {
    fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            transforms: ecs.query(),
            meshes: ecs.query_filtered(),
            mesh_changes: ecs.query_filtered(),
            gates: ecs.query_filtered(),
            layered: ecs.query(),
            lights: ecs.query(),
            environments: ecs.query(),
            layers: None,
            dirty_gates: Vec::new(),
            dirty_meshes: Vec::new(),
            removed: Vec::new(),
        }
    }

    fn update_layers(&mut self, ecs: &EcsWorld, reset: bool) {
        let layers = ecs
            .get_resource::<WorldStreamingState>()
            .map(|s| &s.active_data_layers);
        if self.layers.as_ref() == layers {
            return;
        }
        if !reset {
            let matches = |active: Option<&HashSet<u16>>, m: &DataLayerMembership| {
                m.layer_ids.is_empty()
                    || active.is_none_or(|set| m.layer_ids.iter().any(|id| set.contains(id)))
            };
            for (e, m) in self.layered.iter(ecs) {
                if matches(self.layers.as_ref(), m) != matches(layers, m) {
                    self.dirty_gates.push(e);
                }
            }
        }
        if let Some(layers) = layers {
            self.layers
                .get_or_insert_with(Default::default)
                .clone_from(layers);
        } else {
            self.layers = None;
        }
    }

    fn collect_changes(&mut self, ecs: &EcsWorld, out: &mut Vec<RenderStateDelta>) {
        // A Cell despawn removes all components together. Only live entities
        // need individual component deltas, and recycled slots carry a new
        // generation in their Entity handle.
        fn removed_component<T: Component>(
            ecs: &EcsWorld,
            removed: &mut Vec<Entity>,
            out: &mut Vec<RenderStateDelta>,
            delta: fn(Entity) -> RenderStateDelta,
        ) {
            for e in ecs.removed::<T>() {
                if !ecs.contains_entity(e) {
                    removed.push(e);
                } else if ecs.get::<T>(e).is_none() {
                    out.push(delta(e));
                }
            }
        }
        let removed = &mut self.removed;
        removed.clear();
        for e in ecs.removed::<WorldTransform>() {
            if ecs.get::<WorldTransform>(e).is_none() {
                removed.push(e);
            }
        }
        removed_component::<CompactMeshRenderer>(ecs, removed, out, RenderStateDelta::RemoveMesh);
        removed_component::<MeshRenderer>(ecs, removed, out, RenderStateDelta::RemoveMesh);
        removed_component::<Light>(ecs, removed, out, RenderStateDelta::RemoveLight);
        removed_component::<Environment>(ecs, removed, out, RenderStateDelta::RemoveEnvironment);
        removed.sort_unstable();
        removed.dedup();

        let live = |&entity: &Entity| ecs.contains_entity(entity);
        let gates = &mut self.dirty_gates;
        gates.extend(self.gates.iter(ecs));
        gates.extend(ecs.removed::<LevelActivity>().filter(live));
        gates.extend(ecs.removed::<SourceActivity>().filter(live));
        gates.extend(ecs.removed::<DataLayerMembership>().filter(live));
        gates.sort_unstable();
        gates.dedup();

        let meshes = &mut self.dirty_meshes;
        meshes.extend(self.mesh_changes.iter(ecs));
        meshes.extend(ecs.removed::<super::skinning::SkinPose>().filter(live));
        meshes.extend(ecs.removed::<MeshExtras>().filter(live));
        meshes.extend(ecs.removed::<Visibility>().filter(live));
        meshes.extend(ecs.removed::<MeshBinding>().filter(live));
        meshes.extend(ecs.removed::<LodCutNode>().filter(live));
        meshes.extend(ecs.removed::<RenderCustomData>().filter(live));
        meshes.extend_from_slice(gates);
        meshes.sort_unstable();
        meshes.dedup();
        out.reserve(removed.len() + meshes.len());
        out.extend(removed.iter().copied().map(RenderStateDelta::RemoveEntity));
    }

    fn extract(
        &mut self,
        ecs: &EcsWorld,
        store: &AssetStore,
        reset: bool,
    ) -> (Vec<TransformDelta>, Vec<RenderStateDelta>) {
        let mut transforms = Vec::new();
        let mut states = Vec::new();
        self.dirty_gates.clear();
        self.dirty_meshes.clear();
        self.update_layers(ecs, reset);
        for (entity, transform) in self.transforms.iter(ecs) {
            if reset || transform.is_changed() {
                transforms.push(TransformDelta {
                    entity,
                    model: transform.model,
                    normal_to_world: transform.normal_to_world,
                });
            }
        }
        if reset {
            self.dirty_meshes.extend(self.meshes.iter(ecs));
            states.reserve(self.dirty_meshes.len());
        } else {
            self.collect_changes(ecs, &mut states);
        }
        for &entity in &self.dirty_meshes {
            if let Some(renderer) = ecs.get::<CompactMeshRenderer>(entity) {
                let binding = ecs.get::<MeshBinding>(entity);
                if let Some(binding) = binding
                    && let Some(mesh) = binding.mesh_uid()
                {
                    states.push(RenderStateDelta::UpsertMesh(
                        entity,
                        MeshProxyDesc {
                            skin: binding.1.clone(),
                            mesh: store.mesh_handle(mesh),
                            materials: binding
                                .materials()
                                .iter()
                                .map(|id| id.map(|id| store.material_handle(id)))
                                .collect(),
                            visible: active(ecs, entity)
                                && ecs.get::<Visibility>(entity).is_none_or(|v| v.0),
                            cast_shadow: renderer.cast_shadow(),
                            receive_shadow: renderer.receive_shadow(),
                            lightmap: binding.lightmap(),
                            reflection_plane: ecs
                                .get::<MeshExtras>(entity)
                                .and_then(|e| e.reflection_plane),
                            render_layer_mask: renderer.render_layer_mask,
                            custom_data: ecs
                                .get::<RenderCustomData>(entity)
                                .map_or([[0.; 4]; 2], |v| v.0),
                        },
                    ));
                } else if !reset {
                    states.push(RenderStateDelta::RemoveMesh(entity));
                }
            } else if let Some(renderer) = ecs.get::<MeshRenderer>(entity) {
                states.push(RenderStateDelta::UpsertMesh(
                    entity,
                    mesh_proxy(ecs, entity, renderer, store),
                ));
            }
        }
        for (entity, light) in self.lights.iter(ecs) {
            if reset || light.is_changed() || self.dirty_gates.binary_search(&entity).is_ok() {
                if active(ecs, entity) {
                    states.push(RenderStateDelta::UpsertLight(entity, light.0));
                } else if !reset {
                    states.push(RenderStateDelta::RemoveLight(entity));
                }
            }
        }
        for (entity, env) in self.environments.iter(ecs) {
            if reset || env.is_changed() || self.dirty_gates.binary_search(&entity).is_ok() {
                if active(ecs, entity) {
                    states.push(RenderStateDelta::UpsertEnvironment(
                        entity,
                        EnvironmentProxyDesc {
                            ibl: env.ibl,
                            skybox_intensity: env.skybox_intensity,
                            ibl_intensity: env.ibl_intensity,
                            ambient_color: env.ambient_color,
                            ambient_intensity: env.ambient_intensity,
                            probe: env.probe,
                        },
                    ));
                } else if !reset {
                    states.push(RenderStateDelta::RemoveEnvironment(entity));
                }
            }
        }
        (transforms, states)
    }
}

fn mesh_proxy(
    ecs: &EcsWorld,
    entity: Entity,
    renderer: &MeshRenderer,
    store: &AssetStore,
) -> MeshProxyDesc {
    let binding = ecs.get::<MeshBinding>(entity);
    let skin = match binding {
        Some(value) => value.1.clone(),
        None => ecs.get::<super::skinning::SkinPose>(entity).cloned(),
    };
    let enabled = ecs.get::<Visibility>(entity).is_none_or(|v| v.0) && active(ecs, entity);
    // A committed binding supplies its own materials. Copy authored slots
    // only when they will survive into the render descriptor.
    let mut mr = if enabled && binding.is_some_and(MeshBinding::is_visible) {
        MeshRenderer {
            materials: Vec::new(),
            ..*renderer
        }
    } else {
        renderer.clone()
    };
    let visible = enabled
        && match binding {
            Some(value) => value.apply(&mut mr, store),
            None => ecs.get::<LodCutNode>(entity).is_none(),
        };
    MeshProxyDesc {
        skin,
        mesh: mr.mesh,
        materials: mr.materials,
        visible,
        cast_shadow: mr.cast_shadow,
        receive_shadow: mr.receive_shadow,
        lightmap: mr.lightmap,
        reflection_plane: mr.reflection_plane,
        render_layer_mask: mr.render_layer_mask,
        custom_data: ecs
            .get::<RenderCustomData>(entity)
            .map_or([[0.; 4]; 2], |v| v.0),
    }
}

/// Extracts transforms and render state using the tick of the previous
/// extraction, independently of intermediate schedule or editor operations.
pub fn extract_world_delta(world: &mut World, store: &AssetStore) -> SceneDelta {
    let reset = world.needs_full_sync;
    let this_run = world.ecs.read_change_tick();
    let cached = world.ecs.get_resource_or_init::<ExtractionCache>().0.take();
    let mut queries = cached.unwrap_or_else(|| Box::new(ExtractionQueries::new(&mut world.ecs)));
    let (transforms, render_states) = world
        .ecs
        .last_change_tick_scope(world.last_sync_tick, |ecs| {
            queries.extract(ecs, store, reset)
        });
    world.ecs.resource_mut::<ExtractionCache>().0 = Some(queries);
    world.needs_full_sync = false;
    world.last_sync_tick = this_run;
    world.ecs.clear_trackers();

    SceneDelta {
        world: world.id,
        view_layers: crate::scene::streaming::lod_cut::RenderViewLayers::for_world(world),
        reset,
        assets: store.clone(),
        global_params: world.global_params,
        baked_light_occlusion: super::BakedLightOcclusion::extract(&world.ecs),
        transforms,
        render_states,
    }
}

/// Transforms a local-space AABB into a tight world-space `(center, half_extent)`.
/// Returns `None` if bounds are invalid or non-finite.
pub fn compute_world_aabb(
    model: Mat4,
    aabb_min: [f32; 3],
    aabb_max: [f32; 3],
) -> Option<([f32; 3], [f32; 3])> {
    let lo = Vec3::from_array(aabb_min);
    let hi = Vec3::from_array(aabb_max);
    if !lo.cmple(hi).all() || !lo.is_finite() || !hi.is_finite() {
        return None;
    }
    let local_center = (lo + hi) * 0.5;
    let local_extent = (hi - lo) * 0.5;
    let world_center = model.transform_point3(local_center);
    let world_extent = model.x_axis.truncate().abs() * local_extent.x
        + model.y_axis.truncate().abs() * local_extent.y
        + model.z_axis.truncate().abs() * local_extent.z;
    if !world_center.is_finite() || !world_extent.is_finite() {
        return None;
    }
    Some((world_center.to_array(), world_extent.to_array()))
}

#[derive(Clone, Debug)]
pub struct ScenePrimitive {
    pub entity: Entity,
    pub object_key: u64,
    pub model: Mat4,
    pub normal_to_world: Mat4,
    pub world_center: [f32; 3],
    pub world_extent: [f32; 3],
    pub bounds_valid: bool,
    pub bounds_mesh_version: u64,
    pub desc: MeshProxyDesc,
}

impl ScenePrimitive {
    fn draw_item(
        &self,
        mut materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    ) -> crate::render::pbr::PbrDrawItem {
        materials.clone_from(&self.desc.materials);
        crate::render::pbr::PbrDrawItem {
            skin: self.desc.skin.clone(),
            object_key: self.object_key,
            model: self.model,
            normal_to_world: self.normal_to_world,
            mesh: self.desc.mesh,
            materials,
            cast_shadow: self.desc.cast_shadow,
            receive_shadow: self.desc.receive_shadow,
            lightmap: self.desc.lightmap,
            reflection_plane: self.desc.reflection_plane,
            render_layer_mask: self.desc.render_layer_mask,
            custom_data: self.desc.custom_data,
            world_center: self.world_center,
            world_extent: self.world_extent,
            bounds_valid: self.bounds_valid,
        }
    }

    fn refresh_bounds(&mut self, assets: &AssetStore) {
        if let Some((ver, min, max)) = assets.mesh_bounds(self.desc.mesh) {
            if let Some((center, extent)) = compute_world_aabb(self.model, min, max) {
                self.world_center = center;
                self.world_extent = extent;
                self.bounds_valid = true;
                self.bounds_mesh_version = ver;
                return;
            }
            self.bounds_mesh_version = ver;
        }
        self.world_center = [0.0; 3];
        self.world_extent = [0.0; 3];
        self.bounds_valid = false;
    }
}

#[derive(Clone, Copy)]
pub struct LightProxy {
    pub model: Mat4,
    pub data: LightData,
}

/// Persistent render-side scene storing dense primitives synchronized via two-bucket `SceneDelta`s.
pub struct RenderScene {
    pub world: WorldId,
    pub transforms: HashMap<Entity, (Mat4, Mat4)>,
    pub primitives: Vec<ScenePrimitive>,
    // Keys are engine-issued entity handles. No user-controlled string keys enter this index.
    pub entity_to_slot: crate::foundation::collections::HashMap<Entity, u32>,
    pub lights: HashMap<Entity, LightProxy>,
    pub environments: HashMap<Entity, EnvironmentProxyDesc>,
    pub global_params: GlobalRenderParams,
    pub baked_light_occlusion: super::BakedLightOcclusion,
    pub assets: AssetStore,
    last_assets_id: usize,
    last_mesh_generation: u64,
    cached_draw_items: Option<std::sync::Arc<[crate::render::pbr::PbrDrawItem]>>,
}

impl RenderScene {
    pub fn new(world: WorldId) -> Self {
        let assets = AssetStore::default();
        let last_assets_id = assets.identity();
        Self {
            world,
            transforms: HashMap::new(),
            primitives: Vec::new(),
            entity_to_slot: Default::default(),
            lights: HashMap::new(),
            environments: HashMap::new(),
            global_params: GlobalRenderParams::default(),
            baked_light_occlusion: Default::default(),
            assets,
            last_assets_id,
            last_mesh_generation: 0,
            cached_draw_items: None,
        }
    }

    pub fn primitive(&self, entity: Entity) -> Option<&ScenePrimitive> {
        let &slot = self.entity_to_slot.get(&entity)?;
        self.primitives.get(slot as usize)
    }

    /// Returns an immutable `Arc<[PbrDrawItem]>` snapshot shared across cameras and static frames.
    /// Rebuilt strictly when `apply_delta` mutates primitives, transforms, or resident mesh bounds.
    pub fn draw_items_snapshot(&mut self) -> std::sync::Arc<[crate::render::pbr::PbrDrawItem]> {
        if let Some(cached) = &self.cached_draw_items {
            return std::sync::Arc::clone(cached);
        }
        let count = self.primitives.iter().filter(|p| p.desc.visible).count();
        let mut visible = Vec::with_capacity(count);
        visible.extend(
            self.primitives
                .iter()
                .filter(|p| p.desc.visible)
                .map(|p| p.draw_item(Vec::new())),
        );
        let items: std::sync::Arc<[_]> = visible.into();
        self.cached_draw_items = Some(std::sync::Arc::clone(&items));
        items
    }

    pub fn apply_delta(&mut self, delta: SceneDelta) -> Result<()> {
        ensure(self.world == delta.world, "World / RenderScene mismatch")?;
        let mut primitives_changed = false;
        let assets_id = delta.assets.identity();
        if assets_id != self.last_assets_id {
            self.last_assets_id = assets_id;
            self.last_mesh_generation = 0;
        }
        self.assets = delta.assets;
        self.global_params = delta.global_params;
        self.baked_light_occlusion = delta.baked_light_occlusion;
        if delta.reset {
            self.transforms.clear();
            self.primitives.clear();
            self.entity_to_slot.clear();
            self.lights.clear();
            self.environments.clear();
            self.last_mesh_generation = 0;
            primitives_changed = true;
        }
        for t in delta.transforms {
            self.transforms
                .insert(t.entity, (t.model, t.normal_to_world));
            if let Some(&slot) = self.entity_to_slot.get(&t.entity)
                && let Some(prim) = self.primitives.get_mut(slot as usize)
            {
                prim.model = t.model;
                prim.normal_to_world = t.normal_to_world;
                prim.refresh_bounds(&self.assets);
                primitives_changed = true;
            }
            if let Some(proxy) = self.lights.get_mut(&t.entity) {
                proxy.model = t.model;
            }
        }
        for state in delta.render_states {
            match state {
                RenderStateDelta::UpsertMesh(e, desc) => {
                    let (model, normal_to_world) = self
                        .transforms
                        .get(&e)
                        .copied()
                        .unwrap_or((Mat4::IDENTITY, Mat4::IDENTITY));
                    let object_key = e.to_bits();
                    let mut prim = ScenePrimitive {
                        entity: e,
                        object_key,
                        model,
                        normal_to_world,
                        world_center: [0.0; 3],
                        world_extent: [0.0; 3],
                        bounds_valid: false,
                        bounds_mesh_version: 0,
                        desc,
                    };
                    prim.refresh_bounds(&self.assets);
                    if let Some(&slot) = self.entity_to_slot.get(&e) {
                        self.primitives[slot as usize] = prim;
                    } else {
                        let slot = self.primitives.len() as u32;
                        self.primitives.push(prim);
                        self.entity_to_slot.insert(e, slot);
                    }
                    primitives_changed = true;
                }
                RenderStateDelta::RemoveMesh(e) => {
                    if let Some(slot) = self.entity_to_slot.remove(&e) {
                        let slot = slot as usize;
                        self.primitives.swap_remove(slot);
                        if let Some(swapped) = self.primitives.get(slot) {
                            self.entity_to_slot.insert(swapped.entity, slot as u32);
                        }
                        primitives_changed = true;
                    }
                }
                RenderStateDelta::UpsertLight(e, data) => {
                    let (model, _) = self
                        .transforms
                        .get(&e)
                        .copied()
                        .unwrap_or((Mat4::IDENTITY, Mat4::IDENTITY));
                    self.lights.insert(e, LightProxy { model, data });
                }
                RenderStateDelta::RemoveLight(e) => {
                    self.lights.remove(&e);
                }
                RenderStateDelta::UpsertEnvironment(e, env) => {
                    self.environments.insert(e, env);
                }
                RenderStateDelta::RemoveEnvironment(e) => {
                    self.environments.remove(&e);
                }
                RenderStateDelta::RemoveEntity(e) => {
                    self.transforms.remove(&e);
                    if let Some(slot) = self.entity_to_slot.remove(&e) {
                        let slot = slot as usize;
                        self.primitives.swap_remove(slot);
                        if let Some(swapped) = self.primitives.get(slot) {
                            self.entity_to_slot.insert(swapped.entity, slot as u32);
                        }
                        primitives_changed = true;
                    }
                    self.lights.remove(&e);
                    self.environments.remove(&e);
                }
            }
        }
        let mesh_gen = self.assets.mesh_generation();
        if mesh_gen != self.last_mesh_generation {
            for prim in &mut self.primitives {
                if !prim.bounds_valid
                    || self
                        .assets
                        .mesh_bounds(prim.desc.mesh)
                        .is_some_and(|(ver, _, _)| ver != prim.bounds_mesh_version)
                {
                    prim.refresh_bounds(&self.assets);
                    primitives_changed = true;
                }
            }
            self.last_mesh_generation = mesh_gen;
        }
        if primitives_changed && let Some(mut previous) = self.cached_draw_items.take() {
            // An in-flight frame owns its immutable snapshot until the renderer
            // drops it. Reuse only exclusive storage of the right visible size.
            if let Some(items) = std::sync::Arc::get_mut(&mut previous) {
                let visible = self.primitives.iter().filter(|p| p.desc.visible);
                if items.len() == visible.clone().count() {
                    for (item, prim) in items.iter_mut().zip(visible) {
                        *item = prim.draw_item(std::mem::take(&mut item.materials));
                    }
                    self.cached_draw_items = Some(previous);
                }
            }
        }
        Ok(())
    }

    pub fn active_environment(&self) -> EnvironmentProxyDesc {
        self.environments
            .values()
            .next()
            .copied()
            .unwrap_or_default()
    }
}

#[allow(dead_code)]
fn _assert_default_layer_mask() {
    let _ = DEFAULT_RENDER_LAYER_MASK;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{EcsWorldExt, Tick};
    use crate::fileloader::cooked::{MeshAsset, MeshVertex, SubMesh};
    use crate::fileloader::uid::AssetUid;
    use crate::foundation::Transform;
    use crate::scene::{LocalTransform, hierarchy::propagate_transforms};
    use std::sync::Arc;

    fn test_mesh(min: [f32; 3], max: [f32; 3]) -> MeshAsset {
        let v = MeshVertex {
            position: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            uv: [0.0; 2],
            lightmap_uv: [0.0; 2],
            color: [1.0; 4],
            extra_uv: [0.0; 4],
        };
        MeshAsset {
            binding: None,
            vertices: vec![v; 3],
            indices: vec![0, 1, 2],
            submeshes: vec![SubMesh {
                slot_id: "main".into(),
                name: "sub0".into(),
                first_index: 0,
                index_count: 3,
                base_vertex: 0,
                default_material: None,
                aabb_min: min,
                aabb_max: max,
            }],
            aabb_min: min,
            aabb_max: max,
        }
    }

    #[test]
    fn layer_gates_only_emit_deltas_for_effective_membership_changes() {
        use crate::fileloader::{
            cooked::SceneAsset,
            world_format::{DataLayerDef, WorldPartitionSettings},
        };
        use crate::scene::streaming::{DataLayerMembership, SourceActivity};
        let mut world = World::new(WorldId(99));
        world.init_source_streaming(&SceneAsset {
            world_partition: Some(WorldPartitionSettings {
                data_layers: [1, 2]
                    .into_iter()
                    .map(|id| DataLayerDef {
                        id,
                        name: format!("gate-{id}"),
                        default_active: true,
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        });
        let assets = AssetStore::default();
        let mesh = assets.mesh_handle(crate::fileloader::uid::builtin_uids::cube_mesh());
        let mut spawn = |layers| {
            world
                .ecs
                .spawn((
                    MeshRenderer {
                        mesh,
                        materials: Vec::new(),
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: 1,
                    },
                    Light(LightData::default()),
                    Environment::default(),
                    DataLayerMembership { layer_ids: layers },
                ))
                .id()
        };
        let one = spawn(vec![1]);
        let both = spawn(vec![1, 2]);
        let mut scene = RenderScene::new(world.id);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert_eq!(scene.lights.len(), 2);
        assert_eq!(scene.environments.len(), 2);
        assert!(
            extract_world_delta(&mut world, &assets)
                .render_states
                .is_empty()
        );
        world
            .streaming_state_mut()
            .unwrap()
            .set_data_layer("gate-1", false);
        let delta = extract_world_delta(&mut world, &assets);
        assert_eq!(delta.render_states.len(), 3);
        scene.apply_delta(delta).unwrap();
        assert!(!scene.primitive(one).unwrap().desc.visible);
        assert!(scene.primitive(both).unwrap().desc.visible);
        assert!(!scene.lights.contains_key(&one) && !scene.environments.contains_key(&one));
        assert!(
            extract_world_delta(&mut world, &assets)
                .render_states
                .is_empty()
        );
        world.ecs.entity_mut(one).remove::<DataLayerMembership>();
        world.ecs.entity_mut(both).insert(SourceActivity(false));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert!(scene.primitive(one).unwrap().desc.visible);
        assert!(!scene.primitive(both).unwrap().desc.visible);
        assert!(scene.lights.contains_key(&one) && !scene.environments.contains_key(&both));
        world.ecs.entity_mut(both).remove::<SourceActivity>();
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert!(scene.primitive(both).unwrap().desc.visible);
        assert!(
            extract_world_delta(&mut world, &assets)
                .render_states
                .is_empty()
        );
    }

    #[test]
    fn dense_primitives_swap_remove_and_incremental_world_aabb() {
        let mut world = World::new(WorldId(1));
        let assets = AssetStore::default();
        let mesh_uid = AssetUid::deterministic("test.sync", "unit_box");
        let mesh_h = assets.mesh_handle(mesh_uid);

        let e1 = world.ecs.spawn_empty().id();
        let e2 = world.ecs.spawn_empty().id();
        let e3 = world.ecs.spawn_empty().id();
        for (e, tx, layer) in [(e1, 1.0_f32, 1_u32), (e2, 5.0, 2), (e3, 10.0, 4)] {
            world
                .ecs
                .try_insert_component(
                    e,
                    LocalTransform(Transform {
                        translation: [tx, 0.0, 0.0],
                        scale: [2.0, 1.0, 1.0],
                        ..Default::default()
                    }),
                )
                .unwrap();
            world
                .ecs
                .try_insert_component(
                    e,
                    MeshRenderer {
                        mesh: mesh_h,
                        materials: Vec::new(),
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: layer,
                    },
                )
                .unwrap();
        }
        propagate_transforms(&mut world.ecs, Tick::new(0));

        let mut scene = RenderScene::new(WorldId(1));
        let delta = extract_world_delta(&mut world, &assets);
        scene.apply_delta(delta).unwrap();
        assert_eq!(scene.primitives.len(), 3);
        // Mesh not resident yet -> bounds invalid (conservative bypass).
        assert!(!scene.primitive(e1).unwrap().bounds_valid);
        assert_eq!(scene.primitive(e2).unwrap().desc.render_layer_mask, 2);

        // Stream mesh in orthogonally -> next delta refreshes world AABBs without entity dirties.
        assets.upsert_mesh(
            mesh_uid,
            Arc::new(test_mesh([-0.5, -1.0, -0.5], [0.5, 1.0, 0.5])),
        );
        let delta = extract_world_delta(&mut world, &assets);
        assert!(delta.transforms.is_empty());
        assert!(delta.render_states.is_empty());
        scene.apply_delta(delta).unwrap();
        let p1 = scene.primitive(e1).unwrap();
        assert!(p1.bounds_valid);
        assert_eq!(p1.world_center, [1.0, 0.0, 0.0]);
        assert_eq!(p1.world_extent, [1.0, 1.0, 0.5]);

        // Transform update incrementally updates only changed entity's world AABB.
        world
            .ecs
            .try_insert_component(
                e3,
                LocalTransform(Transform {
                    translation: [20.0, 2.0, -3.0],
                    scale: [4.0, 2.0, 2.0],
                    ..Default::default()
                }),
            )
            .unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let p3 = scene.primitive(e3).unwrap();
        assert_eq!(p3.world_center, [20.0, 2.0, -3.0]);
        assert_eq!(p3.world_extent, [2.0, 2.0, 1.0]);

        // Swap-remove middle entity preserves dense table and updates entity_to_slot accurately.
        world.ecs.try_remove_component::<MeshRenderer>(e1);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert_eq!(scene.primitives.len(), 2);
        assert!(scene.primitive(e1).is_none());
        assert_eq!(scene.primitive(e2).unwrap().desc.render_layer_mask, 2);
        assert_eq!(scene.primitive(e3).unwrap().desc.render_layer_mask, 4);
        assert_eq!(scene.primitive(e3).unwrap().world_center, [20.0, 2.0, -3.0]);
    }

    #[test]
    fn draw_items_snapshot_reuses_arc_on_static_frames_and_invalidates_on_change() {
        let mut world = World::new(WorldId(2));
        let assets = AssetStore::default();
        let mesh_uid = AssetUid::deterministic("test.sync", "snap_box");
        let mesh_h = assets.upsert_mesh(mesh_uid, Arc::new(test_mesh([-0.5; 3], [0.5; 3])));

        let e1 = world.ecs.spawn_empty().id();
        world
            .ecs
            .try_insert_component(e1, LocalTransform(Transform::default()))
            .unwrap();
        world
            .ecs
            .try_insert_component(
                e1,
                MeshRenderer {
                    mesh: mesh_h,
                    materials: Vec::new(),
                    cast_shadow: true,
                    receive_shadow: true,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            )
            .unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));

        let mut scene = RenderScene::new(WorldId(2));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap1 = scene.draw_items_snapshot();
        assert_eq!(snap1.len(), 1);

        // Static empty delta -> exact same Arc pointer reused (0 rebuild / 0 clone).
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap2 = scene.draw_items_snapshot();
        assert!(Arc::ptr_eq(&snap1, &snap2));

        // Mutating primitive transform invalidates the snapshot cleanly.
        world
            .ecs
            .try_insert_component(
                e1,
                LocalTransform(Transform {
                    translation: [3.0, 0.0, 0.0],
                    ..Default::default()
                }),
            )
            .unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap3 = scene.draw_items_snapshot();
        assert!(!Arc::ptr_eq(&snap2, &snap3));
        assert_eq!(snap3[0].world_center, [3.0, 0.0, 0.0]);
        assert_eq!(snap2[0].world_center, [0.0, 0.0, 0.0]);
        let storage = snap3.as_ptr();
        drop(snap3);
        world
            .ecs
            .get_mut::<LocalTransform>(e1)
            .unwrap()
            .0
            .translation[0] = 5.0;
        propagate_transforms(&mut world.ecs, Tick::new(0));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap4 = scene.draw_items_snapshot();
        assert_eq!(snap4.as_ptr(), storage);
        assert_eq!(snap4[0].world_center, [5.0, 0.0, 0.0]);
        assert_eq!(snap2[0].world_center, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn removed_components_of_one_despawn_emit_one_removal_even_if_the_slot_is_reused() {
        let mut world = World::new(WorldId(77));
        let assets = AssetStore::default();
        let renderer = MeshRenderer {
            mesh: assets.mesh_handle(crate::fileloader::uid::builtin_uids::cube_mesh()),
            materials: Vec::new(),
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        };
        let old = world
            .ecs
            .spawn((
                LocalTransform(Transform::default()),
                renderer.clone(),
                Visibility(true),
                Light(LightData::default()),
                Environment::default(),
                SourceActivity(true),
            ))
            .id();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let mut scene = RenderScene::new(world.id);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let slot = world.ecs.despawn_no_free(old).unwrap();
        let replacement = world.ecs.spawn_at(slot, renderer).unwrap().id();
        assert_eq!(old.index(), replacement.index());
        assert_ne!(old, replacement);
        let delta = extract_world_delta(&mut world, &assets);
        assert_eq!(delta.render_states.len(), 2);
        assert!(matches!(delta.render_states[0], RenderStateDelta::RemoveEntity(e) if e == old));
        scene.apply_delta(delta).unwrap();
        assert!(scene.primitive(old).is_none());
        assert!(scene.primitive(replacement).is_some());
        assert!(scene.lights.is_empty() && scene.environments.is_empty());
        world.ecs.despawn(replacement);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert!(scene.primitives.is_empty());
    }

    #[test]
    fn despawning_entities_clears_render_scene_transforms_and_proxies() {
        let mut world = World::new(WorldId(3));
        let assets = AssetStore::default();
        let mesh_h = assets.mesh_handle(crate::fileloader::uid::builtin_uids::cube_mesh());

        let parent = world.ecs.spawn(LocalTransform(Transform::default())).id();
        let child = world
            .ecs
            .spawn((
                LocalTransform(Transform {
                    translation: [1.0, 0.0, 0.0],
                    ..Default::default()
                }),
                MeshRenderer {
                    mesh: mesh_h,
                    materials: Vec::new(),
                    cast_shadow: true,
                    receive_shadow: true,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: 1,
                },
            ))
            .id();
        world.set_parent(child, parent).unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));

        let mut scene = RenderScene::new(WorldId(3));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert_eq!(scene.transforms.len(), 2);
        assert_eq!(scene.primitives.len(), 1);

        // Despawn parent (which recursively despawns child in bevy_ecs).
        world.ecs.despawn(parent);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert!(
            scene.transforms.is_empty(),
            "despawned entities must not leak RenderScene.transforms"
        );
        assert!(scene.primitives.is_empty());
    }
}
