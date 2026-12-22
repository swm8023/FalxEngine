use crate::ecs::EcsWorldExt;
use crate::fileloader::cooked::SceneAsset;
use crate::foundation::{
    CameraPose, Error, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::render::{
    Frame, PostProcessSettings, RenderCamera, RenderPipeline, RenderScene, RenderTarget,
    SceneDelta, TargetKind, extract_world_delta, render_frame,
};
use crate::scene::{AssetStore, Camera, LocalTransform, World};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

#[cfg(any(all(target_arch = "wasm32", feature = "wgpu-backend"), all(windows, feature = "native-editor")))]
pub mod browser;

pub struct Application {
    pub assets: AssetStore,
    pub worlds: BTreeMap<WorldId, World>,
    pub render_scenes: HashMap<WorldId, RenderScene>,
    pub pipelines: HashMap<PipelineId, RenderPipeline>,
    pub targets: HashMap<TargetId, RenderTarget>,
    pub active_world: Option<WorldId>,
    activation: u64,
    last_tick: Option<f64>,
    number: u64,
}

impl Default for Application {
    fn default() -> Self {
        let mut pipelines = HashMap::new();
        pipelines.insert(PipelineId(2), RenderPipeline::forward_pbr(PipelineId(2)));
        Self {
            assets: AssetStore::default(),
            worlds: BTreeMap::new(),
            render_scenes: HashMap::new(),
            pipelines,
            targets: HashMap::new(),
            active_world: None,
            activation: 0,
            last_tick: None,
            number: 0,
        }
    }
}

impl Application {
    pub fn load_scene_asset(&mut self, scene: &SceneAsset, width: u32, height: u32) -> Result<()> {
        let id = WorldId(1);
        let target = TargetId(1);
        let world =
            World::from_scene_asset(id, scene, &self.assets, width, height, target, ViewId(1))?;
        self.worlds.clear();
        self.render_scenes.clear();
        self.targets.clear();
        self.worlds.insert(id, world);
        self.render_scenes.insert(id, RenderScene::new(id));
        self.targets.insert(
            target,
            RenderTarget {
                id: target,
                width: width.max(1),
                height: height.max(1),
                kind: TargetKind::Present,
            },
        );
        self.active_world = Some(id);
        self.last_tick = None;
        Ok(())
    }

    pub fn load_world_in_slot(
        &mut self,
        world_id: WorldId,
        scene: &SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let target = TargetId(1);
        let world = World::from_scene_asset(
            world_id,
            scene,
            &self.assets,
            width,
            height,
            target,
            ViewId(world_id.0),
        )?;
        self.worlds.insert(world_id, world);
        self.render_scenes
            .insert(world_id, RenderScene::new(world_id));
        self.targets.entry(target).or_insert(RenderTarget {
            id: target,
            width: width.max(1),
            height: height.max(1),
            kind: TargetKind::Present,
        });
        Ok(())
    }

    pub fn set_active_world(&mut self, id: WorldId) -> Result<()> {
        ensure(self.worlds.contains_key(&id), "world not found")?;
        if self.active_world != Some(id) {
            self.activation = self.activation.wrapping_add(1);
            self.last_tick = None;
        }
        self.active_world = Some(id);
        Ok(())
    }

    pub fn set_post_process(
        &mut self,
        id: WorldId,
        settings: PostProcessSettings,
        bypass: bool,
    ) -> Result<()> {
        settings.validate()?;
        let world = self
            .worlds
            .get_mut(&id)
            .ok_or_else(|| Error("world not found".into()))?;
        if world.bypass_post_process != bypass && self.active_world == Some(id) {
            self.activation = self.activation.wrapping_add(1);
        }
        world.post_process = settings;
        world.bypass_post_process = bypass;
        Ok(())
    }

    /// Keep ECS identity and animation state during interactive transforms.
    pub fn update_transform(
        &mut self,
        id: WorldId,
        source: u32,
        transform: Transform,
    ) -> Result<()> {
        ensure(transform.valid(), "invalid transform")?;
        let world = self
            .worlds
            .get_mut(&id)
            .ok_or_else(|| Error("world not found".into()))?;
        let entity = *world
            .source_id_to_entity
            .get(&source)
            .ok_or_else(|| Error(format!("entity {source} not found")))?;
        world
            .ecs
            .try_insert_component(entity, LocalTransform(transform))
    }

    /// Convert host monotonic seconds to a simulation step. Treat suspended
    /// tabs, breakpoints and minimized windows as cuts, not giant motions.
    pub fn elapsed_seconds(&mut self, now: f64) -> f32 {
        let Some(previous) = self.last_tick.replace(now) else {
            return 1. / 60.;
        };
        let elapsed = now - previous;
        if elapsed > 0. && elapsed <= 0.5 {
            elapsed as f32
        } else {
            self.activation = self.activation.wrapping_add(1);
            1. / 60.
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        for t in self
            .targets
            .values_mut()
            .filter(|t| t.kind == TargetKind::Present)
        {
            t.width = width.clamp(1, 8192);
            t.height = height.clamp(1, 8192);
        }
        for world in self.worlds.values_mut() {
            for v in &mut world.views {
                if let Some(t) = self.targets.get(&v.viewport.target) {
                    v.viewport.width = t.width;
                    v.viewport.height = t.height;
                }
            }
        }
    }

    pub fn camera_pose(&self) -> Option<CameraPose> {
        let wid = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied())?;
        let w = self.worlds.get(&wid)?;
        w.views
            .first()
            .and_then(|v| w.ecs.get::<Camera>(v.main_camera).map(|c| c.pose))
    }

    /// Invalidate temporal colour, motion and exposure histories across a hard cut.
    pub fn camera_cut(&mut self) {
        self.activation = self.activation.wrapping_add(1);
    }

    pub fn set_orthographic_height(&mut self, height: Option<f32>) -> Result<()> {
        ensure(
            height.is_none_or(|h| h.is_finite() && h > 0.),
            "invalid orthographic height",
        )?;
        let view = self
            .active_world
            .and_then(|id| self.worlds.get_mut(&id))
            .and_then(|world| world.views.first_mut())
            .ok_or_else(|| Error("active viewport missing".into()))?;
        let cut = view.orthographic_height.is_some() != height.is_some();
        view.orthographic_height = height;
        if cut {
            self.camera_cut();
        }
        Ok(())
    }

    pub fn set_camera(&mut self, pose: CameraPose) -> Result<()> {
        ensure(pose.valid(), "invalid camera")?;
        let wid = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied());
        if let Some(wid) = wid
            && let Some(w) = self.worlds.get_mut(&wid)
        {
            let cameras: Vec<_> = w.views.iter().map(|v| v.main_camera).collect();
            for e in cameras {
                if let Some(mut c) = w.ecs.get_mut::<Camera>(e) {
                    c.pose = pose;
                }
            }
        }
        Ok(())
    }

    pub fn set_frame_number(&mut self, number: u64) {
        self.number = number;
    }

    pub fn game(&mut self, dt: f32) -> Result<Vec<(SceneDelta, Vec<RenderCamera>)>> {
        crate::profile_set_frame!(self.number);
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Tick", self.number);
        ensure(dt.is_finite() && dt >= 0., "invalid frame interval")?;
        let mut extracted = Vec::new();
        let active = self.active_world;
        for (&wid, w) in self.worlds.iter_mut() {
            if let Some(a) = active
                && wid != a
            {
                continue;
            }
            {
                crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::WorldUpdate", self.number);
                w.update(&self.assets, dt);
                w.validate()?;
            }
            let delta = {
                crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::SceneSync", self.number);
                extract_world_delta(w, &self.assets)
            };
            let mut cameras = Vec::new();
            for v in &w.views {
                ensure(
                    self.targets.contains_key(&v.viewport.target),
                    "Viewport target missing",
                )?;
                for e in &v.cameras {
                    let c = w.ecs.get::<Camera>(*e).expect("validated camera");
                    let target = if *e == v.main_camera {
                        v.viewport.target
                    } else {
                        c.target
                    };
                    // `w.instance_id` uniquely identifies each World instance across reloads
                    // even when `WorldId` is reused.
                    let mut hash = DefaultHasher::new();
                    (wid, w.instance_id, self.activation, v.id, e, target).hash(&mut hash);
                    let orthographic_height = if *e == v.main_camera {
                        v.orthographic_height
                    } else {
                        None
                    };
                    let mut post_process = if cfg!(target_os = "android") || w.bypass_post_process {
                        PostProcessSettings::default()
                    } else {
                        w.post_process
                    };
                    if orthographic_height.is_some() {
                        // A parallel projection has no finite lens or camera ray origin.
                        // Skip perspective-only effects without altering the scene settings.
                        post_process.dof = false;
                        // Reprojection packs previous view depth as clip.w, constant in ortho.
                        post_process.taa = false;
                        post_process.ssr = false;
                        post_process.fog = false;
                        post_process.dust_intensity = 0.;
                        post_process.exterior_density = 0.;
                        post_process.motion_blur = false;
                    }
                    cameras.push(RenderCamera {
                        orthographic_height,
                        post_process,
                        view_key: hash.finish(),
                        dt,
                        pose: c.pose,
                        pipeline: c.pipeline,
                        target,
                        exposure: c.exposure,
                    });
                }
            }
            extracted.push((delta, cameras));
        }
        Ok(extracted)
    }

    pub fn render(&mut self, extracted: Vec<(SceneDelta, Vec<RenderCamera>)>) -> Result<Frame> {
        let frame = render_frame(
            self.number,
            &mut self.render_scenes,
            extracted,
            &self.pipelines,
            &self.targets,
        )?;
        self.render_scenes
            .retain(|id, _| self.worlds.contains_key(id));
        self.number += 1;
        Ok(frame)
    }

    pub fn frame(&mut self, dt: f32) -> Result<Frame> {
        let data = self.game(dt)?;
        self.render(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        cooked::{MaterialAsset, MeshRendererData, SceneEntityData},
        uid::{AssetUid, builtin_uids},
    };
    use crate::foundation::Transform;
    use crate::scene::{LocalTransform, Visibility};
    use std::sync::Arc;

    #[test]
    fn orthographic_height_is_temporary_and_local_to_a_view() {
        let mut app = Application::default();
        let mut scene = SceneAsset::default();
        scene.post_process.taa = true;
        scene.post_process.ao = true;
        scene.post_process.dof = true;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let perspective = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(perspective.orthographic_height, None);
        assert!(app.set_orthographic_height(Some(f32::NAN)).is_err());
        assert!(app.set_orthographic_height(Some(0.)).is_err());
        app.set_orthographic_height(Some(4.)).unwrap();
        let ortho = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(ortho.orthographic_height, Some(4.));
        assert!(!ortho.post_process.dof && !ortho.post_process.taa);
        assert_eq!(ortho.post_process.ao, perspective.post_process.ao);
        assert_ne!(ortho.view_key, perspective.view_key);
        app.load_world_in_slot(WorldId(2), &scene, 640, 480)
            .unwrap();
        app.set_active_world(WorldId(2)).unwrap();
        assert_eq!(
            app.frame(0.).unwrap().pbr_passes[0].orthographic_height,
            None
        );
        app.set_active_world(WorldId(1)).unwrap();
        assert_eq!(
            app.frame(0.).unwrap().pbr_passes[0].orthographic_height,
            Some(4.)
        );
        app.set_orthographic_height(None).unwrap();
        let restored = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(restored.orthographic_height, None);
        assert_eq!(restored.post_process, perspective.post_process);
    }

    #[test]
    fn per_view_settings_history_and_realtime_intervals() {
        let mut app = Application::default();
        let main = WorldId(1);
        let preview = WorldId(2);
        let mut scene = SceneAsset::default();
        scene.post_process.taa = true;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let initial = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(initial.post_process.taa, !cfg!(target_os = "android"));
        let mut values = scene.post_process;
        values.history_weight = 0.8;
        app.set_post_process(main, values, false).unwrap();
        let invalid = PostProcessSettings {
            history_weight: f32::NAN,
            ..values
        };
        assert!(app.set_post_process(main, invalid, false).is_err());
        assert_eq!(app.worlds[&main].post_process, values);
        assert_eq!(app.elapsed_seconds(11.0), 1. / 60.);
        let dt = app.elapsed_seconds(11.025);
        let next = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert_eq!(next.dt, 0.025);
        assert_eq!(next.view_key, initial.view_key);
        assert_eq!(app.elapsed_seconds(21.0), 1. / 60.);
        let resumed = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_ne!(resumed.view_key, next.view_key);
        app.set_post_process(main, values, true).unwrap();
        assert!(!app.frame(dt).unwrap().pbr_passes[0].post_process.enabled());
        assert_eq!(app.worlds[&main].post_process, values);
        app.set_post_process(main, values, false).unwrap();
        let active = app.frame(dt).unwrap().pbr_passes.remove(0);
        app.load_world_in_slot(preview, &SceneAsset::default(), 640, 480)
            .unwrap();
        app.set_active_world(preview).unwrap();
        let asset = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert!(!asset.post_process.enabled());
        assert_ne!(asset.view_key, active.view_key);
        app.set_active_world(main).unwrap();
        let back = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert_ne!(back.view_key, active.view_key);
        assert_eq!(back.post_process, active.post_process);
        app.load_scene_asset(&scene, 640, 480).unwrap();
        assert_ne!(app.frame(dt).unwrap().pbr_passes[0].view_key, back.view_key);
    }

    #[test]
    fn two_bucket_sync_separates_transforms_renderstates_and_orthogonal_asset_hot_swap() {
        let mut app = Application::default();
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/dynamic");
        app.assets
            .upsert_material(mat_uid, Arc::new(MaterialAsset::default_pbr()));

        let scene = SceneAsset {
            lighting_path: Default::default(),
            post_process: Default::default(),
            gameplay: Default::default(),
            name: "SyncTest".into(),
            entities: vec![SceneEntityData {
                id: 1,
                parent: None,
                name: "Cube".into(),
                transform: Transform::default(),
                visible: true,
                mesh_renderer: Some(MeshRendererData {
                    mesh: builtin_uids::cube_mesh(),
                    materials: vec![Some(mat_uid)],
                    cast_shadow: true,
                    receive_shadow: true,
                    lightmap: None,
                    reflection_plane: None,
                    render_layer_mask: crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK,
                }),
                light: None,
                camera: None,
                environment: None,
                animator: None,
            }],
        };
        app.load_scene_asset(&scene, 640, 480).unwrap();

        // Frame 0: initial full sync populates both buckets.
        let d0 = app.game(0.0).unwrap();
        assert!(d0[0].0.reset);
        assert_eq!(d0[0].0.transforms.len(), 2); // Cube + auto MainCamera
        assert_eq!(d0[0].0.render_states.len(), 1);
        let first = app.render(d0).unwrap().pbr_passes.remove(0);

        // Frame 1: nothing changed -> both buckets empty.
        let d1 = app.game(0.0).unwrap();
        assert!(!d1[0].0.reset);
        assert!(d1[0].0.transforms.is_empty());
        assert!(d1[0].0.render_states.is_empty());
        app.render(d1).unwrap();

        // Frame 2: hot-swap material asset in place -> ZERO entity dirties in SceneDelta!
        let mut updated_mat = MaterialAsset::default_pbr();
        updated_mat.roughness = 0.85;
        app.assets.upsert_material(mat_uid, Arc::new(updated_mat));
        let d2 = app.game(0.0).unwrap();
        assert!(d2[0].0.transforms.is_empty());
        assert!(d2[0].0.render_states.is_empty());
        let (ver, live) = app.assets.get_material_by_uid(mat_uid).unwrap();
        assert_eq!(ver, 2);
        assert!((live.roughness - 0.85).abs() < 1e-6);
        app.render(d2).unwrap();

        // Frame 3: mutate ONLY LocalTransform -> ONLY Transform bucket fires, RenderState empty!
        let cube_entity = app.worlds[&WorldId(1)].source_id_to_entity[&1];
        let moved = Transform {
            translation: [3.0, 0., 0.],
            ..Default::default()
        };
        app.update_transform(WorldId(1), 1, moved).unwrap();
        let d3 = app.game(0.0).unwrap();
        assert_eq!(d3[0].0.transforms.len(), 1);
        assert!(d3[0].0.render_states.is_empty());
        let after = app.render(d3).unwrap().pbr_passes.remove(0);
        assert_eq!(first.view_key, after.view_key);
        assert_eq!(first.objects[0].object_key, after.objects[0].object_key);
        assert_ne!(first.objects[0].model, after.objects[0].model);

        // Frame 4: mutate Visibility -> ONLY RenderState bucket fires, Transform empty!
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .get_mut::<Visibility>(cube_entity)
            .unwrap()
            .0 = false;
        let d4 = app.game(0.0).unwrap();
        assert!(d4[0].0.transforms.is_empty());
        assert_eq!(d4[0].0.render_states.len(), 1);
        let frame = app.render(d4).unwrap();
        assert!(frame.pbr_passes[0].objects.is_empty());

        // A replacement in the same ECS slot has no matching previous transform.
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        let mesh = ecs
            .get::<crate::scene::MeshRenderer>(cube_entity)
            .unwrap()
            .clone();
        let next_slot = ecs.despawn_no_free(cube_entity).unwrap();
        let replacement = ecs
            .spawn_at(next_slot, (LocalTransform(moved), mesh))
            .unwrap()
            .id();
        assert_eq!(replacement.index(), cube_entity.index());
        assert_ne!(replacement, cube_entity);
        let replaced = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(first.view_key, replaced.view_key);
        assert_ne!(first.objects[0].object_key, replaced.objects[0].object_key);
    }
}
