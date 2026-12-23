use super::{
    Component,
    document::{FalxComponent, Registry},
};
use crate::fileloader::{
    cooked::{
        LightKind, Lightmap, ReflectionProbe, UiBorderDef, UiImageDef, UiOutlineDef, UiStyleDef,
        UiTextDef, UiWidgetDef,
    },
    uid::AssetUid,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
fn default_true() -> bool {
    true
}
fn default_one() -> f32 {
    1.0
}
fn default_scale() -> [f32; 3] {
    [1.; 3]
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub key: u32,
    pub behavior: AssetUid,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub overrides: BTreeMap<String, serde_json::Value>,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.name")]
pub struct DisplayName {
    pub value: String,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.hierarchy")]
pub struct Hierarchy {
    #[serde(default)]
    pub parent: Option<u32>,
    pub order: u32,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.transform")]
pub struct Pose {
    #[serde(default)]
    pub translation: [f32; 3],
    #[serde(default)]
    pub rotation: [f32; 3],
    #[serde(default = "default_scale")]
    pub scale: [f32; 3],
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.visibility")]
pub struct Visible {
    #[serde(default = "default_true")]
    pub value: bool,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.editor_only", addable)]
pub struct EditorOnly {}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.ui_document", addable)]
pub struct UiDocument {
    #[falx(kind = "asset:UiLayout", label = "UI 资源")]
    pub asset: AssetUid,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.behaviors", addable)]
pub struct Behaviors {
    #[serde(default)]
    pub bindings: Vec<Binding>,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.layout")]
pub struct Layout {
    #[serde(default)]
    pub value: UiStyleDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.widget")]
pub struct Widget {
    pub value: UiWidgetDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.text")]
pub struct Text {
    pub value: UiTextDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.border")]
pub struct Border {
    pub value: UiBorderDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.outline")]
pub struct Outline {
    pub value: UiOutlineDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.background")]
pub struct Background {
    pub value: [f32; 4],
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.image")]
pub struct Image {
    pub value: UiImageDef,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.stacking")]
pub struct Stacking {
    #[serde(default)]
    pub z_index: i32,
    #[serde(default)]
    pub global_z_index: Option<i32>,
}
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.mesh_renderer", addable)]
pub struct MeshRendererSpec {
    #[falx(kind = "asset:Mesh")]
    pub mesh: AssetUid,
    #[serde(default, with = "material_slots")]
    #[falx(kind = "asset:Material")]
    pub materials: Vec<Option<AssetUid>>,
    #[serde(default = "default_true")]
    pub cast_shadow: bool,
    #[serde(default = "default_true")]
    pub receive_shadow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[falx(kind = "asset:Texture")]
    pub lightmap: Option<Lightmap>,
    /// Local plane (normal.xyz, signed offset). Only coplanar fragments receive the reflection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflection_plane: Option<[f32; 4]>,
    #[serde(
        default = "default_render_layer_mask",
        skip_serializing_if = "is_default_render_layer_mask"
    )]
    pub render_layer_mask: u32,
}

// Empty slots still occupy an index. TOML has no null literal, and an empty
// string is never a valid asset UID.
mod material_slots {
    use super::*;
    pub fn serialize<S: serde::Serializer>(
        slots: &[Option<AssetUid>],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(
            slots
                .iter()
                .map(|id| id.map(|uid| uid.to_canonical()).unwrap_or_default()),
        )
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Option<AssetUid>>, D::Error> {
        Vec::<Option<String>>::deserialize(deserializer)?
            .into_iter()
            .map(|s| {
                s.filter(|id| !id.is_empty())
                    .map(|id| AssetUid::parse(&id).map_err(serde::de::Error::custom))
                    .transpose()
            })
            .collect()
    }
}

fn default_render_layer_mask() -> u32 {
    crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

fn is_default_render_layer_mask(mask: &u32) -> bool {
    *mask == crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.light", addable)]
pub struct LightSpec {
    pub kind: LightKind,
    #[falx(label = "颜色", color)]
    #[serde(default = "default_light_color")]
    pub color: [f32; 3],
    #[serde(default = "default_light_intensity")]
    pub intensity: f32,
    #[serde(default = "default_light_range")]
    pub range: f32,
    #[serde(default = "default_inner_cone")]
    pub inner_cone: f32,
    #[serde(default = "default_outer_cone")]
    pub outer_cone: f32,
    #[serde(default = "default_true")]
    pub cast_shadow: bool,
    #[serde(default = "default_shadow_bias")]
    pub shadow_bias: f32,
    #[serde(default)]
    pub source_radius: f32,
    #[serde(default = "default_rect_size")]
    pub rect_size: [f32; 2],
    #[serde(default)]
    pub baked_diffuse: f32,
    #[serde(default)]
    pub flicker: f32,
}

fn default_rect_size() -> [f32; 2] {
    [1., 1.]
}
fn default_light_color() -> [f32; 3] {
    [1.0, 0.96, 0.9]
}
fn default_light_intensity() -> f32 {
    3.0
}
fn default_light_range() -> f32 {
    20.0
}
fn default_inner_cone() -> f32 {
    0.4
}
fn default_outer_cone() -> f32 {
    0.6
}
fn default_shadow_bias() -> f32 {
    0.002
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.camera", addable)]
pub struct CameraSpec {
    pub eye: [f32; 3],
    pub look_at: [f32; 3],
    #[serde(default = "default_fov")]
    pub fov_y: f32,
    #[serde(default = "default_near")]
    pub near: f32,
    #[serde(default = "default_far")]
    pub far: f32,
    #[serde(default = "default_true")]
    pub is_main: bool,
    #[serde(default = "default_one")]
    pub exposure: f32,
}

fn default_fov() -> f32 {
    std::f32::consts::FRAC_PI_4
}
fn default_near() -> f32 {
    0.1
}
fn default_far() -> f32 {
    200.0
}

#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.environment", addable)]
pub struct EnvironmentSpec {
    #[serde(default)]
    #[falx(kind = "asset:Ibl")]
    pub ibl: Option<AssetUid>,
    #[serde(default = "default_one")]
    pub skybox_intensity: f32,
    #[serde(default = "default_one")]
    pub ibl_intensity: f32,
    #[serde(default = "default_ambient_color")]
    pub ambient_color: [f32; 3],
    #[serde(default = "default_ambient_intensity")]
    pub ambient_intensity: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub probe: Option<ReflectionProbe>,
}

fn default_ambient_color() -> [f32; 3] {
    [0.15, 0.18, 0.24]
}
fn default_ambient_intensity() -> f32 {
    0.25
}

#[derive(Component, FalxComponent, Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[falx(key = "falx.animator", addable)]
pub struct AnimatorSpec {
    #[falx(kind = "asset:AnimationClip")]
    pub clip: AssetUid,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
}

pub(super) fn register(r: &mut Registry) -> crate::foundation::Result<()> {
    r.register::<DisplayName>()?;
    r.register::<Hierarchy>()?;
    r.register::<Pose>()?;
    r.register::<Visible>()?;
    r.register::<EditorOnly>()?;
    r.register::<UiDocument>()?;
    r.register::<Behaviors>()?;
    r.register::<Layout>()?;
    r.register::<Widget>()?;
    r.register::<Text>()?;
    r.register::<Border>()?;
    r.register::<Outline>()?;
    r.register::<Background>()?;
    r.register::<Image>()?;
    r.register::<Stacking>()?;
    r.register::<MeshRendererSpec>()?;
    r.register::<LightSpec>()?;
    r.register::<EnvironmentSpec>()?;
    r.register::<AnimatorSpec>()?;
    r.register::<CameraSpec>()?;
    Ok(())
}
