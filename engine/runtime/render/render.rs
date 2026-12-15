use crate::foundation::{Error, PipelineId, Result, TargetId, WorldId, ensure};
use std::collections::HashMap;

pub mod cache;
pub(crate) mod draw_resources;
#[path = "features/features.rs"]
pub mod features;
mod frame;
#[path = "graph/graph.rs"]
pub mod graph;
pub mod graphics;
pub mod pbr;
#[path = "pipeline/pipeline.rs"]
pub mod pipeline;
mod post_process;
#[path = "scene_draw/scene_draw.rs"]
pub mod scene_draw;
pub mod sync;
pub mod skinning;

pub use frame::{Frame, RenderTarget, TargetKind};
pub use post_process::{ExposureMode, PostProcessSettings};
pub use sync::{
    EnvironmentProxyDesc, LightProxy, MeshProxyDesc, RenderCamera, RenderScene, RenderStateDelta,
    SceneDelta, ScenePrimitive, TransformDelta, compute_world_aabb, extract_world_delta,
};

#[derive(Clone)]
pub struct RenderPipeline {
    pub id: PipelineId,
    pub clear: [f32; 4],
    pub shadow_map_size: u32,
}

impl RenderPipeline {
    pub fn forward_pbr(id: PipelineId) -> Self {
        Self {
            id,
            clear: [0.055, 0.072, 0.10, 1.0],
            shadow_map_size: 2048,
        }
    }
}

pub fn render_frame(
    number: u64,
    scenes: &mut HashMap<WorldId, RenderScene>,
    extracted: Vec<(SceneDelta, Vec<RenderCamera>)>,
    pipelines: &HashMap<PipelineId, RenderPipeline>,
    targets: &HashMap<TargetId, RenderTarget>,
) -> Result<Frame> {
    crate::profile_set_frame!(number);
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Render::Frame", number);
    let mut frame = Frame {
        number,
        pbr_passes: Vec::new(),
    };
    for (delta, cameras) in extracted {
        let scene = scenes
            .entry(delta.world)
            .or_insert_with(|| RenderScene::new(delta.world));
        {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "Render::ApplySceneDelta", number);
            scene.apply_delta(delta)?;
        }
        for camera in &cameras {
            ensure(camera.pose.valid(), "invalid render camera")?;
            let pipeline = pipelines
                .get(&camera.pipeline)
                .ok_or_else(|| Error("RenderPipeline missing".into()))?;
            let target = *targets
                .get(&camera.target)
                .ok_or_else(|| Error("RenderTarget missing".into()))?;

            let objects = {
                crate::profile_scope!(crate::profiler::MODULE_CPU, "Render::CullingAndCollect", number);
                scene
                    .primitives
                    .iter()
                    .filter(|prim| prim.desc.visible)
                    .map(|prim| pbr::PbrDrawItem {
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
                        world_center: prim.world_center,
                        world_extent: prim.world_extent,
                        bounds_valid: prim.bounds_valid,
                    })
                    .collect()
            };

            let lights = scene
                .lights
                .values()
                .map(|l| pbr::PbrLight {
                    model: l.model,
                    data: l.data,
                })
                .collect();

            frame.pbr_passes.push(pbr::PbrPass {
                orthographic_height: camera.orthographic_height,
                post_process: camera.post_process,
                view_key: camera.view_key,
                dt: camera.dt,
                target,
                clear: pipeline.clear,
                camera: camera.pose,
                exposure: camera.exposure,
                shadow_map_size: pipeline.shadow_map_size,
                environment: scene.active_environment(),
                lights,
                objects,
                assets: scene.assets.clone(),
            });
        }
    }
    frame.validate()?;
    Ok(frame)
}
