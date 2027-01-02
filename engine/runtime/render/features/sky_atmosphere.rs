//! Spherical atmosphere on the main view. All tables store radiance per unit
//! solar illuminance or transmittance. Exposure stays in the post color chain.
use super::{
    DEPTH, FrameGlobals, PipelineExecEnv, PipelineKey, SCENE_COLOR, SceneTextures, ShaderIndex,
    StencilMode, SystemPipelineState, ViewBuildContext, common, post::PostChainState,
};
use crate::foundation::{
    Result,
    math::{Mat4, Vec3},
};
use crate::render::{
    PostProcessSettings,
    graph::{
        AttachmentAccess, GpuUniform, HistoryFallback, HistoryReuseMode, RenderGraph,
        ResourceStateFlags, RgHandle, RgPassParams, RgTextureDesc, SystemShaderContract,
        TextureTag,
    },
};
use crate::rhi::{gfx, gpu};
use std::collections::HashSet;

type Texture = RgHandle<TextureTag>;

// Kilometres, consistent with the scattering coefficients in sky_atmosphere.wesl.
const GROUND_KM: f64 = 6360.0;

// The directional light inspector stores tan(angular diameter / 2). The
// shadow filter uses this slope directly. The disc shader needs radians.
fn solar_angular_radius(slope: f32) -> f32 {
    if slope > 0. {
        slope.atan().clamp(0.0001, 0.5)
    } else {
        0.00465
    }
}

#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
struct SkyGpu {
    up_height: [f32; 4],
    sun_radius: [f32; 4],
    light_air: [f32; 4],
    medium: [f32; 4],
    ground: [f32; 4],
    ray_center: [f32; 4],
    ray_x: [f32; 4],
    ray_y: [f32; 4],
}

#[derive(RgPassParams)]
struct TransmittanceParams {
    #[rg(uniform_pod = SkyGpu)]
    atmosphere: gfx::Buffer,
}

#[derive(RgPassParams)]
struct ScatterParams {
    #[rg(nested)]
    base: TransmittanceParams,
    #[rg(sampler)]
    sky_sampler: gfx::Sampler,
    #[rg(read_ps)]
    transmittance_lut: Texture,
}

#[derive(RgPassParams)]
struct ViewParams {
    #[rg(nested)]
    scatter: ScatterParams,
    #[rg(read_ps)]
    multiscatter_lut: Texture,
}

#[derive(RgPassParams)]
struct BackgroundParams {
    #[rg(nested)]
    scatter: ScatterParams,
    #[rg(read_ps)]
    sky_view_lut: Texture,
}

#[derive(RgPassParams)]
struct AerialParams {
    #[rg(nested)]
    sky: BackgroundParams,
    #[rg(read_ps)]
    multiscatter_lut: Texture,
    #[rg(read_ps)]
    scene_color: Texture,
    #[rg(read_ps)]
    depth_tex: Texture,
}

const fn contract<P: RgPassParams>(role: &'static str) -> SystemShaderContract {
    SystemShaderContract {
        role,
        collect_bindings: P::collect_schema,
        keywords: &[],
    }
}

pub(super) const TRANSMITTANCE: SystemShaderContract =
    contract::<TransmittanceParams>("sky_transmittance");
pub(super) const MULTISCATTER: SystemShaderContract = contract::<ScatterParams>("sky_multiscatter");
pub(super) const SKY_VIEW: SystemShaderContract = contract::<ViewParams>("sky_view");
pub(super) const BACKGROUND: SystemShaderContract = contract::<BackgroundParams>("sky_background");
pub(super) const AERIAL: SystemShaderContract = contract::<AerialParams>("sky_aerial");

fn available(index: &ShaderIndex) -> bool {
    // Old shader packages retain the original skybox, including its binding layout.
    [TRANSMITTANCE, MULTISCATTER, SKY_VIEW, BACKGROUND]
        .iter()
        .all(|pass| index.has_builtin(pass.role))
}

fn background_key(index: &ShaderIndex, format: gfx::Format) -> Result<PipelineKey> {
    index.system_key(
        BACKGROUND.role,
        SystemPipelineState {
            color: Some(format),
            depth: Some(DEPTH),
            cull: gfx::CullMode::None,
            blend: gfx::Blend::Replace,
            depth_write: false,
            depth_compare: gfx::DepthCompare::LessEqual,
            stencil: StencilMode::None,
        },
        &[],
    )
}

pub(super) fn warm(
    index: &ShaderIndex,
    format: gfx::Format,
    s: &PostProcessSettings,
    keys: &mut HashSet<PipelineKey>,
) -> Result<()> {
    if available(index) {
        for lut in [TRANSMITTANCE, MULTISCATTER, SKY_VIEW] {
            keys.insert(index.fullscreen_key(lut.role, SCENE_COLOR, &[])?);
        }
        keys.insert(background_key(index, format)?);
        if s.sky_aerial_perspective > 0. && index.has_builtin(AERIAL.role) {
            keys.insert(index.fullscreen_key(AERIAL.role, format, &[])?);
        }
    }
    Ok(())
}

/// Light intensity, view rotation, screen size and exposure do not affect the tables.
/// The view LUT is azimuthally symmetric about the plane through the sun and zenith.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LutKey {
    extinction: [f32; 3],
    albedo: f32,
    phase_g: f32,
    multiple: f32,
    altitude: f32,
    sun_cos: f32,
}

impl LutKey {
    fn new(s: &PostProcessSettings, altitude: f32, sun_cos: f32) -> Self {
        Self {
            extinction: [s.sky_rayleigh, s.sky_mie, s.sky_ozone],
            albedo: s.sky_ground_albedo,
            phase_g: s.sky_mie_g,
            multiple: s.sky_multiple_scattering,
            altitude,
            sun_cos,
        }
    }

    fn reusable(self, previous: Option<Self>) -> [bool; 3] {
        let Some(old) = previous else {
            return [false; 3];
        };
        let transmittance = self.extinction == old.extinction;
        let multiple = transmittance && self.albedo == old.albedo;
        [transmittance, multiple, self == old]
    }
}

#[derive(Clone, Copy)]
pub(crate) struct SkyPlan {
    pub(super) key: LutKey,
    reuse: [bool; 3],
    params: SkyGpu,
    aerial: bool,
}

impl SkyPlan {
    pub(super) fn new(
        view: &ViewBuildContext<'_>,
        vp: Mat4,
        previous: Option<LutKey>,
    ) -> Option<Self> {
        let s = &view.pass.post_process;
        if !s.sky_atmosphere || !available(view.shader_index) {
            return None;
        }
        let [x, y, z] = view.pass.camera.eye.map(|v| f64::from(v) * 0.001);
        let y = GROUND_KM + y - f64::from(s.sky_sea_level) * 0.001;
        let radius = (x * x + y * y + z * z).sqrt();
        let up = Vec3::new(x as f32, y as f32, z as f32).normalize();
        let altitude = ((radius - GROUND_KM) as f32).max(0.001);
        let sun = view.lights.sun_dir;
        let key = LutKey::new(s, altitude, up.dot(sun).clamp(-1., 1.));
        let sun_radius = solar_angular_radius(view.lights.sun_radius);
        let light = view.lights.sun_color * view.pass.environment.skybox_intensity;
        let camera = view.pass.camera;
        let ortho = view.pass.orthographic_height.is_some();
        // Reconstruct the affine, unnormalised unit-depth ray from the jittered
        // matrix rows. Avoid subtracting large world positions at high altitude.
        let rows = vp.transpose();
        let forward = (Vec3::from_array(camera.look_at) - Vec3::from_array(camera.eye)).normalize();
        let axis = |row: Vec3| {
            let projected = row - forward * row.dot(forward);
            if ortho {
                Vec3::ZERO
            } else {
                projected / projected.length_squared()
            }
        };
        let rx = axis(rows.x_axis.truncate());
        let ry = axis(rows.y_axis.truncate());
        let center = forward
            - rx * rows.x_axis.truncate().dot(forward)
            - ry * rows.y_axis.truncate().dot(forward);
        let pixel = 2. * ry.length() / view.size[1].max(1) as f32;
        let [r, m, o] = key.extinction;
        let params = SkyGpu {
            up_height: up.extend(altitude).to_array(),
            sun_radius: sun.extend(sun_radius).to_array(),
            light_air: light.extend(s.sky_aerial_perspective).to_array(),
            medium: [r, m, o, key.phase_g],
            ground: [
                key.albedo,
                key.multiple,
                key.sun_cos,
                f32::from(u8::from(ortho)),
            ],
            ray_center: center.extend(pixel).to_array(),
            ray_x: rx.extend(camera.near).to_array(),
            ray_y: ry.extend(camera.far).to_array(),
        };
        let aerial = s.sky_aerial_perspective > 0.
            && view.shader_index.has_builtin(AERIAL.role)
            && view.device.supports_texture(
                DEPTH,
                gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED,
            );
        Some(Self {
            key,
            reuse: key.reusable(previous),
            params,
            aerial,
        })
    }

    pub(super) fn draw(
        &self,
        graph: &mut RenderGraph<'_, PipelineExecEnv<'_>>,
        view: &mut ViewBuildContext<'_>,
    ) -> Result<()> {
        let mut graph = graph.scope("SkyAtmosphere");
        let mut scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let format = scene.scene_color_format;
        let sampler = graph
            .blackboard()
            .require::<FrameGlobals>()?
            .clamp_sampler
            .clone();
        let buffer = view.resources.uniform_pod(view.device, &self.params)?;
        let base = || TransmittanceParams {
            atmosphere: buffer.clone(),
        };
        let trans = lut(
            &mut graph,
            view,
            TRANSMITTANCE,
            [256, 64],
            self.reuse[0],
            base(),
        )?;
        let scatter = || ScatterParams {
            base: base(),
            sky_sampler: sampler.clone(),
            transmittance_lut: trans,
        };
        let multi = lut(
            &mut graph,
            view,
            MULTISCATTER,
            [32, 32],
            self.reuse[1],
            scatter(),
        )?;
        let sky_view_lut = lut(
            &mut graph,
            view,
            SKY_VIEW,
            [192, 108],
            self.reuse[2],
            ViewParams {
                scatter: scatter(),
                multiscatter_lut: multi,
            },
        )?;
        let sky = BackgroundParams {
            scatter: scatter(),
            sky_view_lut,
        };
        if self.aerial {
            let key = view.shader_index.fullscreen_key(AERIAL.role, format, &[])?;
            let dst = graph.create_texture(
                "AtmosphereColor",
                RgTextureDesc::d2(view.size[0], view.size[1], format),
            );
            common::add_fullscreen_pass(
                &mut graph,
                "SkyAerialPerspective",
                dst,
                AerialParams {
                    sky,
                    multiscatter_lut: multi,
                    scene_color: scene.scene_color,
                    depth_tex: scene.depth,
                },
                move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&key),
            )?;
            scene.scene_color = dst;
            graph.blackboard_mut().insert(scene);
            graph
                .blackboard_mut()
                .require_mut::<PostChainState>()?
                .color = dst;
        } else {
            let key = background_key(view.shader_index, format)?;
            common::add_fullscreen_pass_with_state(
                &mut graph,
                "SkyBackground",
                scene.scene_color,
                common::FullscreenPassState {
                    color_access: AttachmentAccess::ReadModifyWrite,
                    depth_readonly: Some(scene.depth),
                    ..Default::default()
                },
                sky,
                move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&key),
            )?;
        }
        Ok(())
    }
}

// The render graph commits the tables and ViewPostState on the same successful
// submission, and retires the keyed slots when their owner view disappears.
fn lut<'g, P: RgPassParams + 'g>(
    graph: &mut RenderGraph<'g, PipelineExecEnv<'_>>,
    view: &ViewBuildContext<'_>,
    pass: SystemShaderContract,
    [width, height]: [u32; 2],
    reuse: bool,
    params: P,
) -> Result<Texture>
where
    P::Bound: 'g,
{
    let slot = graph.history_slot(view.pass.view_key, pass.role, HistoryReuseMode::ExactMatch);
    let desc = RgTextureDesc::d2(width, height, SCENE_COLOR);
    if reuse {
        let old =
            graph.import_history(view.device, pass.role, slot, desc, HistoryFallback::Black)?;
        if old.is_valid {
            return Ok(old.handle);
        }
    }
    let key = view
        .shader_index
        .fullscreen_key(pass.role, SCENE_COLOR, &[])?;
    let target = graph.create_texture(pass.role, desc);
    graph.extract_history(target, slot, ResourceStateFlags::SHADER_READ_PS)?;
    common::add_fullscreen_pass(
        graph,
        pass.role,
        target,
        params,
        move |env: &PipelineExecEnv<'_>| env.pipelines.graphics_groups(&key),
    )?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sky_atmosphere_disc_matches_inspector_diameter() {
        for diameter in [0.53_f64, 15.] {
            let stored = (diameter * std::f64::consts::PI / 360.).tan() as f32;
            let radius = f64::from(solar_angular_radius(stored));
            assert!((2. * radius.to_degrees() - diameter).abs() < 2e-6);
        }
        assert_eq!(solar_angular_radius(0.), 0.00465);
    }
}
