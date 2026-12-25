use super::{PbrShaders, PipelineExecEnv, ViewBuildContext};
use crate::fileloader::shader::Stage;
use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result};
use crate::render::graph::{
    BufferTag, RenderGraph, ResourceStateFlags as State, RgBufferDesc, RgHandle, TextureTag,
};
use crate::render::pbr::matrix_bytes;
use crate::rhi::{gfx, gpu};

/// Preferred opaque path. The renderer resolves capability and material fallbacks per view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightingPath {
    /// Compatibility path without the compute light grid.
    Forward,
    /// Forward shading with conservative and opaque tile masks.
    TiledForward,
    /// Defer only the primary camera to save transient memory on reflections.
    DeferredPrimary,
    /// Defer opaque and masked surfaces in the primary and planar cameras.
    #[default]
    Deferred,
}

impl LightingPath {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Forward => "forward",
            Self::TiledForward => "tiled_forward",
            Self::DeferredPrimary => "deferred_primary",
            Self::Deferred => "deferred",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value.trim() {
            "forward" => Ok(Self::Forward),
            "tiled_forward" => Ok(Self::TiledForward),
            "deferred_primary" => Ok(Self::DeferredPrimary),
            "deferred" => Ok(Self::Deferred),
            other => Err(Error(format!(
                "invalid lighting_path '{other}' (expected deferred, deferred_primary, tiled_forward, or forward)"
            ))),
        }
    }

    pub(crate) fn deferred(self) -> bool {
        matches!(self, Self::Deferred | Self::DeferredPrimary)
    }
    pub(crate) fn tiled(self) -> bool {
        self != Self::Forward
    }
}

pub(crate) const MAX_MIRRORS: usize = 4;
const TILE_SIZE: u32 = 16;

pub(crate) struct TileProgram {
    pipeline: gpu::ComputePipeline,
    layout: gpu::BindGroupLayout,
    bindings: Vec<crate::fileloader::shader::Binding>,
}
impl TileProgram {
    pub(crate) fn new(
        device: &dyn gpu::Device,
        shaders: PbrShaders<'_>,
        pipelines: &mut super::PipelineCache,
    ) -> Result<Self> {
        let variant = shaders
            .library
            .shaders
            .iter()
            .flat_map(|s| s.variants.iter())
            .find(|v| v.role == "build_light_tiles")
            .ok_or_else(|| Error("missing build_light_tiles".into()))?;
        let stage = shaders.stage(variant, Stage::Compute)?;
        let module = pipelines.get_or_create_shader_module(
            device,
            "Build 16x16 light tiles",
            &stage,
            [TILE_SIZE, TILE_SIZE, 1],
        )?;
        let entries: Vec<_> =
            crate::fileloader::shader_v2::effective_layout_groups_v2(&variant.role, &variant.bindings)
                [0]
                .iter()
                .map(crate::render::shader::effective_to_gpu_layout_entry)
                .collect();
        let layout = device.bind_group_layout(&entries)?;
        let pipeline = device.compute_pipeline(&gpu::ComputePipelineDesc {
            label: "Build 16x16 light tiles",
            shader: stage.as_gpu(&module),
            layout: std::slice::from_ref(&layout),
            workgroup_size: [TILE_SIZE, TILE_SIZE, 1],
        })?;
        Ok(Self {
            pipeline,
            layout,
            bindings: variant.bindings.clone(),
        })
    }
}

pub type LightGrid = RgHandle<BufferTag>;
#[derive(Clone, Copy)]
pub struct PrimaryTiles(pub Option<LightGrid>);

pub(crate) fn schedule<'g, 'e>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
    view: &mut ViewBuildContext<'_>,
    name: &str,
    size: [u32; 2],
    depth: RgHandle<TextureTag>,
    vp: Mat4,
    uniform: gfx::Buffer,
) -> Result<Option<LightGrid>> {
    if !view.prepared.lighting.tiled() || view.lights.punctual.is_empty() {
        return Ok(None);
    }
    let inverse = view
        .resources
        .uniform(view.device, &matrix_bytes(vp.inverse()))?;
    let [x, y] = size.map(|v| v.div_ceil(TILE_SIZE));
    let grid = graph.create_buffer(
        name,
        RgBufferDesc::new((u64::from(x) * u64::from(y) + 1) * 8)
            .with_extra_usage(gpu::BufferUsage::STORAGE),
    );
    let mut p = graph.add_compute_pass(name);
    let depth = p.read_texture(depth, State::SHADER_READ_CS);
    let dst = p.write_buffer(grid, State::STORAGE_WRITE_CS);
    p.execute(move |ctx| {
        let group = ctx.build_named_bind_group(
            |env| {
                let program = env.pipelines.tile_program()?;
                Ok((&program.layout, &program.bindings))
            },
            |res, _, binder| {
                binder.bind_external_buffer("view", &uniform);
                binder.bind_external_buffer("inverse_vp", &inverse);
                binder.bind_texture("depth", res.texture_srv(depth)?);
                binder.bind_buffer_slice("tiles", res.buffer_write(dst)?);
                Ok(())
            },
        )?;
        let (cs, env) = ctx.split_compute_and_env()?;
        cs.set_pipeline(&env.pipelines.tile_program()?.pipeline);
        cs.set_bind_group(0, &group);
        cs.dispatch([x, y, 1]);
        Ok(())
    });
    Ok(Some(grid))
}
