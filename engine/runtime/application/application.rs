use crate::ecs::Entity;
use crate::fileloader::SceneData;
use crate::foundation::{CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId};
use crate::render::{
    ExtractedScene, Frame, RenderCamera, RenderObject, RenderPipeline, RenderPipelineKind,
    RenderScene, RenderTarget, TargetKind, pbr::Material, render_frame,
};
use crate::scene::{Camera, GameView, Mesh, Primitive, Viewport, World};
use std::collections::{BTreeMap, HashMap};

#[cfg(all(target_arch = "wasm32", feature = "wgpu-backend"))]
pub mod browser;

pub struct Application {
    pub worlds: BTreeMap<WorldId, World>,
    pub render_scenes: HashMap<WorldId, RenderScene>,
    pub pipelines: HashMap<PipelineId, RenderPipeline>,
    pub targets: HashMap<TargetId, RenderTarget>,
    materials: HashMap<WorldId, HashMap<Entity, Material>>,
    number: u64,
}
impl Default for Application {
    fn default() -> Self {
        Self {
            worlds: BTreeMap::new(),
            render_scenes: HashMap::new(),
            pipelines: HashMap::from([PipelineId(1), PipelineId(2)].map(|id| {
                (
                    id,
                    RenderPipeline {
                        id,
                        kind: if id == PipelineId(1) {
                            RenderPipelineKind::Legacy
                        } else {
                            RenderPipelineKind::ForwardPbr
                        },
                        clear: [0.055, 0.072, 0.10, 1.],
                    },
                )
            })),
            targets: HashMap::new(),
            materials: HashMap::new(),
            number: 0,
        }
    }
}
impl Application {
    pub fn load_scene(&mut self, scene: &SceneData, width: u32, height: u32) -> Result<()> {
        scene.validate()?;
        let id = WorldId(1);
        let mut world = World::new(id);
        let mut materials = HashMap::new();
        for o in &scene.objects {
            let entity = world.spawn_mesh(
                o.transform,
                Mesh {
                    primitive: if o.primitive == 0 {
                        Primitive::Cube
                    } else {
                        Primitive::Plane
                    },
                    color: o.color,
                },
            )?;
            if let Some(assets) = &scene.assets {
                let material = assets.object_materials.get(&o.id).map_or_else(
                    || default_material(o.color),
                    |name| {
                        let material = &assets.materials[name];
                        Material {
                            shader: material.shader.clone(),
                            base_color: std::array::from_fn(|channel| {
                                material.base_color[channel] * o.color[channel]
                            }),
                            metallic: material.metallic,
                            roughness: material.roughness,
                            texture: material
                                .base_color_texture
                                .as_ref()
                                .map(|name| assets.textures[name].clone()),
                        }
                    },
                );
                materials.insert(entity, material);
            }
        }
        let camera = world.ecs.spawn();
        world.ecs.insert(
            camera,
            Camera {
                pose: scene.camera,
                pipeline: PipelineId(if scene.assets.is_some() { 2 } else { 1 }),
                target: TargetId(1),
            },
        )?;
        world.views.push(GameView {
            id: ViewId(1),
            world: id,
            viewport: Viewport {
                target: TargetId(1),
                width: width.max(1),
                height: height.max(1),
            },
            cameras: vec![camera],
            main_camera: camera,
        });
        world.validate()?;
        self.worlds.clear();
        self.render_scenes.clear();
        self.targets.clear();
        self.materials.clear();
        if scene.assets.is_some() {
            self.materials.insert(id, materials);
        }
        self.worlds.insert(id, world);
        self.render_scenes.insert(id, RenderScene::new(id));
        self.targets.insert(
            TargetId(1),
            RenderTarget {
                id: TargetId(1),
                width: width.max(1),
                height: height.max(1),
                kind: TargetKind::Present,
            },
        );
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
        self.worlds.values().next().and_then(|w| {
            w.views
                .first()
                .and_then(|v| w.ecs.get::<Camera>(v.main_camera).map(|c| c.pose))
        })
    }
    pub fn set_camera(&mut self, pose: CameraPose) -> Result<()> {
        crate::foundation::ensure(pose.valid(), "invalid camera")?;
        for w in self.worlds.values_mut() {
            let cameras: Vec<_> = w.views.iter().map(|v| v.main_camera).collect();
            for e in cameras {
                if let Some(c) = w.ecs.get_mut::<Camera>(e) {
                    c.pose = pose;
                }
            }
        }
        Ok(())
    }
    pub fn game(&mut self, dt: f32) -> Result<Vec<(ExtractedScene, Vec<RenderCamera>)>> {
        let mut extracted = Vec::new();
        for w in self.worlds.values_mut() {
            w.update(dt);
            w.validate()?;
            let objects = w
                .ecs
                .query2::<Transform, Mesh>()
                .map(|(e, t, m)| {
                    (
                        e,
                        RenderObject {
                            transform: *t,
                            primitive: m.primitive as u8,
                            color: m.color,
                        },
                    )
                })
                .collect::<Vec<_>>();
            let materials = self
                .materials
                .get(&w.id)
                .map_or_else(HashMap::new, |materials| {
                    objects
                        .iter()
                        .map(|(entity, object)| {
                            let material = materials
                                .get(entity)
                                .cloned()
                                .unwrap_or_else(|| default_material(object.color));
                            (*entity, material)
                        })
                        .collect()
                });
            let mut cameras = Vec::new();
            for v in &w.views {
                crate::foundation::ensure(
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
                    });
                }
            }
            extracted.push((
                ExtractedScene {
                    world: w.id,
                    objects,
                    materials,
                },
                cameras,
            ));
        }
        Ok(extracted)
    }
    pub fn render(&mut self, extracted: Vec<(ExtractedScene, Vec<RenderCamera>)>) -> Result<Frame> {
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

fn default_material(base_color: [f32; 4]) -> Material {
    Material {
        shader: "engine/lit.shader.toml".into(),
        base_color,
        metallic: 0.0,
        roughness: 0.5,
        texture: None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_scene_multiple_views_and_arbitrary_camera_targets() {
        let mut app = Application::default();
        let scene = SceneData {
            objects: vec![crate::fileloader::ObjectData {
                id: 1,
                name: "cube".into(),
                primitive: 0,
                transform: Transform::default(),
                color: [1.; 4],
            }],
            ..Default::default()
        };
        app.load_scene(&scene, 640, 480).unwrap();
        let w = app.worlds.get_mut(&WorldId(1)).unwrap();
        let other = w.ecs.spawn();
        w.ecs
            .insert(
                other,
                Camera {
                    pose: CameraPose::default(),
                    pipeline: PipelineId(1),
                    target: TargetId(2),
                },
            )
            .unwrap();
        w.views[0].cameras.insert(0, other);
        let mut second = w.views[0].clone();
        second.id = ViewId(2);
        second.viewport.target = TargetId(3);
        w.views.push(second);
        for id in [2, 3] {
            app.targets.insert(
                TargetId(id),
                RenderTarget {
                    id: TargetId(id),
                    width: 128,
                    height: 128,
                    kind: TargetKind::Texture,
                },
            );
        }
        let frame = app.frame(0.).unwrap();
        assert_eq!(
            frame
                .passes
                .iter()
                .map(|p| p.target.id.0)
                .collect::<Vec<_>>(),
            vec![2, 1, 2, 3]
        );
        assert_eq!(app.render_scenes.len(), 1);
        assert_eq!(app.render_scenes[&WorldId(1)].ecs.len(), 1);
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .query::<Mesh>()
            .map(|(e, _)| e)
            .collect::<Vec<_>>()
            .into_iter()
            .for_each(|e| {
                app.worlds
                    .get_mut(&WorldId(1))
                    .unwrap()
                    .ecs
                    .despawn(e)
                    .unwrap();
            });
        assert!(
            app.frame(0.)
                .unwrap()
                .passes
                .iter()
                .all(|p| p.vertices.is_empty())
        );
        assert!(app.render_scenes[&WorldId(1)].ecs.is_empty());
        app.worlds.get_mut(&WorldId(1)).unwrap().views[0]
            .cameras
            .clear();
        assert!(app.frame(0.).is_err());
    }
}
