//! Cooked data models for declarative UI layouts (`.ui.toml`), Rust behaviors (`.rs`),
//! fonts (`.ttf`/`.otf`), and unified four-platform `boot.json`.

use super::uid::AssetUid;
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer},
    ensure,
};
use crate::render::{LightingPath, SunCascades};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const UI_LAYOUT_MAGIC: &[u8; 8] = b"FLXUIL01";
pub const BEHAVIOR_MAGIC: &[u8; 8] = b"FLXBHV01";
pub const FONT_MAGIC: &[u8; 8] = b"FLXFNT01";
pub const UI_ASSET_FORMAT_VERSION: u32 = 2;
pub const BEHAVIOR_ASSET_FORMAT_VERSION: u32 = 2;
pub const FONT_ASSET_FORMAT_VERSION: u32 = 1;
pub const BOOT_MANIFEST_VERSION: u32 = 2;
pub const MAX_UI_NODES: usize = 8192;
pub const MAX_BEHAVIOR_BYTES: usize = 4 * 1024 * 1024;
pub const MAX_FONT_BYTES: usize = 64 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiVal {
    #[default]
    Auto,
    Px(f32),
    Percent(f32),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiRectDef {
    #[serde(default = "default_zero_val")]
    pub left: UiVal,
    #[serde(default = "default_zero_val")]
    pub right: UiVal,
    #[serde(default = "default_zero_val")]
    pub top: UiVal,
    #[serde(default = "default_zero_val")]
    pub bottom: UiVal,
}

fn default_zero_val() -> UiVal {
    UiVal::Px(0.0)
}

impl Default for UiRectDef {
    fn default() -> Self {
        Self::px(0.0)
    }
}

impl UiRectDef {
    pub fn all(v: UiVal) -> Self {
        Self {
            left: v,
            right: v,
            top: v,
            bottom: v,
        }
    }

    pub fn px(v: f32) -> Self {
        Self::all(UiVal::Px(v))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDisplay {
    #[default]
    Flex,
    Grid,
    Block,
    None,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiPositionType {
    #[default]
    Relative,
    Absolute,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFlexDirection {
    #[default]
    Row,
    Column,
    RowReverse,
    ColumnReverse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiFlexWrap {
    #[default]
    NoWrap,
    Wrap,
    WrapReverse,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAlignItems {
    #[default]
    Stretch,
    FlexStart,
    FlexEnd,
    Center,
    Baseline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiJustifyContent {
    #[default]
    FlexStart,
    FlexEnd,
    Center,
    SpaceBetween,
    SpaceAround,
    SpaceEvenly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiOverflowAxis {
    #[default]
    Visible,
    Clip,
    Scroll,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTextAlign {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum UiImageScaleMode {
    #[default]
    Stretch,
    Sliced {
        left: f32,
        right: f32,
        top: f32,
        bottom: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiStyleDef {
    #[serde(default)]
    pub display: UiDisplay,
    #[serde(default)]
    pub position_type: UiPositionType,
    #[serde(default)]
    pub left: UiVal,
    #[serde(default)]
    pub right: UiVal,
    #[serde(default)]
    pub top: UiVal,
    #[serde(default)]
    pub bottom: UiVal,
    #[serde(default)]
    pub width: UiVal,
    #[serde(default)]
    pub height: UiVal,
    #[serde(default)]
    pub min_width: UiVal,
    #[serde(default)]
    pub min_height: UiVal,
    #[serde(default)]
    pub max_width: UiVal,
    #[serde(default)]
    pub max_height: UiVal,
    #[serde(default)]
    pub aspect_ratio: Option<f32>,
    #[serde(default)]
    pub margin: UiRectDef,
    #[serde(default)]
    pub padding: UiRectDef,
    #[serde(default)]
    pub flex_direction: UiFlexDirection,
    #[serde(default)]
    pub flex_wrap: UiFlexWrap,
    #[serde(default)]
    pub align_items: UiAlignItems,
    #[serde(default)]
    pub justify_content: UiJustifyContent,
    #[serde(default)]
    pub flex_grow: f32,
    #[serde(default = "default_one")]
    pub flex_shrink: f32,
    #[serde(default)]
    pub flex_basis: UiVal,
    #[serde(default)]
    pub row_gap: f32,
    #[serde(default)]
    pub column_gap: f32,
    #[serde(default)]
    pub grid_columns: u16,
    #[serde(default)]
    pub grid_rows: u16,
    #[serde(default)]
    pub overflow_x: UiOverflowAxis,
    #[serde(default)]
    pub overflow_y: UiOverflowAxis,
}

fn default_one() -> f32 {
    1.0
}

fn default_true() -> bool {
    true
}

fn default_font_size() -> f32 {
    16.0
}

fn default_white() -> [f32; 4] {
    [1.0, 1.0, 1.0, 1.0]
}

impl Default for UiStyleDef {
    fn default() -> Self {
        Self {
            display: UiDisplay::Flex,
            position_type: UiPositionType::Relative,
            left: UiVal::Auto,
            right: UiVal::Auto,
            top: UiVal::Auto,
            bottom: UiVal::Auto,
            width: UiVal::Auto,
            height: UiVal::Auto,
            min_width: UiVal::Auto,
            min_height: UiVal::Auto,
            max_width: UiVal::Auto,
            max_height: UiVal::Auto,
            aspect_ratio: None,
            margin: UiRectDef::default(),
            padding: UiRectDef::default(),
            flex_direction: UiFlexDirection::Row,
            flex_wrap: UiFlexWrap::NoWrap,
            align_items: UiAlignItems::Stretch,
            justify_content: UiJustifyContent::FlexStart,
            flex_grow: 0.0,
            flex_shrink: 1.0,
            flex_basis: UiVal::Auto,
            row_gap: 0.0,
            column_gap: 0.0,
            grid_columns: 0,
            grid_rows: 0,
            overflow_x: UiOverflowAxis::Visible,
            overflow_y: UiOverflowAxis::Visible,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiBorderDef {
    #[serde(default)]
    pub width: [f32; 4], // [left, right, top, bottom]
    #[serde(default)]
    pub color: [f32; 4],
    #[serde(default)]
    pub radius: [f32; 4], // [tl, tr, br, bl]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiOutlineDef {
    #[serde(default)]
    pub width: f32,
    #[serde(default)]
    pub offset: f32,
    #[serde(default)]
    pub color: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiImageDef {
    pub texture: AssetUid,
    #[serde(default = "default_white")]
    pub tint: [f32; 4],
    #[serde(default)]
    pub scale_mode: UiImageScaleMode,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiTextDef {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub font: Option<AssetUid>,
    #[serde(default = "default_font_size")]
    pub size: f32,
    #[serde(default)]
    pub line_height: Option<f32>,
    #[serde(default = "default_white")]
    pub color: [f32; 4],
    #[serde(default)]
    pub align: UiTextAlign,
    #[serde(default = "default_true")]
    pub wrap: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[serde(deny_unknown_fields)]
pub enum UiWidgetDef {
    Button {
        #[serde(default)]
        disabled: bool,
        #[serde(default)]
        hover_color: Option<[f32; 4]>,
        #[serde(default)]
        pressed_color: Option<[f32; 4]>,
        #[serde(default)]
        disabled_color: Option<[f32; 4]>,
    },
    ProgressBar {
        #[serde(default)]
        value: f32,
        #[serde(default = "default_progress_fill")]
        fill_color: [f32; 4],
        #[serde(default)]
        vertical: bool,
    },
    Slider {
        #[serde(default)]
        min: f32,
        #[serde(default = "default_one")]
        max: f32,
        #[serde(default)]
        value: f32,
        #[serde(default)]
        step: f32,
        #[serde(default)]
        vertical: bool,
        #[serde(default = "default_progress_fill")]
        fill_color: [f32; 4],
        #[serde(default = "default_white")]
        thumb_color: [f32; 4],
        #[serde(default)]
        disabled: bool,
    },
    Checkbox {
        #[serde(default)]
        checked: bool,
        #[serde(default = "default_progress_fill")]
        check_color: [f32; 4],
        #[serde(default)]
        disabled: bool,
    },
    Toggle {
        #[serde(default)]
        checked: bool,
        #[serde(default = "default_progress_fill")]
        on_color: [f32; 4],
        #[serde(default = "default_toggle_off")]
        off_color: [f32; 4],
        #[serde(default = "default_white")]
        knob_color: [f32; 4],
        #[serde(default)]
        disabled: bool,
    },
    RadioGroup {
        #[serde(default)]
        selected: String,
    },
    RadioButton {
        group: String,
        value: String,
        #[serde(default = "default_progress_fill")]
        dot_color: [f32; 4],
        #[serde(default)]
        disabled: bool,
    },
    ScrollView {
        #[serde(default)]
        scroll_x: bool,
        #[serde(default = "default_true")]
        scroll_y: bool,
        #[serde(default = "default_true")]
        show_scrollbar: bool,
        #[serde(default = "default_scrollbar_color")]
        scrollbar_color: [f32; 4],
    },
    TextInput {
        #[serde(default)]
        value: String,
        #[serde(default)]
        placeholder: String,
        #[serde(default)]
        max_len: Option<usize>,
        #[serde(default)]
        disabled: bool,
        #[serde(default = "default_white")]
        text_color: [f32; 4],
        #[serde(default = "default_placeholder_color")]
        placeholder_color: [f32; 4],
        #[serde(default = "default_font_size")]
        font_size: f32,
    },
    Dropdown {
        #[serde(default)]
        options: Vec<String>,
        #[serde(default)]
        selected: usize,
        #[serde(default)]
        disabled: bool,
        #[serde(default = "default_dropdown_bg")]
        menu_bg: [f32; 4],
        #[serde(default = "default_progress_fill")]
        highlight_color: [f32; 4],
        #[serde(default = "default_white")]
        text_color: [f32; 4],
        #[serde(default = "default_font_size")]
        font_size: f32,
    },
    Modal {
        #[serde(default)]
        open: bool,
        #[serde(default = "default_true")]
        close_on_backdrop: bool,
        #[serde(default = "default_true")]
        close_on_escape: bool,
        #[serde(default = "default_scrim_color")]
        scrim_color: [f32; 4],
    },
}

fn default_progress_fill() -> [f32; 4] {
    [0.24, 0.58, 0.96, 1.0]
}
fn default_toggle_off() -> [f32; 4] {
    [0.28, 0.31, 0.36, 1.0]
}
fn default_scrollbar_color() -> [f32; 4] {
    [0.65, 0.70, 0.78, 0.7]
}
fn default_placeholder_color() -> [f32; 4] {
    [0.55, 0.60, 0.68, 1.0]
}
fn default_dropdown_bg() -> [f32; 4] {
    [0.14, 0.16, 0.20, 0.98]
}
fn default_scrim_color() -> [f32; 4] {
    [0.0, 0.0, 0.0, 0.58]
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiHitTestMode {
    #[default]
    Auto,
    Block,
    PassThrough,
    Ignore,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiNodeDef {
    pub id: String,
    #[serde(default)]
    pub parent: Option<String>,
    #[serde(default = "default_true")]
    pub visible: bool,
    #[serde(default)]
    pub z_index: i32,
    #[serde(default)]
    pub global_z_index: Option<i32>,
    #[serde(default)]
    pub hit_test: UiHitTestMode,
    #[serde(default)]
    pub style: UiStyleDef,
    #[serde(default)]
    pub background: Option<[f32; 4]>,
    #[serde(default)]
    pub border: Option<UiBorderDef>,
    #[serde(default)]
    pub outline: Option<UiOutlineDef>,
    #[serde(default)]
    pub image: Option<UiImageDef>,
    #[serde(default)]
    pub text: Option<UiTextDef>,
    #[serde(default)]
    pub widget: Option<UiWidgetDef>,
}

impl Default for UiNodeDef {
    fn default() -> Self {
        Self {
            id: String::new(),
            parent: None,
            visible: true,
            z_index: 0,
            global_z_index: None,
            hit_test: UiHitTestMode::Auto,
            style: UiStyleDef::default(),
            background: None,
            border: None,
            outline: None,
            image: None,
            text: None,
            widget: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiLayoutAsset {
    pub name: String,
    #[serde(default)]
    pub default_font: Option<AssetUid>,
    #[serde(default)]
    pub nodes: Vec<Record>,
}

use super::ecs_asset::{Document, Record};
use crate::scene::components::*;
impl UiLayoutAsset {
    /// Helper for in-memory widget templates. The wire representation is a component map.
    pub fn records(nodes: Vec<UiNodeDef>) -> Vec<Record> {
        let ids: std::collections::HashMap<_, _> = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i as u32 + 1))
            .collect();
        nodes
            .into_iter()
            .enumerate()
            .map(|(i, n)| {
                let mut e = Record::new(i as u32 + 1);
                e.put(DisplayName { value: n.id });
                e.put(Hierarchy {
                    parent: n.parent.map(|p| ids.get(&p).copied().unwrap_or(0)),
                    order: i as u32,
                });
                e.put(Layout { value: n.style });
                e.put(Visible { value: n.visible });
                e.put(Stacking {
                    z_index: n.z_index,
                    global_z_index: n.global_z_index,
                });
                if n.hit_test != UiHitTestMode::Auto {
                    e.put(HitTest { mode: n.hit_test });
                }
                if let Some(value) = n.text {
                    e.put(Text { value });
                }
                if let Some(value) = n.image {
                    e.put(Image { value });
                }
                if let Some(value) = n.border {
                    e.put(Border { value });
                }
                if let Some(value) = n.outline {
                    e.put(Outline { value });
                }
                if let Some(value) = n.background {
                    e.put(Background { value });
                }
                if let Some(value) = n.widget {
                    e.put(Widget { value });
                }
                e
            })
            .collect()
    }
    pub fn projected_nodes(&self) -> Result<Vec<UiNodeDef>> {
        let ids: std::collections::BTreeMap<_, _> = self
            .nodes
            .iter()
            .map(|e| Ok((e.id, e.require::<DisplayName>()?.value)))
            .collect::<Result<_>>()?;
        self.nodes
            .iter()
            .map(|e| {
                let z = e.read::<Stacking>()?.unwrap_or(Stacking {
                    z_index: 0,
                    global_z_index: None,
                });
                Ok(UiNodeDef {
                    id: ids[&e.id].clone(),
                    parent: e
                        .require::<Hierarchy>()?
                        .parent
                        .map(|id| ids.get(&id).cloned().unwrap_or_default()),
                    style: e.require::<Layout>()?.value,
                    visible: e.read::<Visible>()?.is_none_or(|v| v.value),
                    z_index: z.z_index,
                    global_z_index: z.global_z_index,
                    hit_test: e.read::<HitTest>()?.map_or(UiHitTestMode::Auto, |v| v.mode),
                    text: e.read::<Text>()?.map(|v| v.value),
                    image: e.read::<Image>()?.map(|v| v.value),
                    border: e.read::<Border>()?.map(|v| v.value),
                    outline: e.read::<Outline>()?.map(|v| v.value),
                    background: e.read::<Background>()?.map(|v| v.value),
                    widget: e.read::<Widget>()?.map(|v| v.value),
                })
            })
            .collect()
    }
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.nodes.len() <= MAX_UI_NODES,
            "UI layout exceeds maximum node limit",
        )?;
        let mut d = Document::new(
            "ui",
            AssetUid::deterministic("validate", "ui"),
            self.name.clone(),
        );
        d.next_id = u32::MAX;
        d.entities = self.nodes.clone();
        d.normalize()?;
        let nodes = self.projected_nodes()?;
        let mut ids = BTreeSet::new();
        for node in &nodes {
            ensure(!node.id.trim().is_empty(), "UI node id cannot be empty")?;
            ensure(
                ids.insert(node.id.as_str()),
                &format!("duplicate UI node id '{}'", node.id),
            )?;
            if let Some(img) = &node.image {
                ensure(!img.texture.is_nil(), "UI image texture UID cannot be nil")?;
            }
            if let Some(txt) = &node.text {
                ensure(
                    txt.size.is_finite() && txt.size > 0.0,
                    "UI text font size must be positive and finite",
                )?;
            }
        }
        for node in &nodes {
            if let Some(parent) = &node.parent {
                ensure(
                    parent != &node.id && ids.contains(parent.as_str()),
                    &format!(
                        "UI node '{}' references invalid parent '{}'",
                        node.id, parent
                    ),
                )?;
            }
        }
        Ok(())
    }

    pub fn dependencies(&self) -> Vec<AssetUid> {
        self.nodes
            .iter()
            .flat_map(Record::dependencies)
            .chain(self.default_font)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn font_dependencies(&self) -> Vec<AssetUid> {
        self.nodes
            .iter()
            .filter_map(|n| n.read::<Text>().ok()??.value.font)
            .chain(self.default_font)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn texture_dependencies(&self) -> Vec<AssetUid> {
        self.nodes
            .iter()
            .filter_map(|n| Some(n.read::<Image>().ok()??.value.texture))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let json =
            serde_json::to_vec(self).map_err(|e| Error(format!("encode ui layout asset: {e}")))?;
        let mut w = Writer::default();
        w.bytes(UI_LAYOUT_MAGIC);
        w.u32(UI_ASSET_FORMAT_VERSION);
        w.u32(json.len() as u32);
        w.bytes(&json);
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == UI_LAYOUT_MAGIC,
            "invalid ui layout signature",
        )?;
        let version = r.u32()?;
        ensure(
            version == UI_ASSET_FORMAT_VERSION,
            "unsupported ui layout version",
        )?;
        let len = r.u32()? as usize;
        ensure(len <= 16 * 1024 * 1024, "ui layout payload exceeds limit")?;
        let json = r.bytes(len)?;
        r.done()?;
        let layout: Self = serde_json::from_slice(json)
            .map_err(|e| Error(format!("decode ui layout asset: {e}")))?;
        layout.validate()?;
        Ok(layout)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviorAsset {
    pub name: String,
    pub properties: Vec<crate::gameplay::properties::Property>,
}

impl BehaviorAsset {
    /// Only reflection data is an asset. Executable code is linked separately.
    pub fn from_rust(name: &str, source: &str) -> Result<Self> {
        Ok(Self {
            name: name.into(),
            properties: crate::gameplay::properties::schema(source)?,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(self).map_err(|e| Error(e.to_string()))?;
        ensure(
            bytes.len() <= MAX_BEHAVIOR_BYTES,
            "behavior metadata exceeds size limit",
        )?;
        let mut w = Writer::default();
        w.bytes(BEHAVIOR_MAGIC);
        w.u32(BEHAVIOR_ASSET_FORMAT_VERSION);
        w.u32(bytes.len() as u32);
        w.bytes(&bytes);
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == BEHAVIOR_MAGIC, "invalid behavior signature")?;
        ensure(
            r.u32()? == BEHAVIOR_ASSET_FORMAT_VERSION,
            "unsupported behavior version",
        )?;
        let len = r.u32()? as usize;
        ensure(len <= MAX_BEHAVIOR_BYTES, "behavior metadata exceeds limit")?;
        let asset = serde_json::from_slice(r.bytes(len)?).map_err(|e| Error(e.to_string()))?;
        r.done()?;
        Ok(asset)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontAsset {
    pub name: String,
    pub bytes: Vec<u8>,
}

impl FontAsset {
    pub fn validate(&self) -> Result<()> {
        ensure(!self.bytes.is_empty(), "font asset bytes cannot be empty")?;
        ensure(
            self.bytes.len() <= MAX_FONT_BYTES,
            "font asset exceeds size limit",
        )?;
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(FONT_MAGIC);
        w.u32(FONT_ASSET_FORMAT_VERSION);
        w.string(&self.name);
        w.u32(self.bytes.len() as u32);
        w.bytes(&self.bytes);
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == FONT_MAGIC, "invalid font signature")?;
        let version = r.u32()?;
        ensure(
            version == FONT_ASSET_FORMAT_VERSION,
            "unsupported font version",
        )?;
        let name = r.string(512)?;
        let len = r.u32()? as usize;
        ensure(len > 0 && len <= MAX_FONT_BYTES, "invalid font byte length")?;
        let font_bytes = r.bytes(len)?.to_vec();
        r.done()?;
        let asset = Self {
            name,
            bytes: font_bytes,
        };
        asset.validate()?;
        Ok(asset)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CloudManifest {
    pub project: String,
    pub cooker: u32,
    pub namespace: String,
    pub post_process: crate::render::RenderQualitySettings,
}

/// Unified four-platform release boot manifest (`boot.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BootManifest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cloud: Option<CloudManifest>,
    pub version: u32,
    #[serde(default = "default_platform")]
    pub platform: String,
    pub entry_scene: AssetUid,
    #[serde(default = "default_shaders")]
    pub shaders: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lighting_path: Option<LightingPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shadow_map_size: Option<u32>,
    #[serde(default, skip_serializing_if = "SunCascades::is_default")]
    pub sun_cascades: SunCascades,
    #[serde(
        default = "crate::render::default_max_lights",
        deserialize_with = "read_max_lights"
    )]
    pub max_lights: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_font: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub scenes: BTreeMap<String, AssetUid>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub ui_layouts: BTreeMap<String, AssetUid>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paks: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub world_manifests: BTreeMap<AssetUid, AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming_budget: Option<crate::residency::AssetBudgetConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<crate::window::WindowConfig>,
}

fn default_platform() -> String {
    "web".to_owned()
}

fn default_shaders() -> String {
    "shaders.fshader".to_owned()
}

// Signed cloud manifests also deserialize the nested boot directly.
fn read_max_lights<'de, D: serde::Deserializer<'de>>(de: D) -> std::result::Result<u32, D::Error> {
    let limit = u32::deserialize(de)?;
    if (1..=crate::render::default_max_lights()).contains(&limit) {
        Ok(limit)
    } else {
        Err(serde::de::Error::custom("max_lights must be in [1, 32]"))
    }
}

impl BootManifest {
    pub fn parse_json(bytes: &[u8]) -> Result<Self> {
        let manifest: Self =
            serde_json::from_slice(bytes).map_err(|e| Error(format!("invalid boot.json: {e}")))?;
        ensure(
            !manifest.entry_scene.is_nil(),
            "boot.json entry_scene cannot be nil",
        )?;
        ensure(
            manifest.version == BOOT_MANIFEST_VERSION,
            "unsupported boot.json version",
        )?;
        if let Some(cloud) = &manifest.cloud {
            ensure(
                manifest.paks.is_empty(),
                "cloud boot cannot mount local paks",
            )?;
            cloud.post_process.validate()?;
        }
        if let Some(window) = &manifest.window {
            window.validate()?;
        }
        Ok(manifest)
    }

    pub fn effective_window_config(&self) -> crate::window::WindowConfig {
        self.window.clone().unwrap_or_default()
    }

    pub fn effective_window_title(&self) -> &str {
        let fallback = self
            .name
            .as_deref()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or("Falx Game");
        self.window
            .as_ref()
            .map_or(fallback, |w| w.resolved_title(fallback))
    }

    pub fn to_json_bytes(&self) -> Result<Vec<u8>> {
        serde_json::to_vec_pretty(self).map_err(|e| Error(format!("serialize boot.json: {e}")))
    }

    pub fn resolve_scene(&self, target: &str) -> Option<AssetUid> {
        if let Ok(uid) = AssetUid::parse(target.trim()) {
            return Some(uid);
        }
        let normalized = target.trim().trim_end_matches(".scene.toml");
        if let Some(&uid) = self.scenes.get(normalized) {
            return Some(uid);
        }
        let with_slash = if normalized.starts_with('/') {
            normalized.to_owned()
        } else {
            format!("/{normalized}")
        };
        if let Some(&uid) = self.scenes.get(&with_slash) {
            return Some(uid);
        }
        self.scenes
            .iter()
            .find(|(path, _)| {
                path.rsplit('/')
                    .next()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case(normalized))
            })
            .map(|(_, &uid)| uid)
    }

    pub fn resolve_ui(&self, target: &str) -> Option<AssetUid> {
        if let Ok(uid) = AssetUid::parse(target.trim()) {
            return Some(uid);
        }
        let normalized = target.trim().trim_end_matches(".ui.toml");
        if let Some(&uid) = self.ui_layouts.get(normalized) {
            return Some(uid);
        }
        let with_slash = if normalized.starts_with('/') {
            normalized.to_owned()
        } else {
            format!("/{normalized}")
        };
        if let Some(&uid) = self.ui_layouts.get(&with_slash) {
            return Some(uid);
        }
        self.ui_layouts
            .iter()
            .find(|(path, _)| {
                path.rsplit('/')
                    .next()
                    .is_some_and(|stem| stem.eq_ignore_ascii_case(normalized))
            })
            .map(|(_, &uid)| uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sun_cascades_boot_v2_defaults_and_single_level_parameters() {
        let mut json = serde_json::json!({
            "version": 2,
            "entry_scene": AssetUid::deterministic("test", "sun"),
        });
        let parse =
            |v: &serde_json::Value| BootManifest::parse_json(&serde_json::to_vec(v).unwrap());
        let legacy = parse(&json).unwrap();
        let default = SunCascades {
            count: 1,
            distance: 100.,
            overlap: 0.1,
        };
        assert_eq!(legacy.sun_cascades, default);
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("sun_cascades")
                .is_none()
        );
        for (table, expected) in [
            (serde_json::json!({}), default),
            (
                serde_json::json!({"count": 2}),
                SunCascades {
                    count: 2,
                    ..default
                },
            ),
            (
                serde_json::json!({"distance": 1e-44, "overlap": 0}),
                SunCascades {
                    distance: 1e-44,
                    overlap: 0.,
                    ..default
                },
            ),
            (
                serde_json::json!({"count": 4, "distance": 3.4028235e38, "overlap": 0.5}),
                SunCascades {
                    count: 4,
                    distance: f32::MAX,
                    overlap: 0.5,
                },
            ),
        ] {
            json["sun_cascades"] = table;
            let boot = parse(&json).unwrap();
            assert_eq!(boot.sun_cascades, expected);
            let saved = boot.to_json_bytes().unwrap();
            assert_eq!(BootManifest::parse_json(&saved).unwrap(), boot);
            assert!(
                !String::from_utf8(saved)
                    .unwrap()
                    .contains("max_atlas_bytes")
            );
        }
    }

    #[test]
    fn sun_cascades_reject_invalid_boot_and_manually_constructed_requests() {
        let mut json = serde_json::json!({
            "version": 2,
            "entry_scene": AssetUid::deterministic("test", "sun"),
        });
        let mut boot: BootManifest = serde_json::from_value(json.clone()).unwrap();
        for table in serde_json::json!([
            null, [], [4, 100, 0.1], 2, {"count": null}, {"count": 0}, {"count": 3},
            {"count": 2.5}, {"count": "4"}, {"distance": null}, {"distance": -1},
            {"distance": 0}, {"distance": 1e-60}, {"distance": 1e60}, {"overlap": null},
            {"overlap": -1e-60}, {"overlap": 0.500000001}
        ])
        .as_array()
        .unwrap()
        {
            json["sun_cascades"] = table.clone();
            let bytes = serde_json::to_vec(&json).unwrap();
            assert!(BootManifest::parse_json(&bytes).is_err(), "{table}");
            assert!(
                serde_json::from_slice::<BootManifest>(&bytes).is_err(),
                "{table}"
            );
        }
        let mut renderer = crate::render::pbr::PbrRenderer::default();
        for (count, distance, overlap) in [
            (3, 100., 0.1),
            (2, 0., 0.),
            (1, -1., 0.5),
            (4, f32::INFINITY, 0.1),
            (2, f32::NAN, 0.),
            (1, 100., f32::NAN),
            (4, 100., 0.51),
        ] {
            boot.sun_cascades = SunCascades {
                count,
                distance,
                overlap,
            };
            let err = boot.sun_cascades.validate().unwrap_err();
            assert!(boot.to_json_bytes().is_err());
            assert_eq!(
                renderer
                    .set_sun_cascades(count, distance, overlap)
                    .unwrap_err()
                    .0,
                err.0
            );
        }
    }

    #[test]
    fn light_budget_validates_explicit_limits_but_accepts_legacy_boot_json() {
        let mut json = serde_json::json!({
            "version": BOOT_MANIFEST_VERSION,
            "entry_scene": AssetUid::deterministic("test", "budget"),
        });
        let parse =
            |json: &serde_json::Value| BootManifest::parse_json(&serde_json::to_vec(json).unwrap());
        assert!(parse(&json).is_ok());
        for n in [0, 33] {
            json["max_lights"] = n.into();
            assert!(parse(&json).is_err());
        }
        for n in [1, 8, 16, 32] {
            json["max_lights"] = n.into();
            let saved = serde_json::to_value(parse(&json).unwrap()).unwrap();
            assert_eq!(saved["max_lights"], n);
        }
    }

    #[test]
    fn ui_behavior_font_and_boot_manifest_roundtrip() {
        let tex_uid = AssetUid::deterministic("test", "/assets/textures/btn");
        let font_uid = AssetUid::deterministic("test", "/assets/fonts/sans");
        let ui = UiLayoutAsset {
            name: "MainHud".into(),
            default_font: Some(font_uid),
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                UiNodeDef {
                    id: "root".into(),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "play_btn".into(),
                    parent: Some("root".into()),
                    image: Some(UiImageDef {
                        texture: tex_uid,
                        tint: [1.0; 4],
                        scale_mode: UiImageScaleMode::Sliced {
                            left: 8.0,
                            right: 8.0,
                            top: 8.0,
                            bottom: 8.0,
                        },
                    }),
                    text: Some(UiTextDef {
                        content: "开始游戏".into(),
                        font: None,
                        size: 20.0,
                        line_height: None,
                        color: [1.0; 4],
                        align: UiTextAlign::Center,
                        wrap: true,
                    }),
                    widget: Some(UiWidgetDef::Button {
                        disabled: false,
                        hover_color: Some([0.3, 0.5, 0.9, 1.0]),
                        pressed_color: None,
                        disabled_color: None,
                    }),
                    ..Default::default()
                },
            ]),
        };
        assert_eq!(
            ui.dependencies(),
            vec![font_uid, tex_uid]
                .into_iter()
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
        );
        let decoded_ui = UiLayoutAsset::decode(&ui.encode().unwrap()).unwrap();
        assert_eq!(decoded_ui, ui);

        let behavior = BehaviorAsset::from_rust(
            "/gameplay/main_mode",
            "// @property speed float = 1.0\nfn private_code() {}",
        )
        .unwrap();
        assert!(!String::from_utf8_lossy(&behavior.encode().unwrap()).contains("private_code"));
        assert_eq!(
            BehaviorAsset::decode(&behavior.encode().unwrap()).unwrap(),
            behavior
        );

        let font = FontAsset {
            name: "sans".into(),
            bytes: vec![0, 1, 0, 0, 42],
        };
        assert_eq!(FontAsset::decode(&font.encode().unwrap()).unwrap(), font);

        let s1 = AssetUid::deterministic("test", "/assets/scenes/title");
        let s2 = AssetUid::deterministic("test", "/assets/scenes/arena");
        let mut scenes = BTreeMap::new();
        scenes.insert("/assets/scenes/title".into(), s1);
        scenes.insert("/assets/scenes/arena".into(), s2);
        let boot = BootManifest {
            cloud: None,
            version: BOOT_MANIFEST_VERSION,
            platform: "dx12".into(),
            entry_scene: s1,
            shaders: "shaders.fshader".into(),
            lighting_path: Some(LightingPath::Deferred),
            shadow_map_size: Some(2048),
            sun_cascades: SunCascades::default(),
            max_lights: 16,
            default_font: Some(font_uid),
            scenes,
            ui_layouts: BTreeMap::new(),
            paks: vec!["shared.fpak".into(), "game.fpak".into()],
            world_manifests: BTreeMap::new(),
            streaming_budget: None,
            name: None,
            window: None,
        };
        let decoded_boot = BootManifest::parse_json(&boot.to_json_bytes().unwrap()).unwrap();
        let mut old = serde_json::to_value(&boot).unwrap();
        old["version"] = 1.into();
        assert!(BootManifest::parse_json(&serde_json::to_vec(&old).unwrap()).is_err());
        old.as_object_mut().unwrap().remove("version");
        assert!(BootManifest::parse_json(&serde_json::to_vec(&old).unwrap()).is_err());
        assert_eq!(decoded_boot, boot);
        assert_eq!(decoded_boot.resolve_scene("arena"), Some(s2));
        assert_eq!(decoded_boot.resolve_scene("/assets/scenes/title"), Some(s1));
    }
}
