use super::{POST_PROCESS, defaults_for, definitions, field, read};
use crate::{
    foundation::Result,
    render::{ExposureMode, PostProcessSettings},
    volume::{
        Baseline, CompiledTable, Definition, FieldDefinition, LinearColor, Slot, SlotValue,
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
    field
}

// Use the same native field for the default, consumer input and snapshot
// output. The exhaustive struct literal also catches newly added settings.
macro_rules! post_fields {
    ($($key:ident: $ty:ty $(=> $pack:ident)?, $semantic:literal, $unit:literal;)+) => {
        pub(super) fn definition() -> Definition {
            let defaults = PostProcessSettings::default();
            Definition {
                key: TypeKey::Native("engine.post_process".into()),
                version: 1,
                display_name: "Post-processing".into(),
                fields: vec![$(
                    post_field(stringify!($key), $( $pack )? (defaults.$key).into_value(), $semantic, $unit),
                )+],
            }
        }

        /// Each slot can also be used with Overrides, Snapshot::contributed
        /// and Snapshot::trace. Rebuild these addresses after a table swap.
        #[derive(Debug)]
        pub struct PostProcessSlots {
            defaults: Baseline,
            $(pub $key: Slot<$ty>,)+
        }

        impl PostProcessSlots {
            pub const KEYS: &'static [&'static str] = &[$(stringify!($key),)+];

            pub fn new(table: &CompiledTable) -> Result<Self> {
                Ok(Self {
                    defaults: defaults_for(table, POST_PROCESS, &definitions()[0])?,
                    $($key: table.slot(POST_PROCESS, stringify!($key))?,)+
                })
            }

            /// Project settings already live on the World. Feed that one
            /// current value into the evaluator, including inactive controls.
            pub fn baseline(&self, settings: &PostProcessSettings) -> Result<Baseline> {
                settings.validate()?;
                let mut base = self.defaults.clone();
                $(base.set(self.$key, $( $pack )? (settings.$key))?;)+
                Ok(base)
            }

            pub(super) fn unpack(&self, sample: &Snapshot) -> Result<PostProcessSettings> {
                Ok(PostProcessSettings {
                    $($key: read(sample, self.$key, stringify!($key))?.into(),)+
                })
            }

            /// For on-demand diagnostics, compare this value with the sampled
            /// value and its trace using the same serialized key.
            pub fn field_value(settings: &PostProcessSettings, key: &str) -> Option<Value> {
                match key {
                    $(stringify!($key) => Some($( $pack )? (settings.$key).into_value()),)+
                    _ => None,
                }
            }
        }
    };
}

post_fields! {
    taa: bool, "toggle", "";
    history_weight: f32, "blend_weight", "";
    taa_reactivity: f32, "ratio", "";
    ao: bool, "toggle", "";
    ao_strength: f32, "strength", "";
    ao_radius: f32, "distance", "m";
    ao_full_res: bool, "toggle", "";
    ssr: bool, "toggle", "";
    ssr_strength: f32, "strength", "";
    ssr_distance: f32, "distance", "m";
    fog: bool, "toggle", "";
    fog_density: f32, "density", "/m";
    fog_color: LinearColor => LinearColor, "linear_color", "";
    fog_anisotropy: f32, "anisotropy", "";
    fog_sun: f32, "strength", "";
    fog_local: f32, "strength", "";
    fog_distance: f32, "distance", "m";
    dust_intensity: f32, "strength", "";
    exterior_density: f32, "density", "/m";
    exterior_color: LinearColor => LinearColor, "linear_color", "";
    filmic: bool, "toggle", "";
    local_exposure: bool, "toggle", "";
    highlight_contrast: f32, "contrast", "";
    shadow_contrast: f32, "contrast", "";
    local_detail: f32, "strength", "";
    local_radius: f32, "radius", "%";
    exposure_mode: ExposureMode, "exposure_mode", "";
    exposure_ev: f32, "exposure", "EV";
    low_percent: f32, "percentile", "%";
    high_percent: f32, "percentile", "%";
    min_ev: f32, "exposure", "EV";
    max_ev: f32, "exposure", "EV";
    speed_up: f32, "adaptation_speed", "EV/s";
    speed_down: f32, "adaptation_speed", "EV/s";
    bloom: bool, "toggle", "";
    bloom_intensity: f32, "strength", "";
    bloom_threshold: f32, "threshold", "";
    bloom_knee: f32, "ratio", "";
    bloom_radius: f32, "radius", "";
    dof: bool, "toggle", "";
    focal_length: f32, "focal_length", "mm";
    focus_distance: f32, "distance", "m";
    aperture: f32, "aperture", "f";
    max_blur: f32, "radius", "px";
    motion_blur: bool, "toggle", "";
    shutter: f32, "ratio", "";
    max_trail: f32, "distance", "%";
    flare: bool, "toggle", "";
    flare_threshold: f32, "threshold", "";
    flare_intensity: f32, "strength", "";
    flare_size: f32, "scale", "";
    flare_tint: LinearColor => LinearColor, "linear_color", "";
    vignette: bool, "toggle", "";
    vignette_strength: f32, "strength", "";
    chromatic: bool, "toggle", "";
    chromatic_strength: f32, "strength", "";
    chromatic_start: f32, "ratio", "";
    white_balance: bool, "toggle", "";
    temperature: f32, "temperature", "K";
    tint: f32, "tint", "";
    grading: bool, "toggle", "";
    saturation: [f32; 4], "grading_rgb_master", "";
    contrast: [f32; 4], "grading_rgb_master", "";
    gamma: [f32; 4], "grading_rgb_master", "";
    gain: [f32; 4], "grading_rgb_master", "";
    offset: [f32; 4], "grading_rgb_master", "";
    grain: bool, "toggle", "";
    grain_strength: f32, "strength", "";
    grain_size: f32, "scale", "";
    sharpen: bool, "toggle", "";
    sharpen_strength: f32, "strength", "";
    sharpen_limit: f32, "limit", "";
}
