use super::{PipelineExecEnv, ViewBuildContext, common};
use crate::foundation::math::Mat4;
use crate::foundation::{Error, Result};
use crate::render::graph::{
    BufferTag, GpuUniform, RenderGraph, RgBufferDesc, RgHandle, RgPassParams,
    SystemShaderContract, TextureTag,
};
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

#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct InverseVpGpu {
    pub inverse_vp: [[f32; 4]; 4],
}

#[derive(RgPassParams)]
struct BuildLightTilesParams {
    #[rg(uniform_pod = crate::render::features::ViewGpu, name = "view")]
    view: gfx::Buffer,
    #[rg(uniform_pod = InverseVpGpu, name = "inverse_vp")]
    inverse_vp: gfx::Buffer,
    #[rg(read_cs, name = "depth")]
    depth: RgHandle<TextureTag>,
    #[rg(storage_write, name = "tiles")]
    tiles: RgHandle<BufferTag>,
}

pub const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "build_light_tiles",
        collect_bindings: BuildLightTilesParams::collect_schema,
        keywords: &[],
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
    let tile_key = view.shader_index.compute_key("build_light_tiles", &[])?;
    let inverse = view.resources.uniform_pod(
        view.device,
        &InverseVpGpu {
            inverse_vp: vp.inverse().to_cols_array_2d(),
        },
    )?;
    let [x, y] = size.map(|v| v.div_ceil(TILE_SIZE));
    let grid = graph.create_buffer(
        name,
        RgBufferDesc::new((u64::from(x) * u64::from(y) + 1) * 8)
            .with_extra_usage(gpu::BufferUsage::STORAGE),
    );
    common::add_compute_pass(
        graph,
        name,
        BuildLightTilesParams {
            view: uniform,
            inverse_vp: inverse,
            depth,
            tiles: grid,
        },
        [x, y, 1],
        move |env| env.pipelines.compute_groups(&tile_key),
    )?;
    Ok(Some(grid))
}
