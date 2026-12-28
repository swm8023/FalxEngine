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

    pub fn validate(&self) -> Result<()> {
        // Check inactive controls too. Invalid values must never survive a save
        // and surface later when an effect is enabled.
        macro_rules! check {
            ($field:ident, $lo:expr, $hi:expr) => {
                if !($lo..=$hi).contains(&self.$field) {
                    return Err(Error(format!(
                        "post_process.{} must be in [{}, {}]",
                        stringify!($field),
                        $lo,
                        $hi
                    )));
                }
            };
        }
        check!(history_weight, 0., 0.98);
        check!(taa_reactivity, 0., 1.);
        check!(ao_strength, 0., 1.);
        check!(ao_radius, 0.01, 10.);
        check!(ssr_strength, 0., 1.);
        check!(ssr_distance, 0.1, 50.);
        check!(fog_density, 0., 1.);
        check!(fog_anisotropy, -0.9, 0.9);
        check!(fog_sun, 0., 10.);
        check!(fog_local, 0., 10.);
        check!(fog_distance, 0.1, 1000.);
        check!(dust_intensity, 0., 10.);
        check!(exterior_density, 0., 4.);
        check!(exposure_ev, -16., 16.);
        check!(highlight_contrast, 0., 1.5);
        check!(shadow_contrast, 0., 1.5);
        check!(local_detail, 0., 2.);
        check!(local_radius, 0.1, 25.);
        check!(low_percent, 0., 100.);
        check!(high_percent, 0., 100.);
        check!(min_ev, -16., 16.);
        check!(max_ev, -16., 16.);
        check!(speed_up, 0., 20.);
        check!(speed_down, 0., 20.);
        check!(bloom_intensity, 0., 10.);
        check!(bloom_threshold, -1., 20.);
        check!(bloom_knee, 0., 1.);
        check!(bloom_radius, 0., 5.);
        check!(focal_length, 1., 500.);
        check!(focus_distance, 0.01, 1000.);
        check!(aperture, 0.1, 64.);
        check!(max_blur, 0., 64.);
        check!(shutter, 0., 2.);
        check!(max_trail, 0., 100.);
        check!(flare_threshold, 0., 20.);
        check!(flare_intensity, 0., 10.);
        check!(flare_size, 0.01, 5.);
        check!(vignette_strength, 0., 1.);
        check!(chromatic_strength, 0., 10.);
        check!(chromatic_start, 0., 1.);
        check!(temperature, 1500., 15000.);
        check!(tint, -1., 1.);
        check!(grain_strength, 0., 1.);
        check!(grain_size, 0.1, 10.);
        check!(sharpen_strength, 0., 4.);
        check!(sharpen_limit, 0., 1.);
        for (field, values, lo, hi) in [
            ("fog_color", &self.fog_color[..], 0., 16.),
            ("exterior_color", &self.exterior_color[..], 0., 16.),
            ("flare_tint", &self.flare_tint[..], 0., 4.),
            ("saturation", &self.saturation[..], 0., 4.),
            ("contrast", &self.contrast[..], 0., 4.),
            ("gamma", &self.gamma[..], 0.01, 4.),
            ("gain", &self.gain[..], 0., 4.),
            ("offset", &self.offset[..], -1., 1.),
        ] {
            for (index, v) in values.iter().enumerate() {
                if !(lo..=hi).contains(v) {
                    return Err(Error(format!(
                        "post_process.{field}[{index}] must be in [{lo}, {hi}]"
                    )));
                }
            }
        }
        ensure(
            self.low_percent < self.high_percent,
            "post_process.low_percent must be less than high_percent",
        )?;
        ensure(
            self.min_ev <= self.max_ev,
            "post_process.min_ev must not exceed max_ev",
        )?;
        ensure(
            self.focus_distance > self.focal_length / 1000.,
            "post_process.focus_distance (m) must exceed focal_length (mm) / 1000",
        )
    }
}
