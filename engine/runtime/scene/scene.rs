use crate::ecs::{
    BevyChildren, ChildOf, Component, EcsWorld, EcsWorldExt, Entity, Schedule, Tick,
    WorldInstanceId, ecs_stage,
};
use crate::fileloader::cooked::{
    AnimationClipAsset, IblAsset, LightData, Lightmap, MeshAsset, ReflectionProbe,
    ResolvedMaterialV2, SceneAsset,
};
use crate::foundation::math::Mat4;
use crate::foundation::{
    CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use std::collections::HashMap;

pub mod animation;
pub mod assets;
pub mod hierarchy;
pub mod lifecycle;

pub use crate::render::material::{DynamicMaterial, ParamHandle};
pub use assets::{AssetHandle, AssetStore};
pub use lifecycle::{
    AssetBudgetConfig, AssetGroupProgress, AssetLease, AssetLifecycleEntry, AssetLifecycleManager,
    AssetLoadMode, AssetResidencyState, GpuResidencyEvent, LifecycleAction, LifecycleStats,
    SoftAssetRef,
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
}

impl World {
    pub fn new(id: WorldId) -> Self {
        Self {
            post_process: Default::default(),
            bypass_post_process: false,
            global_params: GlobalRenderParams::default(),
            id,
            instance_id: WorldInstanceId::next(),
            ecs: EcsWorld::new(),
            systems: Schedule::default(),
            #[cfg(feature = "ecs-monitor")]
            monitor: None,
            views: Vec::new(),
            last_sync_tick: Tick::new(0),
            needs_full_sync: true,
            source_id_to_entity: HashMap::new(),
        }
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
        ecs_stage!(
            self,
            "step_animations",
            animation::step_animations(&mut self.ecs, store, dt)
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
        if cfg!(target_os = "android") && world.post_process.enabled() {
            log::info!(
                "Post-processing bypassed on Android Vulkan: compatibility mode. Project settings retained."
            );
        }
        let mut id_map = HashMap::with_capacity(scene.entities.len());
        let mut cameras = Vec::new();
        let mut main_camera = None;

        for row in &scene.entities {
            let e = crate::fileloader::cooked::RenderBundle::project(row)?;
            let entity = world
                .ecs
                .spawn((
                    Name(e.name.clone()),
                    LocalTransform(e.transform),
                    Visibility(e.visible),
                ))
                .id();
            id_map.insert(e.id, entity);
            row.install(&mut world.ecs, entity)?;

            if let Some(mr) = &e.mesh_renderer {
                let mesh = store.mesh_handle(mr.mesh);
                let materials = mr
                    .materials
                    .iter()
                    .map(|opt| opt.map(|uid| store.material_handle(uid)))
                    .collect();
                world.ecs.try_insert_component(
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
                world.ecs.try_insert_component(entity, Light(light))?;
            }
            if let Some(env) = e.environment {
                world.ecs.try_insert_component(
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
                world.ecs.try_insert_component(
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
                world.ecs.try_insert_component(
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

        for e in &scene.entities {
            if let Some(parent_id) = e.require::<crate::ecs::fields::Hierarchy>()?.parent {
                let child = id_map[&e.id];
                let parent = id_map[&parent_id];
                world.set_parent(child, parent)?;
            }
        }

        let main_cam = match main_camera {
            Some(c) => c,
            None => {
                let c = world
                    .ecs
                    .spawn((
                        Name("MainCamera".into()),
                        LocalTransform(Transform::default()),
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
        world.source_id_to_entity = id_map;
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
