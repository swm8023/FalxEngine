//! Scene-owned native Volume profile definitions and built-in ECS `BindingTarget` adapters.
//! Keeping these here ensures `engine/runtime/binding/` has zero coupling to concrete components.
use crate::{
    binding::{NUMERIC, NativeProfile, ROTATION, TargetRegistry},
    fileloader::{
        cooked::{LightData, LightKind},
        ecs_asset::FalxComponent,
    },
    foundation::{Result, ensure},
    scene::{Environment, Light, Pose, VolumeSampleMode},
    volume::{Definition, LinearColor, Operation, TargetHint, TypeKey},
};
use glam::Quat;
use std::sync::LazyLock;

const SCALE: &[Operation] = &[Operation::Multiply];
const INTENSITY_OPS: &[Operation] = &[Operation::Override, Operation::Add, Operation::Lerp];

/// Native defaults are ordinary query defaults. Binding baselines depend on the
/// operation and the current target, not on these values.
#[derive(FalxComponent, Debug, Clone, Copy, PartialEq)]
#[falx(profile, key = "falx.light_profile", label = "LightProfile")]
pub struct LightProfile {
    #[falx(source, semantic = "intensity", min = 0., operations = INTENSITY_OPS)]
    pub intensity: f32,
    #[falx(source, semantic = "scale", min = 0., operations = SCALE)]
    pub intensity_scale: f32,
    #[falx(source, semantic = "linear_rgb", operations = NUMERIC)]
    pub color: LinearColor,
    #[falx(source, semantic = "rotation", unit = "rad", operations = ROTATION)]
    pub rotation: Quat,
    #[falx(source, semantic = "linear_rgb", operations = NUMERIC)]
    pub ambient_color: LinearColor,
    #[falx(source, semantic = "intensity", min = 0., operations = INTENSITY_OPS)]
    pub ambient_intensity: f32,
    #[falx(source, semantic = "intensity", min = 0., operations = INTENSITY_OPS)]
    pub skybox_intensity: f32,
    #[falx(source, semantic = "intensity", min = 0., operations = INTENSITY_OPS)]
    pub ibl_intensity: f32,
}

impl Default for LightProfile {
    fn default() -> Self {
        let light = LightData::default();
        let env = Environment::default();
        Self {
            intensity: light.intensity,
            intensity_scale: 1.,
            color: LinearColor(light.color),
            rotation: Quat::IDENTITY,
            ambient_color: LinearColor(env.ambient_color),
            ambient_intensity: env.ambient_intensity,
            skybox_intensity: env.skybox_intensity,
            ibl_intensity: env.ibl_intensity,
        }
    }
}

/// Enumerate engine-owned scene profile definitions independently of scene assets.
pub fn definitions() -> Vec<Definition> {
    let mut definition = LightProfile::definition();
    for field in &mut definition.fields {
        let (component, target, op) = match field.key.as_str() {
            "intensity_scale" => (Light::KEY, "intensity", Operation::Multiply),
            "intensity" | "color" => (Light::KEY, field.key.as_str(), Operation::Override),
            "rotation" => (Pose::KEY, "rotation", Operation::Override),
            _ => (Environment::KEY, field.key.as_str(), Operation::Override),
        };
        field.targets.push(TargetHint {
            component: component.into(),
            field: target.into(),
            operation: Some(op),
        });
    }
    vec![definition]
}

/// Optional conventional group for projects without an authored profile.
/// Additional groups such as Sun and Street are declared by the assets.
pub fn groups() -> [(&'static str, &'static TypeKey, u32); 1] {
    static KEY: LazyLock<TypeKey> = LazyLock::new(LightProfile::type_key);
    [("Light", &KEY, LightProfile::VERSION)]
}

/// Register the built-in scene `BindingTarget` adapters into a World's `TargetRegistry`.
pub fn register_builtin_targets(registry: &mut TargetRegistry) {
    registry.register::<Pose>();
    registry.register::<Light>();
    registry.register::<Environment>();
}

pub(crate) fn light_default_sample_mode(light: &Light) -> VolumeSampleMode {
    if light.0.kind == LightKind::Directional {
        VolumeSampleMode::World
    } else {
        VolumeSampleMode::SelfEntity
    }
}

pub(crate) fn validate_transform(transform: &Pose) -> Result<()> {
    ensure(transform.valid(), "invalid local transform")
}

pub(crate) fn validate_light(light: &Light) -> Result<()> {
    let light = &light.0;
    ensure(
        light.color.iter().all(|&x| x >= 0.)
            && light.range.is_finite()
            && light.range >= 0.001
            && (0.0..=light.outer_cone).contains(&light.inner_cone)
            && light.outer_cone <= std::f32::consts::FRAC_PI_2
            && light.shadow_bias.is_finite()
            && light.shadow_bias >= 0.
            && light.source_radius.is_finite()
            && light.source_radius >= 0.
            && light.rect_size.iter().all(|&x| x.is_finite() && x > 0.)
            && (0.0..=1.).contains(&light.baked_diffuse)
            && (0.0..=1.).contains(&light.flicker),
        "invalid light color, geometry, cone, shadow or modulation",
    )
}

pub(crate) fn validate_environment(environment: &Environment) -> Result<()> {
    ensure(
        environment.ambient_color.iter().all(|&x| x >= 0.),
        "invalid ambient color",
    )?;
    if let Some(probe) = environment.probe {
        probe.validate()?;
    }
    Ok(())
}
