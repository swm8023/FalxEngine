//! Shared authoring, package and per-view post-processing parameters.
use crate::foundation::{Error, Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExposureMode {
    #[default]
    Camera,
    Manual,
    Auto,
}

/// Project/player rendering quality and pipeline switches (`settings/render.toml`).
/// Tolerantly ignores legacy atmosphere/lens keys from unmigrated projects.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderQualitySettings {
    pub taa: bool,
    pub history_weight: f32,
    /// Suppress trails from fading highlights. Zero selects the base TAA shader.
    pub taa_reactivity: f32,
    pub ao: bool,
    pub ao_full_res: bool,
    pub ssr: bool,
    pub ssr_full_res: bool,
    pub motion_blur: bool,
}

impl Default for RenderQualitySettings {
    fn default() -> Self {
        let d = PostProcessSettings::default();
        Self {
            taa: d.taa,
            history_weight: d.history_weight,
            taa_reactivity: d.taa_reactivity,
            ao: d.ao,
            ao_full_res: d.ao_full_res,
            ssr: d.ssr,
            ssr_full_res: d.ssr_full_res,
            motion_blur: d.motion_blur,
        }
    }
}

impl RenderQualitySettings {
    pub fn enabled(&self) -> bool {
        self.taa || self.ao || self.ssr || self.motion_blur
    }

    pub fn validate(&self) -> Result<()> {
        if !(0.0f32..=0.98).contains(&self.history_weight) {
            return Err(Error("post_process.history_weight must be in [0, 0.98]".into()));
        }
        if !(0.0f32..=1.0).contains(&self.taa_reactivity) {
            return Err(Error("post_process.taa_reactivity must be in [0, 1]".into()));
        }
        Ok(())
    }

    pub fn apply_to(&self, settings: &mut PostProcessSettings) {
        settings.taa = self.taa;
        settings.history_weight = self.history_weight;
        settings.taa_reactivity = self.taa_reactivity;
        settings.ao = self.ao;
        settings.ao_full_res = self.ao_full_res;
        settings.ssr = self.ssr;
        settings.ssr_full_res = self.ssr_full_res;
        settings.motion_blur = self.motion_blur;
    }

    pub fn to_post_process(&self) -> PostProcessSettings {
        let mut settings = PostProcessSettings::default();
        self.apply_to(&mut settings);
        settings
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PostProcessSettings {
    pub taa: bool,
    pub history_weight: f32,
    /// Suppress trails from fading highlights. Zero selects the base TAA shader.
    pub taa_reactivity: f32,
    pub ao: bool,
    pub ao_strength: f32,
    pub ao_radius: f32,
    pub ao_full_res: bool,
    /// Reflection ray length is in scene metres. Outside the current camera
    /// the local probe and analytical emitters retain full weight.
    pub ssr: bool,
    pub ssr_full_res: bool,
    pub ssr_strength: f32,
    pub ssr_distance: f32,
    /// Shadowed single scattering, computed before temporal reconstruction.
    pub fog: bool,
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub fog_anisotropy: f32,
    pub fog_sun: f32,
    /// Single scattering from shadow-casting point and spot lights. Zero skips the pass.
    pub fog_local: f32,
    pub fog_distance: f32,
    /// Scattered sunlight from individual airborne dust grains. Zero skips the draw.
    pub dust_intensity: f32,
    /// Extinction outdoors, starting at the local reflection volume boundary.
    pub exterior_density: f32,
    pub exterior_color: [f32; 3],
    /// Replace the primary background. Independent of the local fog switch.
    pub sky_atmosphere: bool,
    /// World Y in metres at the ground tangent point (X = Z = 0).
    pub sky_sea_level: f32,
    /// Relative to Earth sea-level coefficients and ozone column.
    pub sky_rayleigh: f32,
    pub sky_mie: f32,
    pub sky_mie_g: f32,
    pub sky_ozone: f32,
    pub sky_ground_albedo: f32,
    pub sky_multiple_scattering: f32,
    /// Optical depth multiplier on opaque geometry. Zero keeps the sky only.
    pub sky_aerial_perspective: f32,
    pub filmic: bool,
    pub local_exposure: bool,
    pub highlight_contrast: f32,
    pub shadow_contrast: f32,
    pub local_detail: f32,
    pub local_radius: f32,
    pub exposure_mode: ExposureMode,
    pub exposure_ev: f32,
    pub low_percent: f32,
    pub high_percent: f32,
    pub min_ev: f32,
    pub max_ev: f32,
    pub speed_up: f32,
    pub speed_down: f32,
    pub bloom: bool,
    pub bloom_intensity: f32,
    pub bloom_threshold: f32,
    pub bloom_knee: f32,
    pub bloom_radius: f32,
    pub dof: bool,
    pub focal_length: f32,
    pub focus_distance: f32,
    pub aperture: f32,
    pub max_blur: f32,
    pub motion_blur: bool,
    pub shutter: f32,
    pub max_trail: f32,
    pub flare: bool,
    pub flare_threshold: f32,
    pub flare_intensity: f32,
    pub flare_size: f32,
    pub flare_tint: [f32; 3],
    pub vignette: bool,
    pub vignette_strength: f32,
    pub chromatic: bool,
    pub chromatic_strength: f32,
    pub chromatic_start: f32,
    pub white_balance: bool,
    pub temperature: f32,
    pub tint: f32,
    pub grading: bool,
    pub saturation: [f32; 4],
    pub contrast: [f32; 4],
    pub gamma: [f32; 4],
    pub gain: [f32; 4],
    pub offset: [f32; 4],
    pub grain: bool,
    pub grain_strength: f32,
    pub grain_size: f32,
    pub sharpen: bool,
    pub sharpen_strength: f32,
    pub sharpen_limit: f32,
}

impl Default for PostProcessSettings {
    fn default() -> Self {
        Self {
            taa: false,
            history_weight: 0.9,
            taa_reactivity: 0.0,
            ao: false,
            ao_strength: 0.65,
            ao_radius: 0.5,
            ao_full_res: false,
            ssr: false,
            ssr_full_res: false,
            ssr_strength: 1.,
            ssr_distance: 5.,
            fog: false,
            fog_density: 0.01,
            fog_color: [0.27, 0.30, 0.35],
            fog_anisotropy: 0.4,
            fog_sun: 1.0,
            fog_local: 0.0,
            fog_distance: 40.0,
            dust_intensity: 0.0,
            exterior_density: 0.,
            exterior_color: [0.75, 1.0, 1.35],
            sky_atmosphere: false,
            sky_sea_level: 0.,
            sky_rayleigh: 1.,
            sky_mie: 1.,
            sky_mie_g: 0.8,
            sky_ozone: 1.,
            sky_ground_albedo: 0.3,
            sky_multiple_scattering: 1.,
            sky_aerial_perspective: 1.,
            filmic: false,
            local_exposure: false,
            highlight_contrast: 0.8,
            shadow_contrast: 0.85,
            local_detail: 1.,
            local_radius: 4.,
            exposure_mode: ExposureMode::Camera,
            exposure_ev: 0.,
            low_percent: 10.,
            high_percent: 90.,
            min_ev: -4.,
            max_ev: 4.,
            speed_up: 3.,
            speed_down: 1.,
            bloom: false,
            bloom_intensity: 0.6,
            bloom_threshold: 1.,
            bloom_knee: 0.5,
            bloom_radius: 1.,
            dof: false,
            focal_length: 50.,
            focus_distance: 4.,
            aperture: 2.8,
            max_blur: 8.,
            motion_blur: false,
            shutter: 0.5,
            max_trail: 3.,
            flare: false,
            flare_threshold: 1.,
            flare_intensity: 0.25,
            flare_size: 1.,
            flare_tint: [1.; 3],
            vignette: false,
            vignette_strength: 0.35,
            chromatic: false,
            chromatic_strength: 0.3,
            chromatic_start: 0.4,
            white_balance: false,
            temperature: 6500.,
            tint: 0.,
            grading: false,
            saturation: [1.; 4],
            contrast: [1.; 4],
            gamma: [1.; 4],
            gain: [1.; 4],
            offset: [0.; 4],
            grain: false,
            grain_strength: 0.1,
            grain_size: 1.,
            sharpen: false,
            sharpen_strength: 0.4,
            sharpen_limit: 0.1,
        }
    }
}

impl PostProcessSettings {
    pub fn enabled(&self) -> bool {
        self.taa
            || self.ao
            || self.ssr
            || self.fog
            || self.sky_atmosphere
            || self.filmic
            || self.local_exposure
            || self.exposure_mode != ExposureMode::Camera
            || self.bloom
            || self.dof
            || self.motion_blur
            || self.flare
            || self.vignette
            || self.chromatic
            || self.white_balance
            || self.grading
            || self.grain
            || self.sharpen
    }

    /// EV compensation is relative to the camera. Automatic adaptation is
    /// applied separately, after this gain, by the exposure pass.
    pub fn exposure_gain(&self, camera_exposure: f32) -> f32 {
        let bias = match self.exposure_mode {
            ExposureMode::Camera => 0.,
            ExposureMode::Manual | ExposureMode::Auto => self.exposure_ev,
        };
        camera_exposure.max(0.) * bias.exp2()
    }

    pub fn validate(&self) -> Result<()> {
        // Check inactive controls too. Invalid values must never survive a save
        // and surface later when an effect is enabled.
        self.validate_ranges()?;
        self.validate_percentiles()?;
        self.validate_ev_range()?;
        self.validate_focus()
    }

    pub(crate) fn validate_percentiles(&self) -> Result<()> {
        ensure(
            self.low_percent < self.high_percent,
            "post_process.low_percent must be less than high_percent",
        )
    }

    pub(crate) fn validate_ev_range(&self) -> Result<()> {
        ensure(
            self.min_ev <= self.max_ev,
            "post_process.min_ev must not exceed max_ev",
        )
    }

    pub(crate) fn validate_focus(&self) -> Result<()> {
        ensure(
            self.focus_distance > self.focal_length / 1000.,
            "post_process.focus_distance (m) must exceed focal_length (mm) / 1000",
        )
    }
}

// Registration and per-frame validation must use the same f32 endpoints.
// Only registration looks up a stable key. Validation reads native fields.
macro_rules! numeric_fields {
    (
        scalars { $($scalar:ident: ($lo:expr, $hi:expr),)* }
        vectors { $($vector:ident: ($min:expr, $max:expr),)* }
    ) => {
        impl PostProcessSettings {
            pub(crate) fn field_range(key: &str) -> Option<(f32, f32)> {
                match key {
                    $(stringify!($scalar) => Some(($lo, $hi)),)*
                    $(stringify!($vector) => Some(($min, $max)),)*
                    _ => None,
                }
            }

            fn validate_ranges(&self) -> Result<()> {
                $(
                    if !($lo..=$hi).contains(&self.$scalar) {
                        return Err(Error(format!(
                            "post_process.{} must be in [{}, {}]",
                            stringify!($scalar), $lo, $hi
                        )));
                    }
                )*
                for (field, values, lo, hi) in [
                    $((stringify!($vector), &self.$vector[..], $min, $max),)*
                ] {
                    for (index, v) in values.iter().enumerate() {
                        if !(lo..=hi).contains(v) {
                            return Err(Error(format!(
                                "post_process.{field}[{index}] must be in [{lo}, {hi}]"
                            )));
                        }
                    }
                }
                Ok(())
            }
        }
    };
}

numeric_fields! {
    scalars {
        history_weight: (0., 0.98),
        taa_reactivity: (0., 1.),
        ao_strength: (0., 1.),
        ao_radius: (0.01, 10.),
        ssr_strength: (0., 1.),
        ssr_distance: (0.1, 50.),
        fog_density: (0., 1.),
        fog_anisotropy: (-0.9, 0.9),
        fog_sun: (0., 10.),
        fog_local: (0., 10.),
        fog_distance: (0.1, 1000.),
        dust_intensity: (0., 10.),
        exterior_density: (0., 4.),
        sky_sea_level: (-100000., 100000.),
        sky_rayleigh: (0., 8.),
        sky_mie: (0., 20.),
        sky_mie_g: (-0.95, 0.95),
        sky_ozone: (0., 8.),
        sky_ground_albedo: (0., 1.),
        sky_multiple_scattering: (0., 2.),
        sky_aerial_perspective: (0., 8.),
        exposure_ev: (-16., 16.),
        highlight_contrast: (0., 1.5),
        shadow_contrast: (0., 1.5),
        local_detail: (0., 2.),
        local_radius: (0.1, 25.),
        low_percent: (0., 100.),
        high_percent: (0., 100.),
        min_ev: (-16., 16.),
        max_ev: (-16., 16.),
        speed_up: (0., 20.),
        speed_down: (0., 20.),
        bloom_intensity: (0., 10.),
        bloom_threshold: (-1., 20.),
        bloom_knee: (0., 1.),
        bloom_radius: (0., 5.),
        focal_length: (1., 500.),
        focus_distance: (0.01, 1000.),
        aperture: (0.1, 64.),
        max_blur: (0., 64.),
        shutter: (0., 2.),
        max_trail: (0., 100.),
        flare_threshold: (0., 20.),
        flare_intensity: (0., 10.),
        flare_size: (0.01, 5.),
        vignette_strength: (0., 1.),
        chromatic_strength: (0., 10.),
        chromatic_start: (0., 1.),
        temperature: (1500., 15000.),
        tint: (-1., 1.),
        grain_strength: (0., 1.),
        grain_size: (0.1, 10.),
        sharpen_strength: (0., 4.),
        sharpen_limit: (0., 1.),
    }
    vectors {
        fog_color: (0., 16.),
        exterior_color: (0., 16.),
        flare_tint: (0., 4.),
        saturation: (0., 4.),
        contrast: (0., 4.),
        gamma: (0.01, 4.),
        gain: (0., 4.),
        offset: (-1., 1.),
    }
}
