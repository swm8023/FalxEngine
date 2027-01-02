pub use crate::legacy_v1_toml::MaterialToml;
use falx_runtime::render::{LightingPath, RenderQualitySettings, SunCascades, default_max_lights};
use falx_runtime::residency::AssetBudgetConfig;
use falx_runtime::rig::Interpolation;
use falx_runtime::window::{WINDOW_SETTINGS_PATH, WindowConfig};
use falx_runtime::{
    fileloader::{
        cooked::{
            AnimationClipAsset, SceneAsset, TrackProperty, TransformTrack, UiLayoutAsset, UiNodeDef,
        },
        uid::AssetUid,
    },
    foundation::{Error, Result, ensure},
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
        crate::compact_toml::to_compact_toml_bytes(
            self,
            &["name", "engine_version", "entry_scene"],
        )
        .map_err(|e| Error(format!("serialize project.toml: {e}")))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StreamingBudgetOverrides {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<AssetBudgetConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pc: Option<AssetBudgetConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub web: Option<AssetBudgetConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub android: Option<AssetBudgetConfig>,
}

impl StreamingBudgetOverrides {
    pub fn is_empty(&self) -> bool {
        self.default.is_none()
            && self.pc.is_none()
            && self.web.is_none()
            && self.android.is_none()
    }

    pub fn resolve_for(&self, platform: &str) -> AssetBudgetConfig {
        let specific = match platform {
            "web" => self.web,
            "android" => self.android,
            "pc" | "dx12" | "vulkan" => self.pc,
            _ => None,
        };
        specific.or(self.default).unwrap_or_else(|| match platform {
            "web" => AssetBudgetConfig::web_default(),
            "android" => AssetBudgetConfig::android_default(),
            _ => AssetBudgetConfig::pc_default(),
        })
    }

    pub fn validate(&self) -> Result<()> {
        for cfg in [self.default, self.pc, self.web, self.android]
            .into_iter()
            .flatten()
        {
            cfg.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StreamingSettings {
    #[serde(default, skip_serializing_if = "StreamingBudgetOverrides::is_empty")]
    pub budget: StreamingBudgetOverrides,
}

impl StreamingSettings {
    pub fn is_default(&self) -> bool {
        self.budget.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct RenderSettings {
    #[serde(default)]
    pub lighting_path: LightingPath,
    #[serde(default)]
    pub post_process: RenderQualitySettings,
    #[serde(default = "default_shadow_map_size")]
    pub shadow_map_size: u32,
    /// Published in boot.json so a settings-only change reuses cached scenes and maps.
    #[serde(default, skip_serializing_if = "SunCascades::is_default")]
    pub sun_cascades: SunCascades,
    /// Local lights per camera, excluding its primary directional light.
    /// Missing settings keep the pre-budget shader capacity for older projects.
    #[serde(default = "default_max_lights")]
    pub max_lights: u32,
    #[serde(default = "default_exposure")]
    pub default_exposure: f32,
    #[serde(default)]
    pub pak_groups: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "StreamingSettings::is_default")]
    pub streaming: StreamingSettings,
}

fn default_shadow_map_size() -> u32 {
    2048
}
fn default_exposure() -> f32 {
    1.0
}

impl Default for RenderSettings {
    fn default() -> Self {
        Self {
            lighting_path: LightingPath::default(),
            post_process: RenderQualitySettings::default(),
            shadow_map_size: default_shadow_map_size(),
            sun_cascades: SunCascades::default(),
            max_lights: default_max_lights(),
            default_exposure: default_exposure(),
            pak_groups: BTreeMap::new(),
            streaming: StreamingSettings::default(),
        }
    }
}

impl RenderSettings {
    /// Apply the project baseline only to the copy being published. The
    /// source cache remains reusable after a settings-only change.
    pub fn apply_to_scene(&self, scene: &mut SceneAsset) {
        scene.lighting_path = self.lighting_path;
        scene.post_process = self.post_process;
    }

    pub fn apply_to_map(
        &self,
        manifest: &mut falx_runtime::fileloader::world_format::WorldManifest,
    ) {
        manifest.lighting_path = self.lighting_path;
        manifest.post_process = self.post_process;
    }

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
        settings
            .streaming
            .budget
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
        if self.lighting_path == LightingPath::default() {
            table.remove("lighting_path");
        } else {
            table.insert(
                "lighting_path".into(),
                toml::Value::String(self.lighting_path.as_str().into()),
            );
        }
        Ok(crate::compact_toml::to_compact_toml_bytes_table(&table))
    }

    /// Patch just the three owned keys. Retain extensions even when resetting
    /// every known key, and keep all other tables in their original TOML types.
    pub fn with_sun_cascades_bytes(&self, original: Option<&[u8]>) -> Result<Vec<u8>> {
        let Some(bytes) = original else {
            return self.to_toml_bytes();
        };
        let patch =
            falx_runtime::fileloader::ecs_asset::prune_serde_defaults(&self.sun_cascades, &[])?;
        Self::parse(bytes)?;
        let mut table: toml::Table =
            toml::from_slice(bytes).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        let section = table
            .entry("sun_cascades")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or_else(|| Error("settings/render.toml: expected a sun_cascades table".into()))?;
        for key in ["count", "distance", "overlap"] {
            section.remove(key);
        }
        section.extend(crate::compact_toml::json_to_toml_table(&patch)?);
        if section.is_empty() {
            table.remove("sun_cascades");
        }
        Ok(crate::compact_toml::to_compact_toml_bytes_table(&table))
    }

    /// Preserve other settings (including unknown tool-specific tables).
    pub fn with_post_process_bytes(&self, original: Option<&[u8]>) -> Result<Vec<u8>> {
        let Some(bytes) = original else {
            return self.to_toml_bytes();
        };
        self.post_process.validate()?;
        let mut table: toml::Table =
            toml::from_slice(bytes).map_err(|e| Error(format!("settings/render.toml: {e}")))?;
        let pruned = falx_runtime::fileloader::ecs_asset::prune_serde_defaults(&self.post_process, &[])
            .map_err(|e| Error(format!("serialize post_process: {e}")))?;
        let pp_table = crate::compact_toml::json_to_toml_table(&pruned)
            .map_err(|e| Error(format!("serialize post_process: {e}")))?;
        if pp_table.is_empty() {
            table.remove("post_process");
        } else {
            table.insert("post_process".into(), toml::Value::Table(pp_table));
        }
        Ok(crate::compact_toml::to_compact_toml_bytes_table(&table))
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        self.post_process.validate()?;
        crate::compact_toml::to_compact_toml_bytes(self, &[])
            .map_err(|e| Error(format!("serialize settings/render.toml: {e}")))
    }
}

/// Project-level startup window & frame-pacing configuration (`settings/window.toml`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(transparent)]
pub struct WindowSettings(pub WindowConfig);

impl WindowSettings {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes)
            .map_err(|e| Error(format!("{WINDOW_SETTINGS_PATH}: {e}")))?;
        let config: WindowConfig =
            toml::from_str(text).map_err(|e| Error(format!("{WINDOW_SETTINGS_PATH}: {e}")))?;
        config
            .validate()
            .map_err(|e| Error(format!("{WINDOW_SETTINGS_PATH}: {e}")))?;
        Ok(Self(config))
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        self.0
            .validate()
            .map_err(|e| Error(format!("{WINDOW_SETTINGS_PATH}: {e}")))?;
        crate::compact_toml::to_compact_toml_bytes(&self.0, &[])
            .map_err(|e| Error(format!("serialize {WINDOW_SETTINGS_PATH}: {e}")))
    }
}

/// Native `.anim.toml` authoring schema (no `.meta`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimationToml {
    pub uid: AssetUid,
    pub name: String,
    pub duration: f32,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub looping: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tracks: Vec<AnimationTrackToml>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct AnimationTrackToml {
    pub target_node: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_index: Option<u32>,
    #[serde(default, skip_serializing_if = "is_linear")]
    pub interpolation: Interpolation,
    pub property: TrackProperty,
    pub times: Vec<f32>,
    pub values: Vec<[f32; 4]>,
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn is_linear(value: &Interpolation) -> bool {
    *value == Interpolation::Linear
}

impl AnimationToml {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let text = std::str::from_utf8(bytes).map_err(|e| Error(format!("{path}: {e}")))?;
        let parsed: Self = toml::from_str(text).map_err(|e| Error(format!("{path}: {e}")))?;
        ensure(!parsed.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
        Ok(parsed)
    }

    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        // The explicit defaults above avoid re-deserializing all keyframes for
        // every field considered by the generic TOML default-pruning pass.
        crate::compact_toml::to_compact_toml_bytes_raw(self)
            .map_err(|e| Error(format!("serialize anim.toml: {e}")))
    }

    pub fn to_cooked(&self) -> Result<AnimationClipAsset> {
        ensure(self.name.len() <= 256, "animation name exceeds 256 bytes")?;
        for track in &self.tracks {
            ensure(
                track.node_index != Some(u32::MAX),
                "animation node_index u32::MAX is reserved",
            )?;
            ensure(
                track.target_node.len() <= 512 && track.times.len() <= 100_000,
                "animation path or key count exceeds cooked format limits",
            )?;
        }
        let clip = AnimationClipAsset {
            name: self.name.clone(),
            duration: self.duration,
            looping: self.looping,
            tracks: self
                .tracks
                .iter()
                .map(|t| TransformTrack {
                    node_index: t.node_index,
                    interpolation: t.interpolation,
                    target_node: t.target_node.clone(),
                    property: t.property,
                    times: t.times.clone(),
                    values: t.values.clone(),
                })
                .collect(),
            compressed: None,
        };
        clip.validate()?;
        Ok(clip)
    }

    pub fn from_cooked(uid: AssetUid, clip: &AnimationClipAsset) -> Self {
        let raw = clip.to_uncompressed();
        Self {
            uid,
            name: raw.name,
            duration: raw.duration,
            looping: raw.looping,
            tracks: raw
                .tracks
                .into_iter()
                .map(|t| AnimationTrackToml {
                    target_node: t.target_node,
                    node_index: t.node_index,
                    interpolation: t.interpolation,
                    property: t.property,
                    times: t.times,
                    values: t.values,
                })
                .collect(),
        }
    }
}

pub use falx_runtime::fileloader::ecs_asset::{Document, Record};
use falx_runtime::scene::components::{
    Behaviors, Binding, DisplayName, Hierarchy, Pose, UiDocument, Visible,
};
pub use falx_runtime::scene::components::{
    AnimatorSpec as AnimatorToml, CameraSpec as CameraToml, EnvironmentSpec as EnvironmentToml,
    LightSpec as LightToml, MeshRendererSpec as MeshRendererToml,
};

/// Creation defaults only. Extra registered components live in the world and never pass through a template.
#[derive(Clone, Debug, PartialEq)]
pub struct SceneTemplate {
    pub id: u32,
    pub parent: Option<u32>,
    pub name: String,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
    pub visible: bool,
    pub mesh_renderer: Option<MeshRendererToml>,
    pub light: Option<LightToml>,
    pub camera: Option<CameraToml>,
    pub environment: Option<EnvironmentToml>,
    pub animator: Option<AnimatorToml>,
}
impl SceneTemplate {
    pub fn create(self, order: u32) -> Record {
        let mut row = Record::new(self.id);
        row.put(DisplayName { value: self.name });
        row.put(Hierarchy {
            parent: self.parent,
            order,
        });
        row.put(Pose {
            translation: self.position,
            rotation: self.rotation,
            scale: self.scale,
        });
        row.put(Visible {
            value: self.visible,
        });
        if let Some(x) = self.mesh_renderer {
            row.put(x);
        }
        if let Some(x) = self.light {
            row.put(x);
        }
        if let Some(x) = self.camera {
            row.put(x);
        }
        if let Some(x) = self.environment {
            row.put(x);
        }
        if let Some(x) = self.animator {
            row.put(x);
        }
        row
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct Source<const UI: bool>(pub Document);
pub type SceneToml = Source<false>;
pub type UiLayoutToml = Source<true>;
impl<const UI: bool> std::ops::Deref for Source<UI> {
    type Target = Document;
    fn deref(&self) -> &Document {
        &self.0
    }
}
impl<const UI: bool> std::ops::DerefMut for Source<UI> {
    fn deref_mut(&mut self) -> &mut Document {
        &mut self.0
    }
}
impl<const UI: bool> Source<UI> {
    pub fn parse(path: &str, bytes: &[u8]) -> Result<Self> {
        let mut d: Document = toml::from_slice(bytes)
            .map_err(|e| Error(format!("{path}: expected falx.ecs: {e}")))?;
        ensure(
            d.kind == if UI { "ui" } else { "scene" },
            &format!("{path}: incorrect asset kind"),
        )?;
        d.normalize().map_err(|e| Error(format!("{path}: {e}")))?;
        Ok(Self(d))
    }
    pub fn to_toml_bytes(&self) -> Result<Vec<u8>> {
        let compact = self.0.to_compact_value()?;
        if !UI {
            crate::volume::check_local(self)?;
        }
        let table = crate::compact_toml::json_to_toml_table(&compact)?;
        Ok(crate::compact_toml::to_compact_toml_bytes_table(&table))
    }
    pub fn referenced_uids(&self) -> Vec<AssetUid> {
        self.dependencies()
    }
}
impl Source<false> {
    /// Project-aware save. Validate the proposed document before replacing
    /// the old source, including declarations from maps placing this scene.
    pub fn to_toml_bytes_with_registry(
        &self,
        registry: &crate::registry::AssetRegistry,
        read: impl FnMut(&str) -> Result<Vec<u8>>,
    ) -> Result<Vec<u8>> {
        use falx_runtime::fileloader::world_format::cell_codec::Purpose;
        crate::volume::validate_scene(self, registry, Purpose::Edit, read)?;
        self.to_toml_bytes()
    }

    pub fn new(uid: AssetUid, name: String, nodes: Vec<SceneTemplate>) -> Self {
        let mut d = Document::new("scene", uid, name);
        d.next_id = nodes
            .iter()
            .map(|e| e.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        d.entities = nodes
            .into_iter()
            .enumerate()
            .map(|(i, n)| n.create(i as u32))
            .collect();
        Self(d)
    }
    pub fn with_controller(mut self, behavior: AssetUid, ui: AssetUid) -> Self {
        let mut row = Record::new(self.next_id);
        row.put(DisplayName {
            value: "Controller".into(),
        });
        row.put(Hierarchy {
            parent: None,
            order: self.entities.len() as u32,
        });
        row.put(Pose {
            translation: [0.; 3],
            rotation: [0.; 3],
            scale: [1.; 3],
        });
        row.put(Visible { value: true });
        row.put(UiDocument { asset: ui });
        row.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                enabled: true,
                behavior,
                overrides: Default::default(),
            }],
        });
        self.next_id += 1;
        self.entities.push(row);
        self
    }
    pub fn to_cooked(&self) -> Result<SceneAsset> {
        Self(self.for_play()?).editor_scene()
    }
    pub fn editor_scene(&self) -> Result<SceneAsset> {
        let scene = SceneAsset {
            world_partition: self.world_partition.clone(),
            name: self.name.clone(),
            entities: self.entities.clone(),
            ..Default::default()
        };
        scene.validate()?;
        Ok(scene)
    }
    pub fn from_cooked(uid: AssetUid, scene: &SceneAsset) -> Self {
        let mut d = Document::new("scene", uid, scene.name.clone());
        d.world_partition = scene.world_partition.clone();
        d.entities = scene.entities.clone();
        d.next_id = d
            .entities
            .iter()
            .map(|e| e.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        Self(d)
    }
}
impl Source<true> {
    pub fn new(uid: AssetUid, name: String, font: Option<AssetUid>, nodes: Vec<UiNodeDef>) -> Self {
        Self::from_cooked(
            uid,
            &UiLayoutAsset {
                name,
                default_font: font,
                nodes: UiLayoutAsset::records(nodes),
            },
        )
    }
    pub fn to_cooked(&self) -> Result<UiLayoutAsset> {
        Self(self.for_play()?).editor_layout()
    }
    pub fn editor_layout(&self) -> Result<UiLayoutAsset> {
        let layout = UiLayoutAsset {
            name: self.name.clone(),
            default_font: self.default_font,
            nodes: self.entities.clone(),
        };
        layout.validate()?;
        Ok(layout)
    }
    pub fn from_cooked(uid: AssetUid, layout: &UiLayoutAsset) -> Self {
        let mut d = Document::new("ui", uid, layout.name.clone());
        d.default_font = layout.default_font;
        d.entities = layout.nodes.clone();
        d.next_id = d
            .entities
            .iter()
            .map(|e| e.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        Self(d)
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
    fn sun_cascades_defaults_partial_tables_and_f32_boundaries() {
        let defaults = RenderSettings::default();
        assert!(defaults.to_toml_bytes().unwrap().is_empty());
        for input in [
            "",
            "shadow_map_size = 512",
            "[sun_cascades]",
            "sun_cascades = {}",
        ] {
            let settings = RenderSettings::parse(input.as_bytes()).unwrap();
            assert_eq!(settings.sun_cascades, SunCascades::default());
        }
        for (text, count, distance, overlap) in [
            ("count = 2", 2, 100., 0.1),
            ("distance = 123.625", 1, 123.625, 0.1),
            ("distance = 100\noverlap = 0", 1, 100., 0.),
            ("count = 4\ndistance = 1e-44\noverlap = 0.5", 4, 1e-44, 0.5),
            ("distance = 3.4028235e38", 1, f32::MAX, 0.1),
        ] {
            let source = format!("[sun_cascades]\n{text}");
            let settings = RenderSettings::parse(source.as_bytes()).unwrap();
            assert_eq!(
                settings.sun_cascades,
                SunCascades {
                    count,
                    distance,
                    overlap
                }
            );
            for original in [None, Some(b"".as_slice())] {
                let saved = settings.with_sun_cascades_bytes(original).unwrap();
                assert_eq!(RenderSettings::parse(&saved).unwrap(), settings);
                let mut reset = settings.clone();
                reset.sun_cascades = SunCascades::default();
                assert!(
                    reset
                        .with_sun_cascades_bytes(Some(&saved))
                        .unwrap()
                        .is_empty()
                );
            }
        }
    }

    #[test]
    fn sun_cascades_patch_preserves_extensions_and_unrelated_settings() {
        let old = br#"
            shadow_map_size = 512
            max_lights = 8
            tool = 'legacy'
            [sun_cascades]
            count = 4
            distance = 37.5
            overlap = 0.25
            vendor = { enabled = true, values = [1, 2] }
            [studio]
            grid = true
            [pak_groups]
            props = ['/assets/props/']
            [post_process]
            taa = true
            fog = true
            exposure_mode = 'manual'
        "#;
        let mut settings = RenderSettings::parse(old).unwrap();
        let mut expected: toml::Table = toml::from_slice(old).unwrap();
        let mut source = old.to_vec();
        for count in [1, 2, 4, 1] {
            settings.sun_cascades.count = count;
            source = settings.with_sun_cascades_bytes(Some(&source)).unwrap();
            let section = expected["sun_cascades"].as_table_mut().unwrap();
            if count == 1 {
                section.remove("count");
            } else {
                section.insert("count".into(), i64::from(count).into());
            }
            assert_eq!(toml::from_slice::<toml::Table>(&source).unwrap(), expected);
            assert_eq!(RenderSettings::parse(&source).unwrap(), settings);
        }
        settings.sun_cascades = SunCascades::default();
        let reset = settings.with_sun_cascades_bytes(Some(&source)).unwrap();
        let section = expected["sun_cascades"].as_table_mut().unwrap();
        section.remove("distance");
        section.remove("overlap");
        assert_eq!(toml::from_slice::<toml::Table>(&reset).unwrap(), expected);
    }

    #[test]
    fn sun_cascades_bad_inputs_never_produce_a_partial_patch() {
        let mut settings = RenderSettings::default();
        for text in [
            "count=0",
            "count=3",
            "count=2.5",
            "count='2'",
            "count=256",
            "distance=-1",
            "distance=0",
            "distance=nan",
            "distance=inf",
            "distance=-inf",
            "distance=1e60",
            "distance=1e-60",
            "overlap=nan",
            "overlap=inf",
            "overlap=-1e-60",
            "overlap=0.500000001",
        ] {
            let input = format!("[sun_cascades]\n{text}");
            assert!(RenderSettings::parse(input.as_bytes()).is_err(), "{text}");
            assert!(
                settings
                    .with_sun_cascades_bytes(Some(input.as_bytes()))
                    .is_err()
            );
        }
        for input in ["sun_cascades = 2", "sun_cascades = []", "[[sun_cascades]]"] {
            assert!(RenderSettings::parse(input.as_bytes()).is_err(), "{input}");
        }
        for (count, distance, overlap) in [(3, 300., 0.), (2, f32::NAN, 0.), (4, 50., 0.6)] {
            settings.sun_cascades = SunCascades {
                count,
                distance,
                overlap,
            };
            assert!(settings.to_toml_bytes().is_err());
            assert!(settings.with_sun_cascades_bytes(None).is_err());
            assert!(
                settings
                    .with_sun_cascades_bytes(Some(b"max_lights = 8"))
                    .is_err()
            );
        }
    }

    #[test]
    fn light_budget_preserves_the_previous_effective_limit_when_omitted() {
        assert_eq!(RenderSettings::default().max_lights, 32);
        assert_eq!(
            RenderSettings::parse(b"shadow_map_size = 512")
                .unwrap()
                .max_lights,
            32
        );
        for limit in [1, 8, 16, 32] {
            let bytes = format!("max_lights = {limit}");
            let settings = RenderSettings::parse(bytes.as_bytes()).unwrap();
            let saved = settings.to_toml_bytes().unwrap();
            assert_eq!(RenderSettings::parse(&saved).unwrap().max_lights, limit);
        }
        assert!(RenderSettings::parse(b"max_lights = 0").is_err());
        assert!(RenderSettings::parse(b"max_lights = 33").is_err());
    }

    #[test]
    fn editing_post_process_preserves_unknown_sections_and_pak_groups() {
        let old = b"shadow_map_size = 512\n[studio]\ngrid = true\n[pak_groups]\nprops = ['/assets/props/']";
        let mut settings = RenderSettings::parse(old).unwrap();
        assert!(!settings.post_process.enabled());
        settings.post_process.taa = true;
        settings.post_process.taa_reactivity = 0.75;
        settings.post_process.ao = true;
        settings.post_process.ao_full_res = true;
        let saved = settings.with_post_process_bytes(Some(old)).unwrap();
        let table: toml::Table = toml::from_slice(&saved).unwrap();
        assert_eq!(table["studio"]["grid"].as_bool(), Some(true));
        assert_eq!(RenderSettings::parse(&saved).unwrap(), settings);
        // Legacy render.toml files with old atmosphere/lens keys parse tolerantly without error.
        let legacy = RenderSettings::parse(
            b"[post_process]\ntaa = true\nexposure_mode = 'manual'\nfog = true\nfog_density = 0.02\nbloom = true\n",
        )
        .unwrap();
        assert!(legacy.post_process.taa);
        assert_eq!(legacy.post_process.history_weight, 0.9);
        assert_eq!(legacy.post_process.taa_reactivity, 0.0);
        assert!(legacy.post_process.enabled());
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
            ("history_weight=0.99", "history_weight"),
            ("history_weight=-0.01", "history_weight"),
            ("history_weight=nan", "history_weight"),
            ("taa_reactivity=-0.01", "taa_reactivity"),
            ("taa_reactivity=1.01", "taa_reactivity"),
            ("taa_reactivity=nan", "taa_reactivity"),
            ("taa_reactivity=inf", "taa_reactivity"),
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
        use falx_runtime::fileloader::cooked::{UiImageDef, UiImageScaleMode, UiVal, UiWidgetDef};
        let s1 = AssetUid::deterministic("demo", "/assets/scenes/title");
        let s2 = AssetUid::deterministic("demo", "/assets/scenes/arena");
        let gm = AssetUid::deterministic("demo", "/gameplay/title_mode");
        let ui = AssetUid::deterministic("demo", "/assets/ui/title");
        let font = AssetUid::deterministic("demo", "/assets/fonts/sans");
        let tex = AssetUid::deterministic("demo", "/assets/textures/panel");

        let legacy =
            ProjectManifest::parse(format!("name = 'Legacy'\nentry_scene = '{s1}'\n").as_bytes())
                .unwrap();
        assert_eq!(legacy.effective_editor_startup_scene(), s1);

        let full = ProjectManifest {
            name: "Demo".into(),
            engine_version: ENGINE_PROJECT_VERSION.into(),
            entry_scene: s1,
            editor_startup_scene: Some(s2),
            default_environment: None,
            default_font: Some(font),
        };
        let reparsed = ProjectManifest::parse(&full.to_toml_bytes().unwrap()).unwrap();
        assert_eq!(reparsed, full);
        assert_eq!(reparsed.effective_editor_startup_scene(), s2);

        let scene = SceneToml::new(s1, "Title".into(), vec![]).with_controller(gm, ui);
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
        let layout = UiLayoutToml::new(ui, "TitleLayout".into(), Some(font), vec![root, child]);
        let layout_reparsed =
            UiLayoutToml::parse("title.ui.toml", &layout.to_toml_bytes().unwrap()).unwrap();
        assert_eq!(layout_reparsed, layout);
        assert_eq!(layout_reparsed.to_cooked().unwrap().nodes.len(), 2);
    }
}
