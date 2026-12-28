use crate::ecs::{DetectChanges, EcsWorldExt, Entity, Ref};
use crate::fileloader::cooked::{
    DEFAULT_RENDER_LAYER_MASK, IblAsset, LightData, Lightmap, MeshAsset, ReflectionProbe,
    ResolvedMaterialV2,
};
use crate::foundation::math::{Mat4, Vec3};
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, WorldId, ensure};
use crate::scene::{
    AssetHandle, AssetStore, Environment, GlobalRenderParams, Light, MeshRenderer,
    RenderCustomData, Visibility, World, WorldTransform,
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

/// Extracts strictly two buckets (`Transform` + `RenderState`) from `World` using automatic
/// `bevy_ecs` component change ticks and removal trackers.
pub fn extract_world_delta(world: &mut World, store: &AssetStore) -> SceneDelta {
    use crate::scene::streaming::{
        DataLayerMembership, LevelActivity, SourceActivity, demand::active, lod_cut::MeshBinding,
    };

    fn bound_skin(world: &World, e: Entity) -> Option<super::skinning::SkinPose> {
        match world.ecs.get::<MeshBinding>(e) {
            Some(binding) => binding.1.clone(),
            None => world.ecs.get::<super::skinning::SkinPose>(e).cloned(),
        }
    }

    fn apply_binding(
        world: &World,
        entity: Entity,
        mr: &mut MeshRenderer,
        store: &AssetStore,
    ) -> bool {
        world.ecs.get::<Visibility>(entity).is_none_or(|v| v.0)
            && active(&world.ecs, entity)
            && world
                .ecs
                .get::<MeshBinding>(entity)
                .is_none_or(|b| b.apply(mr, store))
    }
    let reset = world.needs_full_sync;
    let last_run = world.last_sync_tick;
    let this_run = world.ecs.read_change_tick();
    let mut transforms = Vec::new();
    let mut render_states = Vec::new();

    if reset {
        for (e, wt) in world
            .ecs
            .query::<(Entity, &WorldTransform)>()
            .iter(&world.ecs)
        {
            transforms.push(TransformDelta {
                entity: e,
                model: wt.model,
                normal_to_world: wt.normal_to_world,
            });
        }
        let mesh_entities: Vec<(Entity, MeshRenderer)> = world
            .ecs
            .query::<(Entity, &MeshRenderer)>()
            .iter(&world.ecs)
            .map(|(e, mr)| (e, mr.clone()))
            .collect();
        for (e, mut mr) in mesh_entities {
            let visible = apply_binding(world, e, &mut mr, store);
            let custom_data = world
                .ecs
                .get::<RenderCustomData>(e)
                .map_or([[0.0; 4]; 2], |c| c.0);
            render_states.push(RenderStateDelta::UpsertMesh(
                e,
                MeshProxyDesc {
                    skin: bound_skin(world, e),
                    mesh: mr.mesh,
                    materials: mr.materials,
                    visible,
                    cast_shadow: mr.cast_shadow,
                    receive_shadow: mr.receive_shadow,
                    lightmap: mr.lightmap,
                    reflection_plane: mr.reflection_plane,
                    render_layer_mask: mr.render_layer_mask,
                    custom_data,
                },
            ));
        }
        for (e, l) in world.ecs.query::<(Entity, &Light)>().iter(&world.ecs) {
            if !active(&world.ecs, e) {
                continue;
            }
            render_states.push(RenderStateDelta::UpsertLight(e, l.0));
        }
        for (e, env) in world.ecs.query::<(Entity, &Environment)>().iter(&world.ecs) {
            if !active(&world.ecs, e) {
                continue;
            }
            render_states.push(RenderStateDelta::UpsertEnvironment(
                e,
                EnvironmentProxyDesc {
                    ibl: env.ibl,
                    skybox_intensity: env.skybox_intensity,
                    ibl_intensity: env.ibl_intensity,
                    ambient_color: env.ambient_color,
                    ambient_intensity: env.ambient_intensity,
                    probe: env.probe,
                },
            ));
        }
        world.needs_full_sync = false;
    } else {
        // Bucket 1: WorldTransform changes only.
        for (e, wt) in world
            .ecs
            .query::<(Entity, Ref<WorldTransform>)>()
            .iter(&world.ecs)
        {
            if wt.last_changed().is_newer_than(last_run, this_run) {
                transforms.push(TransformDelta {
                    entity: e,
                    model: wt.model,
                    normal_to_world: wt.normal_to_world,
                });
            }
        }

        // Bucket 2: RenderState changes & removals.
        let removed_transforms: Vec<Entity> = world.ecs.removed::<WorldTransform>().collect();
        for e in removed_transforms {
            if !world.ecs.contains_entity(e) || world.ecs.get::<WorldTransform>(e).is_none() {
                render_states.push(RenderStateDelta::RemoveEntity(e));
            }
        }
        let removed_meshes: Vec<Entity> = world.ecs.removed::<MeshRenderer>().collect();
        for e in removed_meshes {
            render_states.push(RenderStateDelta::RemoveMesh(e));
        }
        let mut dirty_meshes = HashSet::new();
        for (e, skin) in world
            .ecs
            .query::<(Entity, Ref<super::skinning::SkinPose>)>()
            .iter(&world.ecs)
        {
            if skin.last_changed().is_newer_than(last_run, this_run) {
                dirty_meshes.insert(e);
            }
        }
        dirty_meshes.extend(world.ecs.removed::<super::skinning::SkinPose>());
        for (e, mr) in world
            .ecs
            .query::<(Entity, Ref<MeshRenderer>)>()
            .iter(&world.ecs)
        {
            if mr.last_changed().is_newer_than(last_run, this_run) {
                dirty_meshes.insert(e);
            }
        }
        for (e, vis) in world
            .ecs
            .query::<(Entity, Ref<Visibility>)>()
            .iter(&world.ecs)
        {
            if vis.last_changed().is_newer_than(last_run, this_run) {
                dirty_meshes.insert(e);
            }
        }
        dirty_meshes.extend(world.ecs.removed::<Visibility>());
        for (e, binding) in world
            .ecs
            .query::<(Entity, Ref<MeshBinding>)>()
            .iter(&world.ecs)
        {
            if binding.last_changed().is_newer_than(last_run, this_run) {
                dirty_meshes.insert(e);
            }
        }
        dirty_meshes.extend(world.ecs.removed::<MeshBinding>());
        let mut gates = HashSet::new();
        for (e, activity) in world
            .ecs
            .query::<(Entity, Ref<LevelActivity>)>()
            .iter(&world.ecs)
        {
            if activity.last_changed().is_newer_than(last_run, this_run) {
                gates.insert(e);
            }
        }
        gates.extend(world.ecs.removed::<LevelActivity>());
        for (e, activity) in world
            .ecs
            .query::<(Entity, Ref<SourceActivity>)>()
            .iter(&world.ecs)
        {
            if activity.last_changed().is_newer_than(last_run, this_run) {
                gates.insert(e);
            }
        }
        gates.extend(world.ecs.removed::<SourceActivity>());
        dirty_meshes.extend(gates.iter().copied());
        let gate_changed = |world: &World, e| {
            gates.contains(&e)
                || world
                    .ecs
                    .get::<DataLayerMembership>(e)
                    .is_some_and(|m| !m.layer_ids.is_empty())
        };
        for (e, cd) in world
            .ecs
            .query::<(Entity, Ref<RenderCustomData>)>()
            .iter(&world.ecs)
        {
            if cd.last_changed().is_newer_than(last_run, this_run) {
                dirty_meshes.insert(e);
            }
        }
        dirty_meshes.extend(world.ecs.removed::<RenderCustomData>());
        for e in dirty_meshes {
            if let Some(mut mr) = world.ecs.get::<MeshRenderer>(e).cloned() {
                let visible = apply_binding(world, e, &mut mr, store);
                let custom_data = world
                    .ecs
                    .get::<RenderCustomData>(e)
                    .map_or([[0.0; 4]; 2], |c| c.0);
                render_states.push(RenderStateDelta::UpsertMesh(
                    e,
                    MeshProxyDesc {
                        skin: bound_skin(world, e),
                        mesh: mr.mesh,
                        materials: mr.materials,
                        visible,
                        cast_shadow: mr.cast_shadow,
                        receive_shadow: mr.receive_shadow,
                        lightmap: mr.lightmap,
                        reflection_plane: mr.reflection_plane,
                        render_layer_mask: mr.render_layer_mask,
                        custom_data,
                    },
                ));
            }
        }

        let removed_lights: Vec<Entity> = world.ecs.removed::<Light>().collect();
        for e in removed_lights {
            render_states.push(RenderStateDelta::RemoveLight(e));
        }
        for (e, l) in world.ecs.query::<(Entity, Ref<Light>)>().iter(&world.ecs) {
            if l.last_changed().is_newer_than(last_run, this_run) || gate_changed(world, e) {
                render_states.push(if active(&world.ecs, e) {
                    RenderStateDelta::UpsertLight(e, l.0)
                } else {
                    RenderStateDelta::RemoveLight(e)
                });
            }
        }

        let removed_envs: Vec<Entity> = world.ecs.removed::<Environment>().collect();
        for e in removed_envs {
            render_states.push(RenderStateDelta::RemoveEnvironment(e));
        }
        for (e, env) in world
            .ecs
            .query::<(Entity, Ref<Environment>)>()
            .iter(&world.ecs)
        {
            if env.last_changed().is_newer_than(last_run, this_run) || gate_changed(world, e) {
                if !active(&world.ecs, e) {
                    render_states.push(RenderStateDelta::RemoveEnvironment(e));
                    continue;
                }
                render_states.push(RenderStateDelta::UpsertEnvironment(
                    e,
                    EnvironmentProxyDesc {
                        ibl: env.ibl,
                        skybox_intensity: env.skybox_intensity,
                        ibl_intensity: env.ibl_intensity,
                        ambient_color: env.ambient_color,
                        ambient_intensity: env.ambient_intensity,
                        probe: env.probe,
                    },
                ));
            }
        }
    }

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
        let items: std::sync::Arc<[crate::render::pbr::PbrDrawItem]> = self
            .primitives
            .iter()
            .filter(|prim| prim.desc.visible)
            .map(|prim| crate::render::pbr::PbrDrawItem {
                skin: prim.desc.skin.clone(),
                object_key: prim.object_key,
                model: prim.model,
                normal_to_world: prim.normal_to_world,
                mesh: prim.desc.mesh,
                materials: prim.desc.materials.clone(),
                cast_shadow: prim.desc.cast_shadow,
                receive_shadow: prim.desc.receive_shadow,
                lightmap: prim.desc.lightmap,
                reflection_plane: prim.desc.reflection_plane,
                render_layer_mask: prim.desc.render_layer_mask,
                custom_data: prim.desc.custom_data,
                world_center: prim.world_center,
                world_extent: prim.world_extent,
                bounds_valid: prim.bounds_valid,
            })
            .collect();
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
        if primitives_changed {
            self.cached_draw_items = None;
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
        assets.upsert_mesh(mesh_uid, Arc::new(test_mesh([-0.5, -1.0, -0.5], [0.5, 1.0, 0.5])));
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
        scene.apply_delta(extract_world_delta(&mut world, &assets)).unwrap();
        let p3 = scene.primitive(e3).unwrap();
        assert_eq!(p3.world_center, [20.0, 2.0, -3.0]);
        assert_eq!(p3.world_extent, [2.0, 2.0, 1.0]);

        // Swap-remove middle entity preserves dense table and updates entity_to_slot accurately.
        world.ecs.try_remove_component::<MeshRenderer>(e1);
        scene.apply_delta(extract_world_delta(&mut world, &assets)).unwrap();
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
