use crate::ecs::{Ecs, Entity, Schedule};
use crate::foundation::{
    CameraPose, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Primitive {
    Cube = 0,
    Plane = 1,
}
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mesh {
    pub primitive: Primitive,
    pub color: [f32; 4],
}
#[derive(Debug, Clone, Copy)]
pub struct Camera {
    pub pose: CameraPose,
    pub pipeline: PipelineId,
    pub target: TargetId,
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
}
pub struct World {
    pub id: WorldId,
    pub ecs: Ecs,
    pub systems: Schedule,
    pub views: Vec<GameView>,
}
impl World {
    pub fn new(id: WorldId) -> Self {
        Self {
            id,
            ecs: Ecs::default(),
            systems: Schedule::default(),
            views: Vec::new(),
        }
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
    pub fn update(&mut self, dt: f32) {
        self.systems.run(&mut self.ecs, dt);
    }
    pub fn spawn_mesh(&mut self, transform: Transform, mesh: Mesh) -> Result<Entity> {
        ensure(transform.valid(), "invalid transform")?;
        ensure(
            mesh.color
                .iter()
                .all(|v| v.is_finite() && (0. ..=1.).contains(v)),
            "invalid material color",
        )?;
        let e = self.ecs.spawn();
        self.ecs.insert(e, transform)?;
        self.ecs.insert(e, mesh)?;
        Ok(e)
    }
}
