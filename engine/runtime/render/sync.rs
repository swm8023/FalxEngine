use crate::ecs::Entity;
use crate::fileloader::cooked::{
    IblAsset, LightData, Lightmap, MaterialAsset, MeshAsset, ReflectionProbe,
};
use crate::foundation::math::Mat4;
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, WorldId, ensure};
use crate::scene::{
    AssetHandle, AssetStore, Environment, Light, MeshRenderer, Visibility, World, WorldTransform,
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
    pub materials: Vec<Option<AssetHandle<MaterialAsset>>>,
    pub visible: bool,
    pub cast_shadow: bool,
    pub receive_shadow: bool,
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    pub reflection_plane: Option<[f32; 4]>,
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
}

#[derive(Clone)]
pub struct SceneDelta {
    pub world: WorldId,
    pub reset: bool,
    pub assets: AssetStore,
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
/// `SparseSet` component change ticks and removal logs.
pub fn extract_world_delta(world: &mut World, store: &AssetStore) -> SceneDelta {
    let reset = world.needs_full_sync;
    let since = if reset { 0 } else { world.last_sync_tick };
    let mut transforms = Vec::new();
    let mut render_states = Vec::new();

    if reset {
        for (e, wt) in world.ecs.query::<WorldTransform>() {
            transforms.push(TransformDelta {
                entity: e,
                model: wt.model,
                normal_to_world: wt.normal_to_world,
            });
        }
        for (e, mr) in world.ecs.query::<MeshRenderer>() {
            let visible = world.ecs.get::<Visibility>(e).is_none_or(|v| v.0);
            render_states.push(RenderStateDelta::UpsertMesh(
                e,
                MeshProxyDesc {
                    skin: world.ecs.get::<super::skinning::SkinPose>(e).cloned(),
                    mesh: mr.mesh,
                    materials: mr.materials.clone(),
                    visible,
                    cast_shadow: mr.cast_shadow,
                    receive_shadow: mr.receive_shadow,
                    lightmap: mr.lightmap,
                    reflection_plane: mr.reflection_plane,
                },
            ));
        }
        for (e, l) in world.ecs.query::<Light>() {
            render_states.push(RenderStateDelta::UpsertLight(e, l.0));
        }
        for (e, env) in world.ecs.query::<Environment>() {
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
        let _ = world.ecs.take_removed::<MeshRenderer>();
        let _ = world.ecs.take_removed::<Light>();
        let _ = world.ecs.take_removed::<Environment>();
        let _ = world.ecs.take_removed::<Visibility>();
        world.needs_full_sync = false;
    } else {
        // Bucket 1: WorldTransform changes only.
        for (e, wt) in world.ecs.query_changed::<WorldTransform>(since) {
            transforms.push(TransformDelta {
                entity: e,
                model: wt.model,
                normal_to_world: wt.normal_to_world,
            });
        }

        // Bucket 2: RenderState changes & removals.
        for e in world.ecs.take_removed::<MeshRenderer>() {
            render_states.push(RenderStateDelta::RemoveMesh(e));
        }
        let mut dirty_meshes = HashSet::new();
        dirty_meshes.extend(
            world.ecs.query_changed::<super::skinning::SkinPose>(since).map(|(e, _)| e),
        );
        dirty_meshes.extend(world.ecs.take_removed::<super::skinning::SkinPose>());
        for (e, _) in world.ecs.query_changed::<MeshRenderer>(since) {
            dirty_meshes.insert(e);
        }
        for (e, _) in world.ecs.query_changed::<Visibility>(since) {
            if world.ecs.get::<MeshRenderer>(e).is_some() {
                dirty_meshes.insert(e);
            }
        }
        for e in dirty_meshes {
            if let Some(mr) = world.ecs.get::<MeshRenderer>(e) {
                let visible = world.ecs.get::<Visibility>(e).is_none_or(|v| v.0);
                render_states.push(RenderStateDelta::UpsertMesh(
                    e,
                    MeshProxyDesc {
                        skin: world.ecs.get::<super::skinning::SkinPose>(e).cloned(),
                        mesh: mr.mesh,
                        materials: mr.materials.clone(),
                        visible,
                        cast_shadow: mr.cast_shadow,
                        receive_shadow: mr.receive_shadow,
                        lightmap: mr.lightmap,
                        reflection_plane: mr.reflection_plane,
                    },
                ));
            }
        }

        for e in world.ecs.take_removed::<Light>() {
            render_states.push(RenderStateDelta::RemoveLight(e));
        }
        for (e, l) in world.ecs.query_changed::<Light>(since) {
            render_states.push(RenderStateDelta::UpsertLight(e, l.0));
        }

        for e in world.ecs.take_removed::<Environment>() {
            render_states.push(RenderStateDelta::RemoveEnvironment(e));
        }
        for (e, env) in world.ecs.query_changed::<Environment>(since) {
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

    world.last_sync_tick = world.ecs.tick();
    world.ecs.advance_tick();

    SceneDelta {
        world: world.id,
        reset,
        assets: store.clone(),
        transforms,
        render_states,
    }
}

#[derive(Clone)]
pub struct MeshProxy {
    pub model: Mat4,
    pub normal_to_world: Mat4,
    pub desc: MeshProxyDesc,
}

#[derive(Clone, Copy)]
pub struct LightProxy {
    pub model: Mat4,
    pub data: LightData,
}

/// Persistent render-side scene storing proxies synchronized via two-bucket `SceneDelta`s.
pub struct RenderScene {
    pub world: WorldId,
    pub transforms: HashMap<Entity, (Mat4, Mat4)>,
    pub meshes: HashMap<Entity, MeshProxy>,
    pub lights: HashMap<Entity, LightProxy>,
    pub environments: HashMap<Entity, EnvironmentProxyDesc>,
    pub assets: AssetStore,
}

impl RenderScene {
    pub fn new(world: WorldId) -> Self {
        Self {
            world,
            transforms: HashMap::new(),
            meshes: HashMap::new(),
            lights: HashMap::new(),
            environments: HashMap::new(),
            assets: AssetStore::default(),
        }
    }

    pub fn apply_delta(&mut self, delta: SceneDelta) -> Result<()> {
        ensure(self.world == delta.world, "World / RenderScene mismatch")?;
        self.assets = delta.assets;
        if delta.reset {
            self.transforms.clear();
            self.meshes.clear();
            self.lights.clear();
            self.environments.clear();
        }
        for t in delta.transforms {
            self.transforms
                .insert(t.entity, (t.model, t.normal_to_world));
            if let Some(proxy) = self.meshes.get_mut(&t.entity) {
                proxy.model = t.model;
                proxy.normal_to_world = t.normal_to_world;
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
                    self.meshes.insert(
                        e,
                        MeshProxy {
                            model,
                            normal_to_world,
                            desc,
                        },
                    );
                }
                RenderStateDelta::RemoveMesh(e) => {
                    self.meshes.remove(&e);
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
