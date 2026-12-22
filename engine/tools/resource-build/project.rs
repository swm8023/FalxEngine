use falx_runtime::render::{LightingPath, PostProcessSettings};
use falx_runtime::{
    fileloader::{
        cooked::{
            AlphaMode, AnimationClipAsset, AnimatorData, CameraData, DetailLayer,
            EmissiveAnimation, EnvironmentData, LightData, LightKind, Lightmap, MaterialAsset,
            MeshRendererData, ReflectionProbe, SceneAsset, SceneEntityData, SceneGameplayData,
            TrackProperty, TransformTrack, Transmission, UiLayoutAsset, UiNodeDef,
        },
        uid::{AssetUid, builtin_uids},
    },
    foundation::{CameraPose, Error, Result, Transform, ensure},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ENGINE_PROJECT_VERSION: &str = "0.2";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ProjectManifest {
    pub name: String,
    #[serde(default = "default_engine_version")]
    pub engine_version: String,
    pub entry_scene: AssetUid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_startup_scene: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_environment: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_game_mode: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_ui: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_font: Option<AssetUid>,
}

fn default_engine_version() -> String {
    ENGINE_PROJECT_VERSION.to_owned()
}

impl ProjectManifest {
    pub fn effective_editor_startup_scene(&self) -> AssetUid {
        self.editor_startup_scene.unwrap_or(self.entry_scene)
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let mut out = vec![self.entry_scene];
        for uid in [
            self.editor_startup_scene,
            self.default_environment,
            self.default_game_mode,
            self.default_ui,
            self.default_font,
        ]
        .into_iter()
        .flatten()
        {
            if !uid.is_nil() && !out.contains(&uid) {
                out.push(uid);
            }
        }
        out
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("project.toml: {e}")))?;
        let manifest: Self =
            toml::from_str(text).map_err(|e| Error(format!("project.toml: {e}")))?;
        ensure(
            !manifest.name.trim().is_empty() && manifest.name.len() <= 128,
            "invalid project name",
        )?;
        ensure(
            !manifest.entry_scene.is_nil(),
            "project.toml entry_scene cannot be nil",
        )?;
        Ok(manifest)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize project.toml: {e}")))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RenderSettings {
    #[serde(default)]
    pub lighting_path: LightingPath,
    #[serde(default)]
    pub post_process: PostProcessSettings,
    #[serde(default = "default_shadow_map_size")]
    pub shadow_map_size: u32,
    #[serde(default = "default_max_lights")]
    pub max_lights: u32,
    #[serde(default = "default_exposure")]
    pub default_exposure: f32,
    #[serde(default)]
    pub pak_groups: BTreeMap<String, Vec<String>>,
}

fn default_shadow_map_size() -> u32 {
    2048
}
fn default_max_lights() -> u32 {
    8
}
fn default_exposure() -> f32 {
    1.0
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            lighting_path: LightingPath::default(),
            post_process: PostProcessSettings::default(),
            shadow_map_size: default_shadow_map_size(),
            max_lights: default_max_lights(),
            default_exposure: default_exposure(),
            pak_groups: BTreeMap::new(),
        }
    }
}

impl RenderSettings {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text =
            std::str::from_utf8(bytes).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        let settings: Self =
            toml::from_str(text).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        ensure(
            matches!(settings.shadow_map_size, 256 | 512 | 1024 | 2048 | 4096),
            "shadow_map_size must be a power of two in [256, 4096]",
        )?;
        ensure(
            (1..=falx_runtime::render::pbr::MAX_PUNCTUAL_LIGHTS as u32)
                .contains(&settings.max_lights),
            "max_lights must be in [1, 32]",
        )?;
        settings
            .post_process
            .validate()
            .map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        Ok(settings)
    }

    /// Preserve other settings (including unknown tool-specific tables).
    pub fn with_lighting_path_bytes(&self, original: Option<&[u8]>) -> Result<Vec<u8>> {
        let Some(bytes) = original else {
            return self.to_toml_bytes();
        };
        let mut table: toml::Table =
            toml::from_slice(bytes).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        table.insert(
            "lighting_path".into(),
            toml::Value::String(self.lighting_path.as_str().into()),
        );
        toml::to_string_pretty(&table)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize settings/render.toml: {e}")))
    }

    /// Preserve other settings (including unknown tool-specific tables).
    pub fn with_post_process_bytes(&self, original: Option<&[u8]>) -> Result<Vec<u8>> {
        let Some(bytes) = original else {
            return self.to_toml_bytes();
        };
        self.post_process.validate()?;
        let mut table: toml::Table =
            toml::from_slice(bytes).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        let value = toml::Value::try_from(self.post_process)
            .map_err(|e| Error(format!("serialize post_process: {e}")))?;
        table.insert("post_process".into(), value);
        toml::to_string_pretty(&table)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize settings/render.toml: {e}")))
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        self.post_process.validate()?;
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize settings/render.toml: {e}")))
    }
}

/// Native `.material.toml` authoring schema (no `.meta`, UID-only cross-asset references).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MaterialToml {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pbr: Option<Box<falx_runtime::fileloader::pbr::PbrFeatures>>,
    pub uid: AssetUid,
    #[serde(default = "builtin_uids::lit_shader")]
    pub shader: AssetUid,
    #[serde(default = "default_base_color")]
    pub base_color: [f32; 4],
    #[serde(default)]
    pub emissive_factor: [f32; 3],
    #[serde(default)]
    pub metallic: f32,
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    #[serde(default = "default_one")]
    pub normal_scale: f32,
    #[serde(default = "default_one")]
    pub occlusion_strength: f32,
    #[serde(default)]
    pub alpha_mode: AlphaMode,
    #[serde(default = "default_roughness")]
    pub alpha_cutoff: f32,
    #[serde(default)]
    pub double_sided: bool,
    #[serde(default = "default_uv_transform")]
    pub uv_transform: [f32; 4],
    #[serde(default)]
    pub sheen: f32,
    #[serde(default)]
    pub translucency: f32,
    #[serde(default)]
    pub clearcoat: f32,
    #[serde(default = "default_coat_roughness")]
    pub coat_roughness: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive_animation: Option<EmissiveAnimation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<DetailLayer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transmission: Option<Transmission>,
    #[serde(default)]
    pub base_color_texture: Option<AssetUid>,
    #[serde(default)]
    pub normal_texture: Option<AssetUid>,
    #[serde(default)]
    pub metallic_roughness_texture: Option<AssetUid>,
    #[serde(default)]
    pub occlusion_texture: Option<AssetUid>,
    #[serde(default)]
    pub emissive_texture: Option<AssetUid>,
}

fn default_coat_roughness() -> f32 {
    0.22
}
fn default_uv_transform() -> [f32; 4] {
    MaterialAsset::IDENTITY_UV
}
fn default_base_color() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}
fn default_roughness() -> f32 {
    0.5
}
fn default_one() -> f32 {
    1.0
}

impl MaterialToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize material.toml: {e}")))
    }

    pub fn to_cooked(&self) -> Result<MaterialAsset> {
        let asset = MaterialAsset {
            pbr: self.pbr.clone(),
            shader: self.shader,
            base_color: self.base_color,
            emissive_factor: self.emissive_factor,
            metallic: self.metallic,
            roughness: self.roughness,
            normal_scale: self.normal_scale,
            occlusion_strength: self.occlusion_strength,
            alpha_mode: self.alpha_mode,
            alpha_cutoff: self.alpha_cutoff,
            double_sided: self.double_sided,
            uv_transform: self.uv_transform,
            sheen: self.sheen,
            translucency: self.translucency,
            clearcoat: self.clearcoat,
            coat_roughness: self.coat_roughness,
            emissive_animation: self.emissive_animation,
            detail: self.detail,
            transmission: self.transmission,
            base_color_texture: self.base_color_texture,
            normal_texture: self.normal_texture,
            metallic_roughness_texture: self.metallic_roughness_texture,
            occlusion_texture: self.occlusion_texture,
            emissive_texture: self.emissive_texture,
        };
        asset.validate()?;
        Ok(asset)
    }

    pub fn from_cooked(uid: AssetUid, asset: &MaterialAsset) -> Self {
        Self {
            uid,
            pbr: asset.pbr.clone(),
            shader: asset.shader,
            base_color: asset.base_color,
            emissive_factor: asset.emissive_factor,
            metallic: asset.metallic,
            roughness: asset.roughness,
            normal_scale: asset.normal_scale,
            occlusion_strength: asset.occlusion_strength,
            alpha_mode: asset.alpha_mode,
            alpha_cutoff: asset.alpha_cutoff,
            double_sided: asset.double_sided,
            uv_transform: asset.uv_transform,
            sheen: asset.sheen,
            translucency: asset.translucency,
            clearcoat: asset.clearcoat,
            coat_roughness: asset.coat_roughness,
            emissive_animation: asset.emissive_animation,
            detail: asset.detail,
            transmission: asset.transmission,
            base_color_texture: asset.base_color_texture,
            normal_texture: asset.normal_texture,
            metallic_roughness_texture: asset.metallic_roughness_texture,
            occlusion_texture: asset.occlusion_texture,
            emissive_texture: asset.emissive_texture,
        }
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let mut out = vec![self.shader];
        for uid in [
            self.base_color_texture,
            self.normal_texture,
            self.metallic_roughness_texture,
            self.occlusion_texture,
            self.emissive_texture,
            self.detail.map(|d| d.texture),
        ]
        .into_iter()
        .flatten()
        {
            out.push(uid);
        }
        if let Some(pbr) = &self.pbr {
            out.extend(pbr.maps.values().filter_map(|m| m.texture));
        }
        out
    }
}

/// Native `.anim.toml` authoring schema (no `.meta`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimationToml {
    pub uid: AssetUid,
    pub name: String,
    pub duration: f32,
    #[serde(default = "default_true")]
    pub looping: bool,
    #[serde(default)]
    pub tracks: Vec<AnimationTrackToml>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimationTrackToml {
    pub target_node: String,
    pub property: TrackProperty,
    pub times: Vec<f32>,
    pub values: Vec<[f32; 4]>,
}

fn default_true() -> bool {
    true
}

impl AnimationToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize anim.toml: {e}")))
    }

    pub fn to_cooked(&self) -> Result<AnimationClipAsset> {
        let clip = AnimationClipAsset {
            name: self.name.clone(),
            duration: self.duration,
            looping: self.looping,
            tracks: self
                .tracks
                .iter()
                .map(|t| TransformTrack {
                    node_index: None,
                    interpolation: Default::default(),
                    target_node: t.target_node.clone(),
                    property: t.property,
                    times: t.times.clone(),
                    values: t.values.clone(),
                })
                .collect(),
        };
        clip.validate()?;
        Ok(clip)
    }

    pub fn from_cooked(uid: AssetUid, clip: &AnimationClipAsset) -> Self {
        Self {
            uid,
            name: clip.name.clone(),
            duration: clip.duration,
            looping: clip.looping,
            tracks: clip
                .tracks
                .iter()
                .map(|t| AnimationTrackToml {
                    target_node: t.target_node.clone(),
                    property: t.property,
                    times: t.times.clone(),
                    values: t.values.clone(),
                })
                .collect(),
        }
    }
}

/// Native `.scene.toml` authoring schema (no `.meta`, UID-only cross-asset references).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SceneToml {
    pub uid: AssetUid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gameplay: Option<SceneGameplayData>,
    #[serde(default)]
    pub entities: Vec<SceneEntityToml>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SceneEntityToml {
    pub id: u32,
    #[serde(default)]
    pub parent: Option<u32>,
    pub name: String,
    #[serde(default)]
    pub position: [f32; 3],
    #[serde(default)]
    pub rotation: [f32; 3],
    #[serde(default = "default_scale")]
    pub scale: [f32; 3],
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub mesh_renderer: Option<MeshRendererToml>,
    #[serde(default)]
    pub light: Option<LightToml>,
    #[serde(default)]
    pub camera: Option<CameraToml>,
    #[serde(default)]
    pub environment: Option<EnvironmentToml>,
    #[serde(default)]
    pub animator: Option<AnimatorToml>,
}

fn default_scale() -> [f32; 3] {
    [1.0, 1.0, 1.0]
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct MeshRendererToml {
    pub mesh: AssetUid,
    #[serde(default)]
    pub materials: Vec<Option<AssetUid>>,
    #[serde(default = "default_true")]
    pub cast_shadow: bool,
    #[serde(default = "default_true")]
    pub receive_shadow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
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

fn default_render_layer_mask() -> u32 {
    falx_runtime::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

fn is_default_render_layer_mask(mask: &u32) -> bool {
    *mask == falx_runtime::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LightToml {
    pub kind: LightKind,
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct CameraToml {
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EnvironmentToml {
    #[serde(default)]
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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimatorToml {
    pub clip: AssetUid,
    #[serde(default = "default_one")]
    pub speed: f32,
    #[serde(default = "default_true")]
    pub playing: bool,
    #[serde(default = "default_true")]
    pub looping: bool,
}

impl SceneToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize scene.toml: {e}")))
    }

    pub fn to_cooked(&self) -> Result<SceneAsset> {
        let scene = SceneAsset {
            lighting_path: Default::default(),
            post_process: Default::default(),
            gameplay: self.gameplay.unwrap_or_default(),
            name: self.name.clone(),
            entities: self
                .entities
                .iter()
                .map(|e| SceneEntityData {
                    id: e.id,
                    parent: e.parent,
                    name: e.name.clone(),
                    transform: Transform {
                        translation: e.position,
                        rotation: e.rotation,
                        scale: e.scale,
                    },
                    visible: e.visible,
                    mesh_renderer: e.mesh_renderer.as_ref().map(|mr| MeshRendererData {
                        mesh: mr.mesh,
                        materials: mr.materials.clone(),
                        cast_shadow: mr.cast_shadow,
                        receive_shadow: mr.receive_shadow,
                        lightmap: mr.lightmap,
                        reflection_plane: mr.reflection_plane,
                        render_layer_mask: mr.render_layer_mask,
                    }),
                    light: e.light.as_ref().map(|l| LightData {
                        kind: l.kind,
                        color: l.color,
                        intensity: l.intensity,
                        range: l.range,
                        inner_cone: l.inner_cone,
                        outer_cone: l.outer_cone,
                        cast_shadow: l.cast_shadow,
                        shadow_bias: l.shadow_bias,
                        source_radius: l.source_radius,
                        rect_size: l.rect_size,
                        baked_diffuse: l.baked_diffuse,
                        flicker: l.flicker,
                    }),
                    camera: e.camera.as_ref().map(|c| CameraData {
                        pose: CameraPose {
                            eye: c.eye,
                            look_at: c.look_at,
                            fov_y: c.fov_y,
                            near: c.near,
                            far: c.far,
                        },
                        is_main: c.is_main,
                        exposure: c.exposure,
                    }),
                    environment: e.environment.as_ref().map(|env| EnvironmentData {
                        ibl: env.ibl,
                        skybox_intensity: env.skybox_intensity,
                        ibl_intensity: env.ibl_intensity,
                        ambient_color: env.ambient_color,
                        ambient_intensity: env.ambient_intensity,
                        probe: env.probe,
                    }),
                    animator: e.animator.as_ref().map(|a| AnimatorData {
                        clip: a.clip,
                        speed: a.speed,
                        playing: a.playing,
                        looping: a.looping,
                    }),
                })
                .collect(),
        };
        scene.validate()?;
        Ok(scene)
    }

    pub fn from_cooked(uid: AssetUid, scene: &SceneAsset) -> Self {
        Self {
            uid,
            name: scene.name.clone(),
            gameplay: (!scene.gameplay.is_empty()).then_some(scene.gameplay),
            entities: scene
                .entities
                .iter()
                .map(|e| SceneEntityToml {
                    id: e.id,
                    parent: e.parent,
                    name: e.name.clone(),
                    position: e.transform.translation,
                    rotation: e.transform.rotation,
                    scale: e.transform.scale,
                    visible: e.visible,
                    mesh_renderer: e.mesh_renderer.as_ref().map(|mr| MeshRendererToml {
                        mesh: mr.mesh,
                        materials: mr.materials.clone(),
                        cast_shadow: mr.cast_shadow,
                        receive_shadow: mr.receive_shadow,
                        lightmap: mr.lightmap,
                        reflection_plane: mr.reflection_plane,
                        render_layer_mask: mr.render_layer_mask,
                    }),
                    light: e.light.as_ref().map(|l| LightToml {
                        kind: l.kind,
                        color: l.color,
                        intensity: l.intensity,
                        range: l.range,
                        inner_cone: l.inner_cone,
                        outer_cone: l.outer_cone,
                        cast_shadow: l.cast_shadow,
                        shadow_bias: l.shadow_bias,
                        source_radius: l.source_radius,
                        rect_size: l.rect_size,
                        baked_diffuse: l.baked_diffuse,
                        flicker: l.flicker,
                    }),
                    camera: e.camera.as_ref().map(|c| CameraToml {
                        eye: c.pose.eye,
                        look_at: c.pose.look_at,
                        fov_y: c.pose.fov_y,
                        near: c.pose.near,
                        far: c.pose.far,
                        is_main: c.is_main,
                        exposure: c.exposure,
                    }),
                    environment: e.environment.as_ref().map(|env| EnvironmentToml {
                        ibl: env.ibl,
                        skybox_intensity: env.skybox_intensity,
                        ibl_intensity: env.ibl_intensity,
                        ambient_color: env.ambient_color,
                        ambient_intensity: env.ambient_intensity,
                        probe: env.probe,
                    }),
                    animator: e.animator.as_ref().map(|a| AnimatorToml {
                        clip: a.clip,
                        speed: a.speed,
                        playing: a.playing,
                        looping: a.looping,
                    }),
                })
                .collect(),
        }
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let mut out = Vec::new();
        if let Some(gp) = &self.gameplay {
            if let Some(gm) = gp.game_mode
                && !gm.is_nil()
            {
                out.push(gm);
            }
            if let Some(ui) = gp.initial_ui
                && !ui.is_nil()
            {
                out.push(ui);
            }
        }
        for e in &self.entities {
            if let Some(mr) = &e.mesh_renderer {
                out.push(mr.mesh);
                if let Some(map) = mr.lightmap {
                    out.push(map.texture);
                }
                for m in mr.materials.iter().flatten() {
                    out.push(*m);
                }
            }
            if let Some(env) = &e.environment
                && let Some(ibl) = env.ibl
            {
                out.push(ibl);
            }
            if let Some(a) = &e.animator {
                out.push(a.clip);
            }
        }
        out
    }
}

/// Native `.ui.toml` authoring schema (no `.meta`, UID-only cross-asset references).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct UiLayoutToml {
    pub uid: AssetUid,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_font: Option<AssetUid>,
    #[serde(default)]
    pub nodes: Vec<UiNodeDef>,
}

impl UiLayoutToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        toml::to_string_pretty(self)
            .map(String::into_bytes)
            .map_err(|e| Error(format!("serialize ui.toml: {e}")))
    }

    pub fn to_cooked(&self) -> Result<UiLayoutAsset> {
        let asset = UiLayoutAsset {
            name: self.name.clone(),
            default_font: self.default_font,
            nodes: self.nodes.clone(),
        };
        asset.validate()?;
        Ok(asset)
    }

    pub fn from_cooked(uid: AssetUid, layout: &UiLayoutAsset) -> Self {
        Self {
            uid,
            name: layout.name.clone(),
            default_font: layout.default_font,
            nodes: layout.nodes.clone(),
        }
    }

    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        let asset = UiLayoutAsset {
            name: self.name.clone(),
            default_font: self.default_font,
            nodes: self.nodes.clone(),
        };
        asset.dependencies()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShaderUidHeader {
    #[serde(default)]
    pub uid: Option<AssetUid>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_post_process_preserves_unknown_sections_and_pak_groups() {
        let old = b"shadow_map_size = 512\n[studio]\ngrid = true\n[pak_groups]\nprops = ['/assets/props/']";
        let mut settings = RenderSettings::parse(old).unwrap();
        assert!(!settings.post_process.enabled());
        settings.post_process.taa = true;
        settings.post_process.saturation = [0.82, 0.85, 1., 1.];
        let saved = settings.with_post_process_bytes(Some(old)).unwrap();
        let table: toml::Table = toml::from_slice(&saved).unwrap();
        assert_eq!(table["studio"]["grid"].as_bool(), Some(true));
        assert_eq!(RenderSettings::parse(&saved).unwrap(), settings);
        let partial = RenderSettings::parse(b"[post_process]\nexposure_mode='manual'").unwrap();
        assert_eq!(
            partial.post_process.exposure_mode,
            falx_runtime::render::ExposureMode::Manual
        );
        assert_eq!(partial.post_process.history_weight, 0.9);
        assert!(partial.post_process.enabled());
    }

    #[test]
    fn editing_lighting_path_preserves_unknown_sections_and_post_process() {
        let old = b"shadow_map_size = 512\n[post_process]\ntaa = true\n[studio]\ngrid = true\n";
        let mut settings = RenderSettings::parse(old).unwrap();
        assert_eq!(settings.lighting_path, LightingPath::Deferred);
        for path in [
            LightingPath::DeferredPrimary,
            LightingPath::TiledForward,
            LightingPath::Forward,
            LightingPath::Deferred,
        ] {
            settings.lighting_path = path;
            let saved = settings.with_lighting_path_bytes(Some(old)).unwrap();
            let table: toml::Table = toml::from_slice(&saved).unwrap();
            assert_eq!(table["studio"]["grid"].as_bool(), Some(true));
            assert_eq!(table["post_process"]["taa"].as_bool(), Some(true));
            assert_eq!(RenderSettings::parse(&saved).unwrap(), settings);
        }
        assert!(RenderSettings::parse(b"lighting_path = 'bogus'\n").is_err());
    }

    #[test]
    fn reject_bad_post_process_fields_even_when_disabled() {
        for (params, field) in [
            ("low_percent=80\nhigh_percent=80", "low_percent"),
            ("min_ev=4\nmax_ev=-1", "min_ev"),
            ("temperature=nan", "temperature"),
            ("history_weight=0.99", "history_weight"),
            ("aperture=0", "aperture"),
            ("focal_length=-10", "focal_length"),
            ("focus_distance=0.05\nfocal_length=50", "focus_distance"),
            ("gamma=[1,1,1,0]", "gamma[3]"),
            ("sharpen_limit=inf", "sharpen_limit"),
        ] {
            let source = format!("[post_process]\n{params}");
            let error = RenderSettings::parse(source.as_bytes()).unwrap_err();
            assert!(
                error.0.contains(&format!("post_process.{field}")),
                "{error}"
            );
        }
    }

    #[test]
    fn project_manifest_scene_gameplay_and_ui_layout_toml_roundtrip() {
        use falx_runtime::fileloader::cooked::{
            UiImageDef, UiImageScaleMode, UiVal, UiWidgetDef,
        };
        let s1 = AssetUid::deterministic("demo", "/assets/scenes/title");
        let s2 = AssetUid::deterministic("demo", "/assets/scenes/arena");
        let gm = AssetUid::deterministic("demo", "/scripts/title_mode");
        let ui = AssetUid::deterministic("demo", "/assets/ui/title");
        let font = AssetUid::deterministic("demo", "/assets/fonts/sans");
        let tex = AssetUid::deterministic("demo", "/assets/textures/panel");

        let legacy = ProjectManifest::parse(
            format!("name = 'Legacy'\nentry_scene = '{s1}'\n").as_bytes(),
        )
        .unwrap();
        assert_eq!(legacy.effective_editor_startup_scene(), s1);
        assert!(legacy.default_game_mode.is_none());

        let full = ProjectManifest {
            name: "Demo".into(),
            engine_version: ENGINE_PROJECT_VERSION.into(),
            entry_scene: s1,
            editor_startup_scene: Some(s2),
            default_environment: None,
            default_game_mode: Some(gm),
            default_ui: Some(ui),
            default_font: Some(font),
        };
        let reparsed = ProjectManifest::parse(&full.to_toml_bytes().unwrap()).unwrap();
        assert_eq!(reparsed, full);
        assert_eq!(reparsed.effective_editor_startup_scene(), s2);

        let scene = SceneToml {
            uid: s1,
            name: "Title".into(),
            gameplay: Some(SceneGameplayData {
                game_mode: Some(gm),
                initial_ui: Some(ui),
            }),
            entities: vec![],
        };
        let scene_reparsed =
            SceneToml::parse("title.scene.toml", &scene.to_toml_bytes().unwrap()).unwrap();
        assert_eq!(scene_reparsed, scene);
        assert!(scene_reparsed.referenced_uids().contains(&gm));
        assert!(scene_reparsed.referenced_uids().contains(&ui));

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        let mut child = UiNodeDef {
            id: "radio_a".into(),
            parent: Some("root".into()),
            image: Some(UiImageDef {
                texture: tex,
                tint: [1.0; 4],
                scale_mode: UiImageScaleMode::Stretch,
            }),
            widget: Some(UiWidgetDef::RadioButton {
                group: "difficulty".into(),
                value: "normal".into(),
                dot_color: [0.2, 0.6, 1.0, 1.0],
                disabled: false,
            }),
            ..Default::default()
        };
        child.style.width = UiVal::Px(120.0);
        let layout = UiLayoutToml {
            uid: ui,
            name: "TitleLayout".into(),
            default_font: Some(font),
            nodes: vec![root, child],
        };
        let layout_reparsed =
            UiLayoutToml::parse("title.ui.toml", &layout.to_toml_bytes().unwrap()).unwrap();
        assert_eq!(layout_reparsed, layout);
        assert_eq!(layout_reparsed.to_cooked().unwrap().nodes.len(), 2);
    }
}
