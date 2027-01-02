use crate::foundation::{Error, PipelineId, Result, TargetId, WorldId, ensure};
use std::collections::HashMap;

mod baked_light_occlusion;
pub(crate) mod draw_resources;
#[path = "features/features.rs"]
pub mod features;
mod frame;
#[path = "graph/graph.rs"]
pub mod graph;
pub mod graphics;
mod light_budget;
#[path = "material/material.rs"]
pub mod material;
pub mod pbr;
#[path = "pipeline/pipeline.rs"]
pub mod pipeline;
mod post_process;
#[path = "resource/resource.rs"]
pub mod resource;
#[path = "scene_draw/scene_draw.rs"]
pub mod scene_draw;
#[path = "shader/shader.rs"]
pub mod shader;
pub mod skinning;
mod sun_cascades;
pub mod sync;
#[path = "view/view.rs"]
pub mod view;

pub use baked_light_occlusion::{BakedLightOccluderGpu, BakedLightOcclusion, MAX_BAKED_OCCLUDERS};
pub use features::tiles::LightingPath;
pub use frame::{Frame, RenderTarget, TargetKind};
pub use pipeline::lighting::{
    LightGridStatus, LightingDiagnostics, LightingFallback, OpaqueLightingPath,
};
pub use post_process::{ExposureMode, PostProcessSettings, RenderQualitySettings};
pub use sun_cascades::SunCascades;
pub use sync::{
    EnvironmentProxyDesc, LightProxy, MeshProxyDesc, RenderCamera, RenderScene, RenderStateDelta,
    SceneDelta, ScenePrimitive, TransformDelta, compute_world_aabb, extract_world_delta,
};

/// GBuffer / Material debug visualization modes (`deferred_lighting.wesl` `debug_mode.x = 0..8`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u32)]
pub enum DebugViewMode {
    #[default]
    Lit = 0,
    BaseColor = 1,
    Normal = 2,
    Roughness = 3,
    Metallic = 4,
    Ao = 5,
    Emissive = 6,
    ShadingModel = 7,
    Velocity = 8,
}

impl DebugViewMode {
    pub fn parse(name: &str) -> Result<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "lit" | "default" | "none" => Ok(Self::Lit),
            "base_color" | "albedo" => Ok(Self::BaseColor),
            "normal" | "world_normal" => Ok(Self::Normal),
            "roughness" => Ok(Self::Roughness),
            "metallic" => Ok(Self::Metallic),
            "ao" | "occlusion" => Ok(Self::Ao),
            "emissive" => Ok(Self::Emissive),
            "shading_model" => Ok(Self::ShadingModel),
            "velocity" | "motion" => Ok(Self::Velocity),
            other => Err(Error(format!("unknown debug view mode '{other}'"))),
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lit => "lit",
            Self::BaseColor => "base_color",
            Self::Normal => "normal",
            Self::Roughness => "roughness",
            Self::Metallic => "metallic",
            Self::Ao => "ao",
            Self::Emissive => "emissive",
            Self::ShadingModel => "shading_model",
            Self::Velocity => "velocity",
        }
    }
}

#[derive(Clone)]
pub struct RenderPipeline {
    pub id: PipelineId,
    pub clear: [f32; 4],
    pub shadow_map_size: u32,
    /// Local lights per camera. The primary directional light has its own slot.
    pub max_lights: u32,
    // Native players clone pipelines into each frame sent to the render thread.
    light_warnings: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

/// Projects and packages without an explicit budget retain the old shader limit.
pub const fn default_max_lights() -> u32 {
    pbr::MAX_PUNCTUAL_LIGHTS as u32
}

impl RenderPipeline {
    pub fn forward_pbr(id: PipelineId) -> Self {
        Self {
            id,
            clear: [0.055, 0.072, 0.10, 1.0],
            shadow_map_size: 2048,
            max_lights: default_max_lights(),
            light_warnings: Default::default(),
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
        ui_passes: Vec::new(),
    };
    for (delta, cameras) in extracted {
        let view_layers = delta.view_layers;
        let scene = scenes
            .entry(delta.world)
            .or_insert_with(|| RenderScene::new(delta.world));
        {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "Render::ApplySceneDelta", number);
            scene.apply_delta(delta)?;
        }
        let objects = {
            crate::profile_scope!(crate::profiler::MODULE_CPU, "Render::CullingAndCollect", number);
            scene.draw_items_snapshot()
        };
        for camera in &cameras {
            ensure(camera.pose.valid(), "invalid render camera")?;
            let pipeline = pipelines
                .get(&camera.pipeline)
                .ok_or_else(|| Error("RenderPipeline missing".into()))?;
            let target = *targets
                .get(&camera.target)
                .ok_or_else(|| Error("RenderTarget missing".into()))?;

            // Surface shading, shadow layout and local fog must see the same ordered set.
            let lights = pipeline.select_lights(camera, target, &scene.lights);

            frame.pbr_passes.push(pbr::PbrPass {
                view_layers,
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
                global_params: camera.global_params,
                custom_post_passes: camera.custom_post_passes.clone(),
                baked_light_occlusion: scene.baked_light_occlusion.clone(),
                lights,
                objects: std::sync::Arc::clone(&objects),
                assets: scene.assets.clone(),
            });
        }
    }
    frame.validate()?;
    Ok(frame)
}
