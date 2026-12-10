use crate::ecs::{Ecs, Entity, Schedule};
use crate::foundation::math::{Vec3, normalize};
use crate::foundation::{
    CameraPose, Error, PipelineId, Result, TargetId, Transform, WorldId, ensure,
};
use std::collections::{HashMap, HashSet};

mod frame;
mod graph;
pub mod graphics;
pub mod pbr;
pub use frame::{Frame, RenderPass, RenderTarget, TargetKind, Vertex};

pub fn render_frame(
    number: u64,
    scenes: &mut HashMap<WorldId, RenderScene>,
    extracted: Vec<(ExtractedScene, Vec<RenderCamera>)>,
    pipelines: &HashMap<PipelineId, RenderPipeline>,
    targets: &HashMap<TargetId, RenderTarget>,
) -> Result<Frame> {
    let mut frame = Frame {
        number,
        ..Frame::default()
    };
    for (snapshot, cameras) in extracted {
        let scene = scenes
            .entry(snapshot.world)
            .or_insert_with(|| RenderScene::new(snapshot.world));
        scene.extract(snapshot)?;
        let rendered = scene.render(number, &cameras, pipelines, targets)?;
        frame.passes.extend(rendered.passes);
        frame.pbr_passes.extend(rendered.pbr_passes);
    }
    frame.validate()?;
    Ok(frame)
}

#[derive(Clone, Copy)]
pub struct RenderObject {
    pub transform: Transform,
    pub primitive: u8,
    pub color: [f32; 4],
}
#[derive(Clone)]
pub struct ExtractedScene {
    pub world: WorldId,
    pub objects: Vec<(Entity, RenderObject)>,
    pub materials: HashMap<Entity, pbr::Material>,
}
#[derive(Clone)]
pub struct RenderCamera {
    pub pose: CameraPose,
    pub pipeline: PipelineId,
    pub target: TargetId,
}
#[derive(Clone)]
pub struct RenderPipeline {
    pub id: PipelineId,
    pub clear: [f32; 4],
    pub kind: RenderPipelineKind,
}

#[derive(Clone, Copy)]
pub enum RenderPipelineKind {
    Legacy,
    ForwardPbr,
}
pub struct RenderScene {
    pub world: WorldId,
    pub ecs: Ecs,
    mapping: HashMap<Entity, Entity>,
    materials: HashMap<Entity, pbr::Material>,
    systems: Schedule,
}
#[derive(Clone, Copy)]
struct Visible(bool);
impl RenderScene {
    pub fn new(world: WorldId) -> Self {
        let mut systems = Schedule::default();
        systems.add("render visibility", |ecs, _| {
            let visible: Vec<_> = ecs
                .query::<RenderObject>()
                .map(|(e, o)| (e, o.transform.valid()))
                .collect();
            for (e, v) in visible {
                ecs.insert(e, Visible(v)).expect("live render entity");
            }
        });
        Self {
            world,
            ecs: Ecs::default(),
            mapping: HashMap::new(),
            materials: HashMap::new(),
            systems,
        }
    }
    pub fn extract(&mut self, mut snapshot: ExtractedScene) -> Result<()> {
        ensure(self.world == snapshot.world, "World / RenderScene mismatch")?;
        let live: HashSet<_> = snapshot.objects.iter().map(|(e, _)| *e).collect();
        ensure(
            snapshot.materials.is_empty()
                || (snapshot.materials.len() == live.len()
                    && snapshot.materials.keys().all(|id| live.contains(id))),
            "PBR scene requires a material for every object",
        )?;
        let removed: Vec<_> = self
            .mapping
            .keys()
            .filter(|e| !live.contains(e))
            .copied()
            .collect();
        for e in removed {
            let render_entity = self.mapping.remove(&e).expect("mapped entity");
            self.ecs.despawn(render_entity)?;
        }
        self.materials.clear();
        for (source, object) in snapshot.objects {
            let target = *self
                .mapping
                .entry(source)
                .or_insert_with(|| self.ecs.spawn());
            self.ecs.insert(target, object)?;
            if let Some(material) = snapshot.materials.remove(&source) {
                self.materials.insert(target, material);
            }
        }
        self.systems.run(&mut self.ecs, 0.);
        Ok(())
    }
    pub fn render(
        &self,
        number: u64,
        cameras: &[RenderCamera],
        pipelines: &HashMap<PipelineId, RenderPipeline>,
        targets: &HashMap<TargetId, RenderTarget>,
    ) -> Result<Frame> {
        let mut frame = Frame {
            number,
            ..Frame::default()
        };
        for camera in cameras {
            ensure(camera.pose.valid(), "invalid render camera")?;
            let pipeline = pipelines
                .get(&camera.pipeline)
                .ok_or_else(|| Error("RenderPipeline missing".into()))?;
            let target = *targets
                .get(&camera.target)
                .ok_or_else(|| Error("RenderTarget missing".into()))?;
            if matches!(pipeline.kind, RenderPipelineKind::ForwardPbr) {
                let mut objects = Vec::new();
                for (entity, object, visible) in self.ecs.query2::<RenderObject, Visible>() {
                    if visible.0 {
                        let material = self.materials.get(&entity).ok_or_else(|| {
                            Error("ForwardPbr requires a material for every visible object".into())
                        })?;
                        objects.push(pbr::PbrObject {
                            transform: object.transform,
                            primitive: object.primitive,
                            material: material.clone(),
                        });
                    }
                }
                frame.pbr_passes.push(pbr::PbrPass {
                    target,
                    clear: pipeline.clear,
                    camera: camera.pose,
                    objects,
                });
                continue;
            }
            let aspect = target.width as f32 / target.height.max(1) as f32;
            let projection = camera.pose.projection(aspect);
            let light_direction = normalize(Vec3::new(-0.4, 0.8, 0.6));
            let mut vertices = Vec::new();
            for (_, object, visible) in self.ecs.query2::<RenderObject, Visible>() {
                if !visible.0 {
                    continue;
                }
                let (model, normal_to_world) = object.transform.matrices();
                for (point, normal) in geometry(object.primitive) {
                    let position = model.transform_point3(Vec3::from_array(point));
                    let normal =
                        normalize(normal_to_world.transform_vector3(Vec3::from_array(normal)));
                    let light = 0.28 + 0.72 * normal.dot(light_direction).max(0.);
                    vertices.push(Vertex {
                        clip: projection.project(position).to_array(),
                        color: [
                            object.color[0] * light,
                            object.color[1] * light,
                            object.color[2] * light,
                            object.color[3],
                        ],
                    });
                }
            }
            frame.passes.push(RenderPass {
                target,
                clear: pipeline.clear,
                vertices,
            });
        }
        frame.validate()?;
        Ok(frame)
    }
}
fn geometry(primitive: u8) -> Vec<([f32; 3], [f32; 3])> {
    primitive_faces(primitive)
        .into_iter()
        .flat_map(|(n, p)| [0, 1, 2, 0, 2, 3].map(|i| (p[i], n)))
        .collect()
}

fn primitive_faces(primitive: u8) -> Vec<([f32; 3], [[f32; 3]; 4])> {
    if primitive == 1 {
        vec![(
            [0., 1., 0.],
            [
                [-0.5, 0., -0.5],
                [-0.5, 0., 0.5],
                [0.5, 0., 0.5],
                [0.5, 0., -0.5],
            ],
        )]
    } else {
        vec![
            (
                [0., 0., 1.],
                [
                    [-0.5, -0.5, 0.5],
                    [0.5, -0.5, 0.5],
                    [0.5, 0.5, 0.5],
                    [-0.5, 0.5, 0.5],
                ],
            ),
            (
                [0., 0., -1.],
                [
                    [0.5, -0.5, -0.5],
                    [-0.5, -0.5, -0.5],
                    [-0.5, 0.5, -0.5],
                    [0.5, 0.5, -0.5],
                ],
            ),
            (
                [1., 0., 0.],
                [
                    [0.5, -0.5, 0.5],
                    [0.5, -0.5, -0.5],
                    [0.5, 0.5, -0.5],
                    [0.5, 0.5, 0.5],
                ],
            ),
            (
                [-1., 0., 0.],
                [
                    [-0.5, -0.5, -0.5],
                    [-0.5, -0.5, 0.5],
                    [-0.5, 0.5, 0.5],
                    [-0.5, 0.5, -0.5],
                ],
            ),
            (
                [0., 1., 0.],
                [
                    [-0.5, 0.5, 0.5],
                    [0.5, 0.5, 0.5],
                    [0.5, 0.5, -0.5],
                    [-0.5, 0.5, -0.5],
                ],
            ),
            (
                [0., -1., 0.],
                [
                    [-0.5, -0.5, -0.5],
                    [0.5, -0.5, -0.5],
                    [0.5, -0.5, 0.5],
                    [-0.5, -0.5, 0.5],
                ],
            ),
        ]
    }
}
