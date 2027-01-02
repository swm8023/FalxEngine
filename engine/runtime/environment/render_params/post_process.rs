use super::{
    POST_AO, POST_BLOOM, POST_COLOR_GRADING, POST_DOF, POST_EXPOSURE, POST_FOG, POST_LENS,
    POST_SSR, defaults_for, definitions, field, read,
};
use crate::{
    foundation::Result,
    render::{ExposureMode, PostProcessSettings, RenderQualitySettings},
    volume::{
        CompiledTable, Definition, FieldDefinition, GroupId, LinearColor, Slot, SlotValue,
        Snapshot, TypeKey, Value, ValueKind,
    },
};

const MODES: [ExposureMode; 3] = [
    ExposureMode::Camera,
    ExposureMode::Manual,
    ExposureMode::Auto,
];

fn mode_key(mode: ExposureMode) -> &'static str {
    match mode {
        ExposureMode::Camera => "camera",
        ExposureMode::Manual => "manual",
        ExposureMode::Auto => "auto",
    }
}

impl SlotValue for ExposureMode {
    const KIND: Option<ValueKind> = Some(ValueKind::Enum);

    fn read(value: &Value) -> Option<Self> {
        let Value::Enum(key) = value else { return None };
        MODES.into_iter().find(|&mode| mode_key(mode) == key)
    }

    fn into_value(self) -> Value {
        Value::Enum(mode_key(self).into())
    }
}

fn post_field(key: &str, default: Value, semantic: &str, unit: &str) -> FieldDefinition {
    let mut field = field(key, default, semantic, unit);
    if let Some((lo, hi)) = PostProcessSettings::field_range(key) {
        field.min = Some(f64::from(lo));
        field.max = Some(f64::from(hi));
    }
    if field.kind() == ValueKind::Enum {
        field.choices = MODES.map(|mode| mode_key(mode).into()).into();
    }
    // The profile inspector also shows the stable key next to the display name.
    field.display_name = match key {
        "sky_atmosphere" => "物理天空 / Sky Atmosphere",
        "sky_sea_level" => "海平面高度（世界 Y）",
        "sky_rayleigh" => "瑞利散射密度 / Rayleigh",
        "sky_mie" => "气溶胶密度 / Mie",
        "sky_mie_g" => "米氏散射各向异性 g",
        "sky_ozone" => "臭氧吸收倍率",
        "sky_ground_albedo" => "地表反照率",
        "sky_multiple_scattering" => "多重散射倍率",
        "sky_aerial_perspective" => "空气透视倍率（0 仅天空）",
        _ => return field,
    }
    .into();
    field
}

macro_rules! post_module {
    (
        $fn_def:ident,
        $slots_ty:ident,
        $group_const:ident,
        $def_idx:expr,
        $type_key:literal,
        $display_name:literal,
        {
            $($key:ident: $ty:ty $(=> $pack:ident)?, $semantic:literal, $unit:literal;)+
        }
    ) => {
        pub(super) fn $fn_def() -> Definition {
            let defaults = PostProcessSettings::default();
            Definition {
                key: TypeKey::Native($type_key.into()),
                version: 1,
                display_name: $display_name.into(),
                fields: vec![$(
                    post_field(
                        stringify!($key),
                        $( $pack )? (defaults.$key).into_value(),
                        $semantic,
                        $unit,
                    ),
                )+],
            }
        }

        #[derive(Debug)]
        pub struct $slots_ty {
            pub group: GroupId,
            $(pub $key: Slot<$ty>,)+
        }

        impl $slots_ty {
            pub const KEYS: &'static [&'static str] = &[$(stringify!($key),)+];

            pub fn new(table: &CompiledTable) -> Result<Self> {
                let base = defaults_for(table, $group_const, &definitions()[$def_idx])?;
                Ok(Self {
                    group: base.group(),
                    $($key: table.slot($group_const, stringify!($key))?,)+
                })
            }

            pub fn group(&self) -> GroupId {
                self.group
            }
        }
    };
}

post_module!(
    fog_definition,
    PostFogSlots,
    POST_FOG,
    0,
    "engine.post_fog",
    "Fog & Sky Atmosphere",
    {
        fog: bool, "toggle", "";
        fog_density: f32, "density", "/m";
        fog_color: LinearColor => LinearColor, "linear_rgb", "";
        fog_anisotropy: f32, "anisotropy", "";
        fog_sun: f32, "strength", "";
        fog_local: f32, "strength", "";
        fog_distance: f32, "distance", "m";
        dust_intensity: f32, "strength", "";
        exterior_density: f32, "density", "/m";
        exterior_color: LinearColor => LinearColor, "linear_rgb", "";
        sky_atmosphere: bool, "toggle", "";
        sky_sea_level: f32, "altitude", "m";
        sky_rayleigh: f32, "density_scale", "";
        sky_mie: f32, "density_scale", "";
        sky_mie_g: f32, "anisotropy", "";
        sky_ozone: f32, "absorption_scale", "";
        sky_ground_albedo: f32, "albedo", "";
        sky_multiple_scattering: f32, "strength", "";
        sky_aerial_perspective: f32, "optical_depth_scale", "";
    }
);

post_module!(
    exposure_definition,
    PostExposureSlots,
    POST_EXPOSURE,
    1,
    "engine.post_exposure",
    "Exposure",
    {
        exposure_mode: ExposureMode, "exposure_mode", "";
        exposure_ev: f32, "exposure", "EV";
        low_percent: f32, "percentile", "%";
        high_percent: f32, "percentile", "%";
        min_ev: f32, "exposure", "EV";
        max_ev: f32, "exposure", "EV";
        speed_up: f32, "adaptation_speed", "EV/s";
        speed_down: f32, "adaptation_speed", "EV/s";
        local_exposure: bool, "toggle", "";
        highlight_contrast: f32, "contrast", "";
        shadow_contrast: f32, "contrast", "";
        local_detail: f32, "strength", "";
        local_radius: f32, "radius", "%";
    }
);

post_module!(
    color_grading_definition,
    PostColorGradingSlots,
    POST_COLOR_GRADING,
    2,
    "engine.post_color_grading",
    "Color grading",
    {
        filmic: bool, "toggle", "";
        white_balance: bool, "toggle", "";
        temperature: f32, "temperature", "K";
        tint: f32, "tint", "";
        grading: bool, "toggle", "";
        saturation: [f32; 4], "grading_rgb_master", "";
        contrast: [f32; 4], "grading_rgb_master", "";
        gamma: [f32; 4], "grading_rgb_master", "";
        gain: [f32; 4], "grading_rgb_master", "";
        offset: [f32; 4], "grading_rgb_master", "";
    }
);

post_module!(
    bloom_definition,
    PostBloomSlots,
    POST_BLOOM,
    3,
    "engine.post_bloom",
    "Bloom",
    {
        bloom: bool, "toggle", "";
        bloom_intensity: f32, "strength", "";
        bloom_threshold: f32, "threshold", "";
        bloom_knee: f32, "ratio", "";
        bloom_radius: f32, "radius", "";
    }
);

post_module!(
    dof_definition,
    PostDofSlots,
    POST_DOF,
    4,
    "engine.post_dof",
    "Depth of field",
    {
        dof: bool, "toggle", "";
        focal_length: f32, "focal_length", "mm";
        focus_distance: f32, "distance", "m";
        aperture: f32, "aperture", "f";
        max_blur: f32, "radius", "px";
    }
);

post_module!(
    lens_definition,
    PostLensSlots,
    POST_LENS,
    5,
    "engine.post_lens",
    "Lens effects",
    {
        shutter: f32, "ratio", "";
        max_trail: f32, "distance", "%";
        flare: bool, "toggle", "";
        flare_threshold: f32, "threshold", "";
        flare_intensity: f32, "strength", "";
        flare_size: f32, "scale", "";
        flare_tint: LinearColor => LinearColor, "linear_rgb", "";
        vignette: bool, "toggle", "";
        vignette_strength: f32, "strength", "";
        chromatic: bool, "toggle", "";
        chromatic_strength: f32, "strength", "";
        chromatic_start: f32, "ratio", "";
        grain: bool, "toggle", "";
        grain_strength: f32, "strength", "";
        grain_size: f32, "scale", "";
        sharpen: bool, "toggle", "";
        sharpen_strength: f32, "strength", "";
        sharpen_limit: f32, "limit", "";
    }
);

post_module!(
    ao_definition,
    PostAoSlots,
    POST_AO,
    6,
    "engine.post_ao",
    "Ambient occlusion",
    {
        ao_strength: f32, "strength", "";
        ao_radius: f32, "distance", "m";
    }
);

post_module!(
    ssr_definition,
    PostSsrSlots,
    POST_SSR,
    7,
    "engine.post_ssr",
    "Screen-space reflections",
    {
        ssr_strength: f32, "strength", "";
        ssr_distance: f32, "distance", "m";
    }
);

/// Published snapshots for all 8 modular post-process Volume groups.
#[derive(Clone, Copy)]
pub struct PostProcessSnapshots<'a> {
    pub fog: &'a Snapshot,
    pub exposure: &'a Snapshot,
    pub color_grading: &'a Snapshot,
    pub bloom: &'a Snapshot,
    pub dof: &'a Snapshot,
    pub lens: &'a Snapshot,
    pub ao: &'a Snapshot,
    pub ssr: &'a Snapshot,
}

impl<'a> PostProcessSnapshots<'a> {
    pub fn from_lookup(
        slots: &PostProcessSlots,
        mut get: impl FnMut(GroupId) -> Option<&'a Snapshot>,
    ) -> Option<Self> {
        Some(Self {
            fog: get(slots.fog.group)?,
            exposure: get(slots.exposure.group)?,
            color_grading: get(slots.color_grading.group)?,
            bloom: get(slots.bloom.group)?,
            dof: get(slots.dof.group)?,
            lens: get(slots.lens.group)?,
            ao: get(slots.ao.group)?,
            ssr: get(slots.ssr.group)?,
        })
    }
}

/// Resolved slots for all 8 modular post-process Volume groups.
/// Rebuild these addresses only when `CompiledTable::layout_generation` changes.
#[derive(Debug)]
pub struct PostProcessSlots {
    pub fog: PostFogSlots,
    pub exposure: PostExposureSlots,
    pub color_grading: PostColorGradingSlots,
    pub bloom: PostBloomSlots,
    pub dof: PostDofSlots,
    pub lens: PostLensSlots,
    pub ao: PostAoSlots,
    pub ssr: PostSsrSlots,
}

impl PostProcessSlots {
    /// All fields of `PostProcessSettings`, used for
    /// view-level full-bypass / Android compatibility adjustment reporting.
    pub const ALL_KEYS: &'static [&'static str] = &[
        "taa",
        "history_weight",
        "taa_reactivity",
        "ao",
        "ao_strength",
        "ao_radius",
        "ao_full_res",
        "ssr",
        "ssr_full_res",
        "ssr_strength",
        "ssr_distance",
        "fog",
        "fog_density",
        "fog_color",
        "fog_anisotropy",
        "fog_sun",
        "fog_local",
        "fog_distance",
        "dust_intensity",
        "exterior_density",
        "exterior_color",
        "sky_atmosphere",
        "sky_sea_level",
        "sky_rayleigh",
        "sky_mie",
        "sky_mie_g",
        "sky_ozone",
        "sky_ground_albedo",
        "sky_multiple_scattering",
        "sky_aerial_perspective",
        "filmic",
        "local_exposure",
        "highlight_contrast",
        "shadow_contrast",
        "local_detail",
        "local_radius",
        "exposure_mode",
        "exposure_ev",
        "low_percent",
        "high_percent",
        "min_ev",
        "max_ev",
        "speed_up",
        "speed_down",
        "bloom",
        "bloom_intensity",
        "bloom_threshold",
        "bloom_knee",
        "bloom_radius",
        "dof",
        "focal_length",
        "focus_distance",
        "aperture",
        "max_blur",
        "motion_blur",
        "shutter",
        "max_trail",
        "flare",
        "flare_threshold",
        "flare_intensity",
        "flare_size",
        "flare_tint",
        "vignette",
        "vignette_strength",
        "chromatic",
        "chromatic_strength",
        "chromatic_start",
        "white_balance",
        "temperature",
        "tint",
        "grading",
        "saturation",
        "contrast",
        "gamma",
        "gain",
        "offset",
        "grain",
        "grain_strength",
        "grain_size",
        "sharpen",
        "sharpen_strength",
        "sharpen_limit",
    ];

    pub fn new(table: &CompiledTable) -> Result<Self> {
        Ok(Self {
            fog: PostFogSlots::new(table)?,
            exposure: PostExposureSlots::new(table)?,
            color_grading: PostColorGradingSlots::new(table)?,
            bloom: PostBloomSlots::new(table)?,
            dof: PostDofSlots::new(table)?,
            lens: PostLensSlots::new(table)?,
            ao: PostAoSlots::new(table)?,
            ssr: PostSsrSlots::new(table)?,
        })
    }

    pub fn group_ids(&self) -> [GroupId; 8] {
        [
            self.fog.group,
            self.exposure.group,
            self.color_grading.group,
            self.bloom.group,
            self.dof.group,
            self.lens.group,
            self.ao.group,
            self.ssr.group,
        ]
    }

    /// Exhaustively assemble all fields from `RenderQualitySettings`
    /// and the modular Volume snapshots. Compiler checks ensure zero
    /// missing or duplicated fields.
    pub(super) fn unpack(
        &self,
        quality: &RenderQualitySettings,
        s: PostProcessSnapshots<'_>,
    ) -> Result<PostProcessSettings> {
        Ok(PostProcessSettings {
            // 8 quality/pipeline settings from RenderQualitySettings (never in Volume).
            taa: quality.taa,
            history_weight: quality.history_weight,
            taa_reactivity: quality.taa_reactivity,
            ao: quality.ao,
            ao_full_res: quality.ao_full_res,
            ssr: quality.ssr,
            ssr_full_res: quality.ssr_full_res,
            motion_blur: quality.motion_blur,
            // Group: ao (2)
            ao_strength: read(s.ao, self.ao.ao_strength, "ao_strength")?,
            ao_radius: read(s.ao, self.ao.ao_radius, "ao_radius")?,
            // Group: ssr (2)
            ssr_strength: read(s.ssr, self.ssr.ssr_strength, "ssr_strength")?,
            ssr_distance: read(s.ssr, self.ssr.ssr_distance, "ssr_distance")?,
            // Group: fog and atmospheric sky
            fog: read(s.fog, self.fog.fog, "fog")?,
            fog_density: read(s.fog, self.fog.fog_density, "fog_density")?,
            fog_color: read(s.fog, self.fog.fog_color, "fog_color")?.into(),
            fog_anisotropy: read(s.fog, self.fog.fog_anisotropy, "fog_anisotropy")?,
            fog_sun: read(s.fog, self.fog.fog_sun, "fog_sun")?,
            fog_local: read(s.fog, self.fog.fog_local, "fog_local")?,
            fog_distance: read(s.fog, self.fog.fog_distance, "fog_distance")?,
            dust_intensity: read(s.fog, self.fog.dust_intensity, "dust_intensity")?,
            exterior_density: read(s.fog, self.fog.exterior_density, "exterior_density")?,
            exterior_color: read(s.fog, self.fog.exterior_color, "exterior_color")?.into(),
            sky_atmosphere: read(s.fog, self.fog.sky_atmosphere, "sky_atmosphere")?,
            sky_sea_level: read(s.fog, self.fog.sky_sea_level, "sky_sea_level")?,
            sky_rayleigh: read(s.fog, self.fog.sky_rayleigh, "sky_rayleigh")?,
            sky_mie: read(s.fog, self.fog.sky_mie, "sky_mie")?,
            sky_mie_g: read(s.fog, self.fog.sky_mie_g, "sky_mie_g")?,
            sky_ozone: read(s.fog, self.fog.sky_ozone, "sky_ozone")?,
            sky_ground_albedo: read(s.fog, self.fog.sky_ground_albedo, "sky_ground_albedo")?,
            sky_multiple_scattering: read(
                s.fog, self.fog.sky_multiple_scattering, "sky_multiple_scattering",
            )?,
            sky_aerial_perspective: read(
                s.fog, self.fog.sky_aerial_perspective, "sky_aerial_perspective",
            )?,
            // Group: color_grading (10)
            filmic: read(s.color_grading, self.color_grading.filmic, "filmic")?,
            white_balance: read(
                s.color_grading,
                self.color_grading.white_balance,
                "white_balance",
            )?,
            temperature: read(
                s.color_grading,
                self.color_grading.temperature,
                "temperature",
            )?,
            tint: read(s.color_grading, self.color_grading.tint, "tint")?,
            grading: read(s.color_grading, self.color_grading.grading, "grading")?,
            saturation: read(s.color_grading, self.color_grading.saturation, "saturation")?,
            contrast: read(s.color_grading, self.color_grading.contrast, "contrast")?,
            gamma: read(s.color_grading, self.color_grading.gamma, "gamma")?,
            gain: read(s.color_grading, self.color_grading.gain, "gain")?,
            offset: read(s.color_grading, self.color_grading.offset, "offset")?,
            // Group: exposure (13)
            local_exposure: read(s.exposure, self.exposure.local_exposure, "local_exposure")?,
            highlight_contrast: read(
                s.exposure,
                self.exposure.highlight_contrast,
                "highlight_contrast",
            )?,
            shadow_contrast: read(
                s.exposure,
                self.exposure.shadow_contrast,
                "shadow_contrast",
            )?,
            local_detail: read(s.exposure, self.exposure.local_detail, "local_detail")?,
            local_radius: read(s.exposure, self.exposure.local_radius, "local_radius")?,
            exposure_mode: read(s.exposure, self.exposure.exposure_mode, "exposure_mode")?,
            exposure_ev: read(s.exposure, self.exposure.exposure_ev, "exposure_ev")?,
            low_percent: read(s.exposure, self.exposure.low_percent, "low_percent")?,
            high_percent: read(s.exposure, self.exposure.high_percent, "high_percent")?,
            min_ev: read(s.exposure, self.exposure.min_ev, "min_ev")?,
            max_ev: read(s.exposure, self.exposure.max_ev, "max_ev")?,
            speed_up: read(s.exposure, self.exposure.speed_up, "speed_up")?,
            speed_down: read(s.exposure, self.exposure.speed_down, "speed_down")?,
            // Group: bloom (5)
            bloom: read(s.bloom, self.bloom.bloom, "bloom")?,
            bloom_intensity: read(s.bloom, self.bloom.bloom_intensity, "bloom_intensity")?,
            bloom_threshold: read(s.bloom, self.bloom.bloom_threshold, "bloom_threshold")?,
            bloom_knee: read(s.bloom, self.bloom.bloom_knee, "bloom_knee")?,
            bloom_radius: read(s.bloom, self.bloom.bloom_radius, "bloom_radius")?,
            // Group: dof (5)
            dof: read(s.dof, self.dof.dof, "dof")?,
            focal_length: read(s.dof, self.dof.focal_length, "focal_length")?,
            focus_distance: read(s.dof, self.dof.focus_distance, "focus_distance")?,
            aperture: read(s.dof, self.dof.aperture, "aperture")?,
            max_blur: read(s.dof, self.dof.max_blur, "max_blur")?,
            // Group: lens (18)
            shutter: read(s.lens, self.lens.shutter, "shutter")?,
            max_trail: read(s.lens, self.lens.max_trail, "max_trail")?,
            flare: read(s.lens, self.lens.flare, "flare")?,
            flare_threshold: read(s.lens, self.lens.flare_threshold, "flare_threshold")?,
            flare_intensity: read(s.lens, self.lens.flare_intensity, "flare_intensity")?,
            flare_size: read(s.lens, self.lens.flare_size, "flare_size")?,
            flare_tint: read(s.lens, self.lens.flare_tint, "flare_tint")?.into(),
            vignette: read(s.lens, self.lens.vignette, "vignette")?,
            vignette_strength: read(s.lens, self.lens.vignette_strength, "vignette_strength")?,
            chromatic: read(s.lens, self.lens.chromatic, "chromatic")?,
            chromatic_strength: read(s.lens, self.lens.chromatic_strength, "chromatic_strength")?,
            chromatic_start: read(s.lens, self.lens.chromatic_start, "chromatic_start")?,
            grain: read(s.lens, self.lens.grain, "grain")?,
            grain_strength: read(s.lens, self.lens.grain_strength, "grain_strength")?,
            grain_size: read(s.lens, self.lens.grain_size, "grain_size")?,
            sharpen: read(s.lens, self.lens.sharpen, "sharpen")?,
            sharpen_strength: read(s.lens, self.lens.sharpen_strength, "sharpen_strength")?,
            sharpen_limit: read(s.lens, self.lens.sharpen_limit, "sharpen_limit")?,
        })
    }

    /// For on-demand diagnostics, read any assembled post-process field by its
    /// serialized key so Debugger can compare sampled vs final view-limited values.
    pub fn field_value(settings: &PostProcessSettings, key: &str) -> Option<Value> {
        Some(match key {
            "taa" => settings.taa.into_value(),
            "history_weight" => settings.history_weight.into_value(),
            "taa_reactivity" => settings.taa_reactivity.into_value(),
            "ao" => settings.ao.into_value(),
            "ao_strength" => settings.ao_strength.into_value(),
            "ao_radius" => settings.ao_radius.into_value(),
            "ao_full_res" => settings.ao_full_res.into_value(),
            "ssr" => settings.ssr.into_value(),
            "ssr_full_res" => settings.ssr_full_res.into_value(),
            "ssr_strength" => settings.ssr_strength.into_value(),
            "ssr_distance" => settings.ssr_distance.into_value(),
            "fog" => settings.fog.into_value(),
            "fog_density" => settings.fog_density.into_value(),
            "fog_color" => LinearColor(settings.fog_color).into_value(),
            "fog_anisotropy" => settings.fog_anisotropy.into_value(),
            "fog_sun" => settings.fog_sun.into_value(),
            "fog_local" => settings.fog_local.into_value(),
            "fog_distance" => settings.fog_distance.into_value(),
            "dust_intensity" => settings.dust_intensity.into_value(),
            "exterior_density" => settings.exterior_density.into_value(),
            "exterior_color" => LinearColor(settings.exterior_color).into_value(),
            "sky_atmosphere" => settings.sky_atmosphere.into_value(),
            "sky_sea_level" => settings.sky_sea_level.into_value(),
            "sky_rayleigh" => settings.sky_rayleigh.into_value(),
            "sky_mie" => settings.sky_mie.into_value(),
            "sky_mie_g" => settings.sky_mie_g.into_value(),
            "sky_ozone" => settings.sky_ozone.into_value(),
            "sky_ground_albedo" => settings.sky_ground_albedo.into_value(),
            "sky_multiple_scattering" => settings.sky_multiple_scattering.into_value(),
            "sky_aerial_perspective" => settings.sky_aerial_perspective.into_value(),
            "filmic" => settings.filmic.into_value(),
            "local_exposure" => settings.local_exposure.into_value(),
            "highlight_contrast" => settings.highlight_contrast.into_value(),
            "shadow_contrast" => settings.shadow_contrast.into_value(),
            "local_detail" => settings.local_detail.into_value(),
            "local_radius" => settings.local_radius.into_value(),
            "exposure_mode" => settings.exposure_mode.into_value(),
            "exposure_ev" => settings.exposure_ev.into_value(),
            "low_percent" => settings.low_percent.into_value(),
            "high_percent" => settings.high_percent.into_value(),
            "min_ev" => settings.min_ev.into_value(),
            "max_ev" => settings.max_ev.into_value(),
            "speed_up" => settings.speed_up.into_value(),
            "speed_down" => settings.speed_down.into_value(),
            "bloom" => settings.bloom.into_value(),
            "bloom_intensity" => settings.bloom_intensity.into_value(),
            "bloom_threshold" => settings.bloom_threshold.into_value(),
            "bloom_knee" => settings.bloom_knee.into_value(),
            "bloom_radius" => settings.bloom_radius.into_value(),
            "dof" => settings.dof.into_value(),
            "focal_length" => settings.focal_length.into_value(),
            "focus_distance" => settings.focus_distance.into_value(),
            "aperture" => settings.aperture.into_value(),
            "max_blur" => settings.max_blur.into_value(),
            "motion_blur" => settings.motion_blur.into_value(),
            "shutter" => settings.shutter.into_value(),
            "max_trail" => settings.max_trail.into_value(),
            "flare" => settings.flare.into_value(),
            "flare_threshold" => settings.flare_threshold.into_value(),
            "flare_intensity" => settings.flare_intensity.into_value(),
            "flare_size" => settings.flare_size.into_value(),
            "flare_tint" => LinearColor(settings.flare_tint).into_value(),
            "vignette" => settings.vignette.into_value(),
            "vignette_strength" => settings.vignette_strength.into_value(),
            "chromatic" => settings.chromatic.into_value(),
            "chromatic_strength" => settings.chromatic_strength.into_value(),
            "chromatic_start" => settings.chromatic_start.into_value(),
            "white_balance" => settings.white_balance.into_value(),
            "temperature" => settings.temperature.into_value(),
            "tint" => settings.tint.into_value(),
            "grading" => settings.grading.into_value(),
            "saturation" => settings.saturation.into_value(),
            "contrast" => settings.contrast.into_value(),
            "gamma" => settings.gamma.into_value(),
            "gain" => settings.gain.into_value(),
            "offset" => settings.offset.into_value(),
            "grain" => settings.grain.into_value(),
            "grain_strength" => settings.grain_strength.into_value(),
            "grain_size" => settings.grain_size.into_value(),
            "sharpen" => settings.sharpen.into_value(),
            "sharpen_strength" => settings.sharpen_strength.into_value(),
            "sharpen_limit" => settings.sharpen_limit.into_value(),
            _ => return None,
        })
    }
}
