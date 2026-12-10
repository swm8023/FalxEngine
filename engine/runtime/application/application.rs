use crate::fileloader::cooked::SceneAsset;
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, ViewId, WorldId, ensure};
use crate::render::{
    Frame, RenderCamera, RenderPipeline, RenderScene, RenderTarget, SceneDelta, TargetKind,
    extract_world_delta, render_frame,
};
use crate::scene::{AssetStore, Camera, World};
use std::collections::{BTreeMap, HashMap};

#[cfg(all(target_arch = "wasm32", feature = "wgpu-backend"))]
pub mod browser;

pub struct Application {
    pub assets: AssetStore,
    pub worlds: BTreeMap<WorldId, World>,
    pub render_scenes: HashMap<WorldId, RenderScene>,
    pub pipelines: HashMap<PipelineId, RenderPipeline>,
    pub targets: HashMap<TargetId, RenderTarget>,
    pub active_world: Option<WorldId>,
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
            number: 0,
        }
    }
}

impl Application {
    pub fn load_scene_asset(
        &mut self,
        scene: &SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let id = WorldId(1);
        let target = TargetId(1);
        let world = World::from_scene_asset(
            id,
            scene,
            &self.assets,
            width,
            height,
            target,
            ViewId(1),
        )?;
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
        self.render_scenes.insert(world_id, RenderScene::new(world_id));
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
        self.active_world = Some(id);
        Ok(())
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
        let wid = self.active_world.or_else(|| self.worlds.keys().next().copied())?;
        let w = self.worlds.get(&wid)?;
        w.views
            .first()
            .and_then(|v| w.ecs.get::<Camera>(v.main_camera).map(|c| c.pose))
    }

    pub fn set_camera(&mut self, pose: CameraPose) -> Result<()> {
        ensure(pose.valid(), "invalid camera")?;
        let wid = self.active_world.or_else(|| self.worlds.keys().next().copied());
        if let Some(wid) = wid
            && let Some(w) = self.worlds.get_mut(&wid)
        {
            let cameras: Vec<_> = w.views.iter().map(|v| v.main_camera).collect();
            for e in cameras {
                if let Some(c) = w.ecs.get_mut::<Camera>(e) {
                    c.pose = pose;
                }
            }
        }
        Ok(())
    }

    pub fn game(&mut self, dt: f32) -> Result<Vec<(SceneDelta, Vec<RenderCamera>)>> {
        let mut extracted = Vec::new();
        let active = self.active_world;
        for (&wid, w) in self.worlds.iter_mut() {
            if let Some(a) = active
                && wid != a
            {
                continue;
            }
            w.update(&self.assets, dt);
            w.validate()?;
            let delta = extract_world_delta(w, &self.assets);
            let mut cameras = Vec::new();
            for v in &w.views {
                ensure(
                    self.targets.contains_key(&v.viewport.target),
                    "Viewport target missing",
                )?;
                for e in &v.cameras {
                    let c = w.ecs.get::<Camera>(*e).expect("validated camera");
                    cameras.push(RenderCamera {
                        pose: c.pose,
                        pipeline: c.pipeline,
                        target: if *e == v.main_camera {
                            v.viewport.target
                        } else {
                            c.target
                        },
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
    fn two_bucket_sync_separates_transforms_renderstates_and_orthogonal_asset_hot_swap() {
        let mut app = Application::default();
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/dynamic");
        app.assets
            .upsert_material(mat_uid, Arc::new(MaterialAsset::default_pbr()));

        let scene = SceneAsset {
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
        app.render(d0).unwrap();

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
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .get_mut::<LocalTransform>(cube_entity)
            .unwrap()
            .0
            .translation = [3.0, 0.0, 0.0];
        let d3 = app.game(0.0).unwrap();
        assert_eq!(d3[0].0.transforms.len(), 1);
        assert!(d3[0].0.render_states.is_empty());
        app.render(d3).unwrap();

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
    }
}
