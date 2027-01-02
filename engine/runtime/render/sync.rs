use crate::binding::{BindingTarget, Resolved};
use crate::ecs::{
    Changed, Component, DetectChanges, EcsWorld, EcsWorldExt, Entity, Or, Ref, Resource, With,
    query::QueryState,
};
use crate::fileloader::cooked::{
    DEFAULT_RENDER_LAYER_MASK, IblAsset, LightData, Lightmap, MeshAsset, ReflectionProbe,
    ResolvedMaterialV2,
};
use crate::foundation::math::{Affine3, Mat3, Mat4, Vec3};
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, WorldId, ensure};
use crate::scene::streaming::{
    Lod, StreamingActivity, StreamingActivitySystem, active,
    lod_cut::{InstanceMaterialOverrides, MeshBinding},
};
use crate::scene::{
    AssetHandle, AssetStore, Environment, GlobalRenderParams, Light, MeshDescriptors, MeshRenderer,
    PlanarReflection, RenderCustomData, Visibility, World, WorldTransform,
};
use std::collections::HashMap;

/// Bucket 1: WorldTransform matrix delta (most frequent: animations, gizmos, camera/parent motion).
#[derive(Clone, Copy, Debug)]
pub struct TransformDelta {
    pub entity: Entity,
    pub model: Affine3,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeshProxyDesc {
    pub source: super::driven::lod::Source,
    pub skin: Option<super::skinning::SkinPose>,
    pub skin_mode: super::skinning::SkinMode,
    pub morph: Option<crate::animation::MorphWeights>,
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

#[derive(Clone, Debug)]
pub struct RenderCamera {
    pub source_scale: f32,
    pub orthographic_height: Option<f32>,
    pub post_process: super::PostProcessSettings,
    pub global_params: GlobalRenderParams,
    pub custom_post_passes: Vec<crate::environment::render_params::CustomPostEntry>,
    pub view_key: u64,
    pub dt: f32,
    pub pose: CameraPose,
    pub pipeline: PipelineId,
    pub target: TargetId,
    pub exposure: f32,
}

type Renderers = With<MeshRenderer>;
type MeshChanges = (
    Renderers,
    Or<(
        Changed<MeshRenderer>,
        Changed<Lightmap>,
        Changed<PlanarReflection>,
        Changed<Visibility>,
        Changed<MeshBinding>,
        Changed<super::skinning::SkinPose>,
        Changed<crate::animation::SkinPart>,
        Changed<crate::animation::MorphWeights>,
        Changed<RenderCustomData>,
        Changed<Lod>,
        Changed<crate::scene::streaming::WorldBounds>,
        Changed<crate::scene::streaming::CellMembership>,
    )>,
);

type EffectiveQuery<C> = QueryState<(Entity, Ref<'static, C>, Option<Ref<'static, Resolved<C>>>)>;

/// The base determines membership. While a derived value exists its own
/// change tick determines the delta. Removal exposes the current base even
/// when its last write predates the previous extraction.
fn effective_changes<'w, C: BindingTarget>(
    ecs: &'w EcsWorld,
    query: &mut EffectiveQuery<C>,
    reset: bool,
    gates: &[Entity],
    removed: &mut Vec<Entity>,
) -> impl Iterator<Item = (Entity, &'w C)> {
    removed.clear();
    if !reset {
        removed.extend(ecs.removed::<Resolved<C>>());
        removed.sort_unstable();
    }
    query.iter(ecs).filter_map(move |(entity, base, resolved)| {
        let value = resolved.map_or(base, |r| r.map(|r| &r.0));
        (reset
            || value.is_changed()
            || base.is_added()
            || gates.binary_search(&entity).is_ok()
            || removed.binary_search(&entity).is_ok())
        .then(|| (entity, value.into_inner()))
    })
}

/// Keep the query state and entity scratch space with this ECS World. The
/// outgoing delta owns only the changes consumed by the renderer this frame.
#[derive(Resource, Default)]
struct ExtractionCache(Option<Box<ExtractionQueries>>);

struct ExtractionQueries {
    interpolation: crate::physics::interpolation::Interpolation,
    transforms: QueryState<(Entity, Ref<'static, WorldTransform>)>,
    meshes: QueryState<Entity, Renderers>,
    mesh_changes: QueryState<Entity, MeshChanges>,
    gates: QueryState<(Entity, Ref<'static, StreamingActivity>)>,
    lights: EffectiveQuery<Light>,
    environments: EffectiveQuery<Environment>,
    dirty_gates: Vec<Entity>,
    dirty_meshes: Vec<Entity>,
    removed: Vec<Entity>,
}

impl ExtractionQueries {
    fn new(ecs: &mut EcsWorld) -> Self {
        Self {
            interpolation: crate::physics::interpolation::Interpolation::new(ecs),
            transforms: ecs.query(),
            meshes: ecs.query_filtered(),
            mesh_changes: ecs.query_filtered(),
            gates: ecs.query(),
            lights: ecs.query(),
            environments: ecs.query(),
            dirty_gates: Vec::new(),
            dirty_meshes: Vec::new(),
            removed: Vec::new(),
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
        removed_component::<MeshRenderer>(ecs, removed, out, RenderStateDelta::RemoveMesh);
        removed_component::<Light>(ecs, removed, out, RenderStateDelta::RemoveLight);
        removed_component::<Environment>(ecs, removed, out, RenderStateDelta::RemoveEnvironment);
        removed.sort_unstable();
        removed.dedup();

        let live = |&entity: &Entity| ecs.contains_entity(entity);
        let gates = &mut self.dirty_gates;
        if let Ok(tables) = self.gates.contiguous_iter(ecs) {
            for (entities, column) in tables {
                let (_, ticks) = crate::ecs::prelude::ContiguousRef::split(column);
                if ticks.summary_tick_is_changed() != Some(false) {
                    gates.extend(
                        entities
                            .iter()
                            .zip(ticks.is_changed_iter())
                            .filter_map(|(&e, changed)| changed.then_some(e)),
                    );
                }
            }
        } else {
            gates.extend(
                self.gates
                    .iter(ecs)
                    .filter_map(|(e, a)| a.is_changed().then_some(e)),
            );
        }
        gates.extend(ecs.removed::<StreamingActivity>().filter(live));
        gates.sort_unstable();
        gates.dedup();

        let meshes = &mut self.dirty_meshes;
        meshes.extend(self.mesh_changes.iter(ecs));
        meshes.extend(ecs.removed::<super::skinning::SkinPose>().filter(live));
        meshes.extend(ecs.removed::<crate::animation::SkinPart>().filter(live));
        meshes.extend(ecs.removed::<crate::animation::MorphWeights>().filter(live));
        meshes.extend(ecs.removed::<Lightmap>().filter(live));
        meshes.extend(ecs.removed::<PlanarReflection>().filter(live));
        meshes.extend(ecs.removed::<Visibility>().filter(live));
        meshes.extend(ecs.removed::<MeshBinding>().filter(live));
        meshes.extend(ecs.removed::<Lod>().filter(live));
        meshes.extend(
            ecs.removed::<crate::scene::streaming::CellMembership>()
                .filter(live),
        );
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
        self.interpolation.collect(ecs);
        for (entity, transform) in self.transforms.iter(ecs) {
            if let Some(model) =
                self.interpolation
                    .model(entity, transform.model, reset || transform.is_changed())
            {
                transforms.push(TransformDelta { entity, model });
            }
        }
        if reset {
            self.dirty_meshes.extend(self.meshes.iter(ecs));
            states.reserve(self.dirty_meshes.len());
        } else {
            self.collect_changes(ecs, &mut states);
        }
        for &entity in &self.dirty_meshes {
            if let Some(renderer) = ecs.get::<MeshRenderer>(entity) {
                if let Some(proxy) = mesh_proxy(ecs, entity, renderer, store) {
                    states.push(RenderStateDelta::UpsertMesh(entity, proxy));
                } else if !reset {
                    states.push(RenderStateDelta::RemoveMesh(entity));
                }
            }
        }
        for (entity, light) in effective_changes(
            ecs,
            &mut self.lights,
            reset,
            &self.dirty_gates,
            &mut self.removed,
        ) {
            if active(ecs, entity) {
                states.push(RenderStateDelta::UpsertLight(entity, light.0));
            } else if !reset {
                states.push(RenderStateDelta::RemoveLight(entity));
            }
        }
        for (entity, env) in effective_changes(
            ecs,
            &mut self.environments,
            reset,
            &self.dirty_gates,
            &mut self.removed,
        ) {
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
        (transforms, states)
    }
}

fn mesh_proxy(
    ecs: &EcsWorld,
    entity: Entity,
    renderer: &MeshRenderer,
    store: &AssetStore,
) -> Option<MeshProxyDesc> {
    let enabled = active(ecs, entity) && ecs.get::<Visibility>(entity).is_none_or(|v| v.0);
    let (mesh, materials, skin, visible) = if let Some(binding) = ecs.get::<MeshBinding>(entity) {
        (
            binding.mesh_uid()?,
            binding
                .materials()
                .iter()
                .map(|id| id.map(|id| store.material_handle(id)))
                .collect(),
            binding.1.clone(),
            enabled,
        )
    } else {
        // Only direct procedural geometry can render before the first demand pass.
        // A logical model must wait for the selected tier's committed binding.
        let table = ecs.get_resource::<MeshDescriptors>()?;
        if !table.geometry_only(renderer.handle()) {
            return None;
        }
        let mesh = table.key(renderer.handle())?.uid;
        let authored = table.list(renderer).map_or(&[][..], |a| a.as_ref());
        let gameplay = ecs
            .get::<InstanceMaterialOverrides>(entity)
            .map_or(&[][..], |g| g.0.as_slice());
        let materials = if authored.is_empty() && gameplay.is_empty() {
            Vec::new()
        } else {
            store
                .get_mesh_by_uid(mesh)
                .map_or_else(Vec::new, |(_, geometry)| {
                    geometry
                        .resolved_materials(authored, gameplay, 0)
                        .into_iter()
                        .map(|id| id.map(|id| store.material_handle(id)))
                        .collect()
                })
        };
        (
            mesh,
            materials,
            ecs.get::<super::skinning::SkinPose>(entity).cloned(),
            enabled && ecs.get::<Lod>(entity).is_none(),
        )
    };
    let definition = ecs
        .get_resource::<MeshDescriptors>()
        .and_then(|t| t.get(renderer.handle()));
    let binding = ecs.get::<MeshBinding>(entity);
    let source = super::driven::lod::Source {
        // CellMembership exists on ordinary single-tier meshes as well.
        // FixedBounds describes the LOD reference, not render mobility.
        cell: ecs
            .get::<crate::scene::streaming::CellMembership>(entity)
            .map(|c| c.0.0),
        model: renderer.handle().rule_source(),
        cluster_disabled: definition.is_some_and(|d| !d.cluster_rendering),
        center: ecs
            .get::<crate::scene::streaming::WorldBounds>(entity)
            .map(|b| b.center),
        committed: binding.map_or(0, MeshBinding::committed_level),
        selection: None,
        payload: binding.and_then(|b| b.2.clone()),
    };
    Some(MeshProxyDesc {
        source,
        skin,
        skin_mode: ecs
            .get::<crate::animation::SkinPart>(entity)
            .map_or_else(Default::default, |part| part.skin_mode),
        morph: ecs.get::<crate::animation::MorphWeights>(entity).cloned(),
        mesh: store.mesh_handle(mesh),
        materials,
        visible,
        cast_shadow: renderer.cast_shadow(),
        receive_shadow: renderer.receive_shadow(),
        lightmap: ecs.get::<Lightmap>(entity).copied(),
        reflection_plane: ecs.get::<PlanarReflection>(entity).map(|r| r.plane),
        render_layer_mask: renderer.render_layer_mask,
        custom_data: ecs
            .get::<RenderCustomData>(entity)
            .map_or([[0.; 4]; 2], |v| v.0),
    })
}

/// Extracts transforms and render state using the tick of the previous
/// extraction, independently of intermediate schedule or editor operations.
pub fn extract_world_delta(world: &mut World, store: &AssetStore) -> SceneDelta {
    // Standalone tools can extract immediately after an edit, without a frame schedule.
    StreamingActivitySystem(&mut world.ecs);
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
        global_params: world.effective_global_params(),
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
    pub model: Affine3,
    // Populated only when a visible draw is built. Hiding, translation,
    // material edits and mesh switches leave an existing result reusable.
    normal_to_world: Option<Mat3>,
    pub world_center: [f32; 3],
    pub world_extent: [f32; 3],
    pub bounds_valid: bool,
    pub bounds_mesh_version: u64,
    moving: bool,
    pub desc: MeshProxyDesc,
}

#[cfg(test)]
thread_local! {
    static NORMAL_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Factor M^-T into cofactors and a signed multiplier. Scale out the largest
/// entry before forming products so uniform changes of units cannot overflow
/// or underflow the determinant. Reject poorly conditioned maps using
/// rcond_inf(A) = |det(A)| / (||A||_inf * ||adj(A)||_inf).
fn normal_factors(linear: Mat3) -> Option<(Mat3, f32)> {
    if !linear.is_finite() {
        return None;
    }
    let abs = linear.abs();
    let scale = abs.x_axis.max(abs.y_axis).max(abs.z_axis).max_element();
    if !scale.recip().is_finite() {
        return None;
    }
    let a = linear / scale;
    let (x, y, z) = (a.x_axis, a.y_axis, a.z_axis);
    let cof = Mat3::from_cols(y.cross(z), z.cross(x), x.cross(y));
    let det = x.dot(cof.x_axis);
    let norm = (x.abs() + y.abs() + z.abs()).max_element();
    let adj_norm = (cof.abs().transpose() * Vec3::ONE).max_element();
    if det.abs() <= 8. * f32::EPSILON * norm * adj_norm {
        return None;
    }
    let factor = det.recip() / scale;
    (factor.abs() * adj_norm)
        .is_finite()
        .then_some((cof, factor))
}

pub(crate) fn invertible(linear: Mat3) -> bool {
    normal_factors(linear).is_some()
}

fn normal_matrix(linear: Mat3) -> Mat3 {
    #[cfg(test)]
    NORMAL_EVALUATIONS.set(NORMAL_EVALUATIONS.get() + 1);
    normal_factors(linear).map_or(Mat3::IDENTITY, |(cof, factor)| cof * factor)
}

impl ScenePrimitive {
    fn draw_item(
        &mut self,
        mut materials: Vec<Option<AssetHandle<ResolvedMaterialV2>>>,
    ) -> crate::render::pbr::PbrDrawItem {
        materials.clone_from(&self.desc.materials);
        crate::render::pbr::PbrDrawItem {
            source: {
                let mut source = self.desc.source.clone();
                if self.moving || self.desc.skin.is_some() || self.desc.morph.is_some() {
                    source.cell = None;
                }
                source
            },
            skin: self.desc.skin.clone(),
            skin_mode: self.desc.skin_mode,
            morph: self.desc.morph.clone(),
            object_key: self.object_key,
            model: self.model.into(),
            normal_to_world: Mat4::from_mat3(
                *self
                    .normal_to_world
                    .get_or_insert_with(|| normal_matrix(self.model.matrix3)),
            ),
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
            if let Some((center, extent)) = compute_world_aabb(self.model.into(), min, max) {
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
    pub transforms: HashMap<Entity, Affine3>,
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
    moving: Vec<Entity>,
    snapshot_indices: Vec<Option<usize>>,
    spare: Option<(std::sync::Arc<[super::pbr::PbrDrawItem]>, Vec<usize>)>,
    cached_ranges: Option<std::sync::Arc<super::driven::ranges::Ranges>>,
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
            moving: Vec::new(),
            snapshot_indices: Vec::new(),
            spare: None,
            cached_ranges: None,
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
        self.snapshot_indices.clear();
        for prim in &mut self.primitives {
            self.snapshot_indices
                .push(prim.desc.visible.then_some(visible.len()));
            if prim.desc.visible {
                visible.push(prim.draw_item(Vec::new()));
            }
        }
        let items: std::sync::Arc<[_]> = visible.into();
        self.cached_draw_items = Some(std::sync::Arc::clone(&items));
        items
    }

    pub(super) fn source_ranges(
        &mut self,
        objects: &[super::pbr::PbrDrawItem],
    ) -> std::sync::Arc<super::driven::ranges::Ranges> {
        self.cached_ranges
            .get_or_insert_with(|| {
                let mut ranges = super::driven::ranges::Ranges::default();
                for (i, item) in objects.iter().enumerate() {
                    ranges.add(
                        i as u32,
                        &item.source,
                        item.world_center.into(),
                        item.world_extent.into(),
                        item.bounds_valid && item.source.payload.is_none(),
                    );
                }
                std::sync::Arc::new(ranges)
            })
            .clone()
    }

    pub fn apply_delta(&mut self, delta: SceneDelta) -> Result<()> {
        ensure(self.world == delta.world, "World / RenderScene mismatch")?;
        let mut primitives_changed = false;
        let mut changed_poses = Vec::new();
        let mut static_change = false;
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
        // Only entities that actually moved leave static Cell filtering.
        // Rejoining a stationary Cell recomputes both bounds from current data.
        for e in self.moving.drain(..) {
            if let Some(&slot) = self.entity_to_slot.get(&e) {
                self.primitives[slot as usize].moving = false;
                changed_poses.push(slot as usize);
                static_change = true;
            }
        }
        for t in delta.transforms {
            self.transforms.insert(t.entity, t.model);
            if let Some(&slot) = self.entity_to_slot.get(&t.entity)
                && let Some(prim) = self.primitives.get_mut(slot as usize)
            {
                if prim.model != t.model && prim.desc.source.cell.is_some() {
                    prim.moving = true;
                    self.moving.push(t.entity);
                }
                if prim.model.matrix3 != t.model.matrix3 {
                    prim.normal_to_world = None;
                }
                prim.model = t.model;
                prim.refresh_bounds(&self.assets);
                changed_poses.push(slot as usize);
                static_change |= prim.desc.source.cell.is_some();
            }
            if let Some(proxy) = self.lights.get_mut(&t.entity) {
                proxy.model = t.model.into();
            }
        }
        for state in delta.render_states {
            match state {
                RenderStateDelta::UpsertMesh(e, desc) => {
                    if let Some(&slot) = self.entity_to_slot.get(&e) {
                        let prim = &mut self.primitives[slot as usize];
                        let mesh_changed = prim.desc.mesh != desc.mesh;
                        prim.desc = desc;
                        if mesh_changed {
                            prim.refresh_bounds(&self.assets);
                        }
                    } else {
                        let mut prim = ScenePrimitive {
                            entity: e,
                            object_key: e.to_bits(),
                            model: self.transforms.get(&e).copied().unwrap_or_default(),
                            normal_to_world: None,
                            world_center: [0.0; 3],
                            world_extent: [0.0; 3],
                            bounds_valid: false,
                            bounds_mesh_version: 0,
                            moving: false,
                            desc,
                        };
                        prim.refresh_bounds(&self.assets);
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
                    let model = self.transforms.get(&e).copied().unwrap_or_default().into();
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
        if primitives_changed || static_change {
            self.cached_ranges = None;
        }
        if primitives_changed {
            self.spare = None;
            // Membership or a material changed. Rebuild the visible slot map
            // with this snapshot even when the number of visible rows is equal.
            let mut next = 0;
            self.snapshot_indices.clear();
            for p in &self.primitives {
                self.snapshot_indices.push(p.desc.visible.then(|| {
                    let i = next;
                    next += 1;
                    i
                }));
            }
        } else if !changed_poses.is_empty()
            && let Some(mut current) = self.cached_draw_items.take()
        {
            changed_poses.sort_unstable();
            changed_poses.dedup();
            let mut edits = changed_poses.clone();
            let mut next = if std::sync::Arc::get_mut(&mut current).is_some() {
                self.spare = None;
                current
            } else {
                let buffer = if let Some((mut spare, old)) = self.spare.take()
                    && std::sync::Arc::get_mut(&mut spare).is_some()
                {
                    edits.extend(old);
                    edits.sort_unstable();
                    edits.dedup();
                    spare
                } else {
                    current.iter().cloned().collect::<Vec<_>>().into()
                };
                self.spare = Some((current, changed_poses));
                buffer
            };
            let rows = std::sync::Arc::get_mut(&mut next).unwrap();
            for slot in edits {
                if let Some(i) = self.snapshot_indices[slot] {
                    let item = &mut rows[i];
                    *item = self.primitives[slot].draw_item(std::mem::take(&mut item.materials));
                }
            }
            self.cached_draw_items = Some(next);
        }
        if primitives_changed && let Some(mut previous) = self.cached_draw_items.take() {
            // An in-flight frame owns its immutable snapshot until the renderer
            // drops it. Reuse only exclusive storage of the right visible size.
            if let Some(items) = std::sync::Arc::get_mut(&mut previous) {
                if items.len() == self.primitives.iter().filter(|p| p.desc.visible).count() {
                    let visible = self.primitives.iter_mut().filter(|p| p.desc.visible);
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
mod volume_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::{EcsWorldExt, Tick};
    use crate::fileloader::cooked::{MeshAsset, MeshVertex, SubMesh};
    use crate::fileloader::uid::AssetUid;
    use crate::scene::{Pose, hierarchy::propagate_transforms};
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
            hybrid: None,
            binding: None,
            morph_targets: None,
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
            let e = world
                .ecs
                .spawn((
                    Light(LightData::default()),
                    Environment::default(),
                    DataLayerMembership { layer_ids: layers },
                ))
                .id();
            MeshRenderer::install_geometry(
                &mut world.ecs,
                e,
                crate::scene::components::MeshRendererSpec::new(mesh.uid),
            )
            .unwrap();
            e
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
                    Pose {
                        translation: [tx, 0.0, 0.0],
                        scale: [2.0, 1.0, 1.0],
                        ..Default::default()
                    },
                )
                .unwrap();
            let mut spec = crate::scene::components::MeshRendererSpec::new(mesh_h.uid);
            spec.render_layer_mask = layer;
            MeshRenderer::install_geometry(&mut world.ecs, e, spec).unwrap();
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
                Pose {
                    translation: [20.0, 2.0, -3.0],
                    scale: [4.0, 2.0, 2.0],
                    ..Default::default()
                },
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
    fn affine_late_draw_keeps_normals_off_transform_deltas_and_reuses_translation() {
        NORMAL_EVALUATIONS.set(0);
        let mut world = World::new(WorldId(2));
        let assets = AssetStore::default();
        let mesh = AssetUid::deterministic("test.sync", "affine");
        assets.upsert_mesh(mesh, Arc::new(test_mesh([1., -2., 0.], [3., 4., 1.])));
        let mut scene = RenderScene::new(world.id);
        let base = Pose {
            rotation: [0.3, -0.1, 0.7],
            scale: [-1., 2., 4.],
            ..Default::default()
        };
        let parent = world.ecs.spawn(base).id();
        let local = Pose {
            rotation: [0.2, 0.8, -0.5],
            scale: [3., 1., 2.],
            ..Default::default()
        };
        let map = Lightmap {
            texture: AssetUid::deterministic("test.sync", "chart"),
            uv_transform: [1., 1., 0., 0.],
            scale: 1.,
            dual_state: true,
            baked_model: Some((base.matrices().0 * local.matrices().0).to_cols_array()),
        };
        let mirror = PlanarReflection {
            plane: [0., 1., 0., 0.],
        };
        let e = world
            .ecs
            .spawn((crate::scene::Parent(parent), local, map, mirror))
            .id();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let delta = extract_world_delta(&mut world, &assets);
        assert_eq!(delta.transforms.len(), 2);
        assert_eq!(size_of::<TransformDelta>(), size_of::<Entity>() + 48);
        scene.apply_delta(delta).unwrap();
        assert!(scene.primitives.is_empty());
        assert_eq!(size_of_val(&scene.transforms[&e]), 48);
        assert_eq!(NORMAL_EVALUATIONS.get(), 0);
        world.ecs.entity_mut(e).insert(Visibility(false));
        MeshRenderer::install_geometry(
            &mut world.ecs,
            e,
            crate::scene::components::MeshRendererSpec::new(mesh),
        )
        .unwrap();
        let delta = extract_world_delta(&mut world, &assets);
        assert!(delta.transforms.is_empty());
        scene.apply_delta(delta).unwrap();
        assert!(scene.draw_items_snapshot().is_empty());
        assert_eq!(NORMAL_EVALUATIONS.get(), 0);
        world.ecs.get_mut::<Visibility>(e).unwrap().0 = true;
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let initial = scene.draw_items_snapshot();
        assert_eq!(initial[0].lightmap, Some(map));
        assert_eq!(initial[0].reflection_plane, Some(mirror.plane));
        assert!(map.applies_to(initial[0].model));
        assert_eq!(NORMAL_EVALUATIONS.get(), 1);
        let reference = base.matrices().0 * local.matrices().0;
        assert!(initial[0].model.abs_diff_eq(reference, 1e-5));
        let normal = reference.inverse().transpose();
        for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
            assert!(
                initial[0]
                    .normal_to_world
                    .transform_vector3(axis)
                    .abs_diff_eq((normal * axis.extend(0.)).truncate(), 1e-5)
            );
        }
        assert!(initial[0].cast_shadow);
        assert_eq!(initial[0].normal_to_world.w_axis, glam::Vec4::W);
        assert!(Arc::ptr_eq(&initial, &scene.draw_items_snapshot()));
        world.ecs.get_mut::<Pose>(e).unwrap().translation[0] = 3.;
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let delta = extract_world_delta(&mut world, &assets);
        assert_eq!(delta.transforms.len(), 1);
        scene.apply_delta(delta).unwrap();
        let moved = scene.draw_items_snapshot();
        assert!(!map.applies_to(moved[0].model));
        assert_eq!(moved[0].reflection_plane, Some(mirror.plane));
        assert_ne!(moved[0].world_center, initial[0].world_center);
        assert_eq!(moved[0].normal_to_world, initial[0].normal_to_world);
        assert_eq!(NORMAL_EVALUATIONS.get(), 1);
        drop(moved);

        // An upsert and a transform can arrive in one frame. Reuse the
        // snapshot buffer and recompute exactly once per linear change.
        for (scale, count) in [(2., 2), (2., 2), (0., 3), (0., 3), (-3., 4)] {
            world.ecs.get_mut::<Pose>(e).unwrap().scale[1] = scale;
            world.ecs.get_mut::<Visibility>(e).unwrap().0 = true;
            propagate_transforms(&mut world.ecs, Tick::new(0));
            scene
                .apply_delta(extract_world_delta(&mut world, &assets))
                .unwrap();
            let draws = scene.draw_items_snapshot();
            let draw = &draws[0];
            let expected = if scale == 0. {
                Mat4::IDENTITY
            } else {
                Mat4::from_mat3(Mat3::from_mat4(draw.model.inverse().transpose()))
            };
            assert!(draw.normal_to_world.abs_diff_eq(expected, 1e-5));
            assert_eq!(NORMAL_EVALUATIONS.get(), count);
        }
        eprintln!(
            "normal evaluations: no draw 0, first 1, translation +0, linear +1, unchanged +0, singular +1, unchanged +0, recovered +1"
        );
    }

    #[test]
    fn affine_normals_preserve_tiny_rotations_and_mirrors() {
        let rotation = Mat3::from_rotation_z(0.63) * Mat3::from_rotation_x(-0.42);
        for sign in [1., -1.] {
            let basis = rotation * Mat3::from_diagonal(Vec3::new(sign, 1., 1.));
            for scale in [0.0002, 1e-16, 1e16] {
                let normal = normal_matrix(basis * scale);
                assert!(
                    (normal * scale).abs_diff_eq(basis, 1e-5),
                    "{scale} {normal:?}"
                );
            }
        }
    }

    #[test]
    fn affine_invalid_linear_map_uses_finite_normal_fallback() {
        for x in [0., 1e-12, f32::INFINITY, f32::NAN] {
            assert_eq!(
                normal_matrix(Mat3::from_diagonal(Vec3::new(x, 1., 1.))),
                Mat3::IDENTITY
            );
        }
        for scale in [0.0002, 1., 1e8] {
            let dependent = Mat3::from_cols(Vec3::X, Vec3::X + Vec3::Y * 1e-9, Vec3::Z);
            assert_eq!(normal_matrix(dependent * scale), Mat3::IDENTITY);
        }
    }

    #[test]
    fn direct_pose_delta_reuses_retired_snapshot_and_never_mutates_the_live_one() {
        let mut world = World::new(WorldId(160));
        let assets = AssetStore::default();
        let uid = AssetUid::deterministic("test.sync", "pose_delta");
        assets.upsert_mesh(uid, Arc::new(test_mesh([-0.5; 3], [0.5; 3])));
        let entities = [0, 1, 2].map(|_| {
            let entity = world.ecs.spawn(Pose::default()).id();
            MeshRenderer::install_geometry(
                &mut world.ecs,
                entity,
                crate::scene::components::MeshRendererSpec::new(uid),
            )
            .unwrap();
            entity
        });
        let mut scene = RenderScene::new(WorldId(160));
        let mut read = |world: &mut World| {
            world.ecs.increment_change_tick();
            propagate_transforms(&mut world.ecs, Tick::new(0));
            scene
                .apply_delta(extract_world_delta(world, &assets))
                .unwrap();
            let snapshot = scene.draw_items_snapshot();
            let ranges = scene.source_ranges(&snapshot);
            (snapshot, ranges)
        };
        let (mut current, ranges) = read(&mut world);
        let mut expected = [0.; 3];
        let mut retired = None;
        for frame in 1..=12 {
            let index = frame % 3;
            world
                .ecs
                .get_mut::<Pose>(entities[index])
                .unwrap()
                .translation[0] = frame as f32;
            let (next, source) = read(&mut world);
            assert!(Arc::ptr_eq(&ranges, &source));
            if let Some(ptr) = retired {
                assert_eq!(ptr, next.as_ptr());
            }
            // Extraction order follows the changed entity set, not spawn order.
            // Check identity and all three values in *both* snapshots.
            for (i, entity) in entities.iter().enumerate() {
                let key = entity.to_bits();
                let old = current.iter().find(|o| o.object_key == key).unwrap();
                let new = next.iter().find(|o| o.object_key == key).unwrap();
                assert_eq!(old.world_center[0], expected[i], "live frame {frame} {key}");
                if i == index {
                    expected[i] = frame as f32;
                }
                assert_eq!(new.world_center[0], expected[i], "next frame {frame} {key}");
            }
            retired = Some(current.as_ptr());
            current = next;
        }
        world.ecs.entity_mut(entities[1]).insert(Visibility(false));
        let (fewer, updated) = read(&mut world);
        assert!(!Arc::ptr_eq(&ranges, &updated));
        assert_eq!(fewer.len(), 2);
        assert_eq!(current.len(), 3);
    }

    #[test]
    fn draw_items_snapshot_reuses_arc_on_static_frames_and_invalidates_on_change() {
        let mut world = World::new(WorldId(2));
        let assets = AssetStore::default();
        use crate::fileloader::world_format::CellId;
        use crate::scene::CellMembership;
        let mesh_uid = AssetUid::deterministic("test.sync", "snap_box");
        let mesh_h = assets.upsert_mesh(mesh_uid, Arc::new(test_mesh([-0.5; 3], [0.5; 3])));

        let e1 = world.ecs.spawn(CellMembership(CellId(9))).id();
        world.ecs.try_insert_component(e1, Pose::default()).unwrap();
        let mut spec = crate::scene::components::MeshRendererSpec::new(mesh_h.uid);
        spec.render_layer_mask = 1;
        MeshRenderer::install_geometry(&mut world.ecs, e1, spec).unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));

        let mut scene = RenderScene::new(WorldId(2));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap1 = scene.draw_items_snapshot();
        assert_eq!(snap1.len(), 1);
        assert_eq!(snap1[0].source.cell, Some(9));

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
                Pose {
                    translation: [3.0, 0.0, 0.0],
                    ..Default::default()
                },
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
        world.ecs.get_mut::<Pose>(e1).unwrap().translation[0] = 5.0;
        propagate_transforms(&mut world.ecs, Tick::new(0));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let snap4 = scene.draw_items_snapshot();
        assert_eq!(snap4.as_ptr(), storage);
        assert_eq!(snap4[0].world_center, [5.0, 0.0, 0.0]);
        assert_eq!(snap4[0].source.cell, None);
        world.ecs.entity_mut(e1).insert(CellMembership(CellId(12)));
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert_eq!(scene.draw_items_snapshot()[0].source.cell, Some(12));
        world.ecs.entity_mut(e1).remove::<CellMembership>();
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        assert_eq!(scene.draw_items_snapshot()[0].source.cell, None);
        assert_eq!(snap2[0].world_center, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn removed_components_of_one_despawn_emit_one_removal_even_if_the_slot_is_reused() {
        let mut world = World::new(WorldId(77));
        let assets = AssetStore::default();
        let renderer = crate::scene::components::MeshRendererSpec::new(
            crate::fileloader::uid::builtin_uids::cube_mesh(),
        );
        let old = world
            .ecs
            .spawn((
                Pose::default(),
                Visibility(true),
                Light(LightData::default()),
                Environment::default(),
                crate::scene::streaming::SourceActivity(true),
            ))
            .id();
        MeshRenderer::install_geometry(&mut world.ecs, old, renderer.clone()).unwrap();
        propagate_transforms(&mut world.ecs, Tick::new(0));
        let mut scene = RenderScene::new(world.id);
        scene
            .apply_delta(extract_world_delta(&mut world, &assets))
            .unwrap();
        let slot = world.ecs.despawn_no_free(old).unwrap();
        let replacement = world.ecs.spawn_at(slot, ()).unwrap().id();
        MeshRenderer::install_geometry(&mut world.ecs, replacement, renderer).unwrap();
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

        let parent = world.ecs.spawn(Pose::default()).id();
        let child = world
            .ecs
            .spawn(Pose {
                translation: [1.0, 0.0, 0.0],
                ..Default::default()
            })
            .id();
        MeshRenderer::install_geometry(
            &mut world.ecs,
            child,
            crate::scene::components::MeshRendererSpec::new(mesh_h.uid),
        )
        .unwrap();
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
