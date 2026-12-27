//! Bevy-style screen-space ECS-UI components, events, and index resources.

use crate::ecs::{Component, Entity, Resource};
use crate::fileloader::cooked::{
    UiAlignItems, UiDisplay, UiFlexDirection, UiFlexWrap, UiHitTestMode, UiImageScaleMode,
    UiJustifyContent, UiOverflowAxis, UiPositionType, UiRectDef, UiStyleDef, UiTextAlign, UiVal,
};
use crate::fileloader::uid::AssetUid;
use crate::input::{MouseButton, PointerId};
use std::collections::HashMap;

/// Stable string identifier for addressing a UI entity from Gameplay behaviors and events.
#[derive(Component, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct UiId(pub String);

/// Marker component attached to root entities spawned from a `.ui.toml` page.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UiRoot {
    pub page_uid: AssetUid,
}

/// Visibility flag for UI nodes. When `false`, the node and its subtree collapse (`Display::None`).
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiVisible(pub bool);

impl Default for UiVisible {
    fn default() -> Self {
        Self(true)
    }
}

/// Layout style component mapped directly into `taffy::Style`.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct UiNode {
    pub display: UiDisplay,
    pub position_type: UiPositionType,
    pub left: UiVal,
    pub right: UiVal,
    pub top: UiVal,
    pub bottom: UiVal,
    pub width: UiVal,
    pub height: UiVal,
    pub min_width: UiVal,
    pub min_height: UiVal,
    pub max_width: UiVal,
    pub max_height: UiVal,
    pub aspect_ratio: Option<f32>,
    pub margin: UiRectDef,
    pub padding: UiRectDef,
    pub flex_direction: UiFlexDirection,
    pub flex_wrap: UiFlexWrap,
    pub align_items: UiAlignItems,
    pub justify_content: UiJustifyContent,
    pub flex_grow: f32,
    pub flex_shrink: f32,
    pub flex_basis: UiVal,
    pub row_gap: f32,
    pub column_gap: f32,
    pub grid_columns: u16,
    pub grid_rows: u16,
    pub overflow_x: UiOverflowAxis,
    pub overflow_y: UiOverflowAxis,
}

impl Default for UiNode {
    fn default() -> Self {
        Self::from(UiStyleDef::default())
    }
}

impl From<UiStyleDef> for UiNode {
    fn from(s: UiStyleDef) -> Self {
        Self {
            display: s.display,
            position_type: s.position_type,
            left: s.left,
            right: s.right,
            top: s.top,
            bottom: s.bottom,
            width: s.width,
            height: s.height,
            min_width: s.min_width,
            min_height: s.min_height,
            max_width: s.max_width,
            max_height: s.max_height,
            aspect_ratio: s.aspect_ratio,
            margin: s.margin,
            padding: s.padding,
            flex_direction: s.flex_direction,
            flex_wrap: s.flex_wrap,
            align_items: s.align_items,
            justify_content: s.justify_content,
            flex_grow: s.flex_grow,
            flex_shrink: s.flex_shrink,
            flex_basis: s.flex_basis,
            row_gap: s.row_gap,
            column_gap: s.column_gap,
            grid_columns: s.grid_columns,
            grid_rows: s.grid_rows,
            overflow_x: s.overflow_x,
            overflow_y: s.overflow_y,
        }
    }
}

/// Local stacking order among siblings under the same parent.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct UiZIndex(pub i32);

/// Global stacking context layer (e.g. popups, dropdowns, modals).
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct UiGlobalZIndex(pub i32);

/// Runtime pointer hit-testing behavior for a UI node.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct UiHitTest(pub UiHitTestMode);

/// Solid RGBA background fill in sRGB `[0.0, 1.0]`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiBackgroundColor(pub [f32; 4]);

/// Independent 4-side border widths (`[left, right, top, bottom]`) and color.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiBorder {
    pub width: [f32; 4],
    pub color: [f32; 4],
}

/// Independent corner radii (`[top_left, top_right, bottom_right, bottom_left]`) in logical px.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiBorderRadius(pub [f32; 4]);

/// Outer outline drawn outside the border box without affecting layout size.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiOutline {
    pub width: f32,
    pub offset: f32,
    pub color: [f32; 4],
}

/// Textured image node supporting stretched and 9-slice (`Sliced`) scaling.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiImage {
    pub texture: AssetUid,
    pub tint: [f32; 4],
    pub scale_mode: UiImageScaleMode,
}

/// Multilingual text component shaped by `cosmic-text`.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct UiText {
    pub content: String,
    pub font: Option<AssetUid>,
    pub size: f32,
    pub line_height: Option<f32>,
    pub color: [f32; 4],
    pub align: UiTextAlign,
    pub wrap: bool,
}

impl Default for UiText {
    fn default() -> Self {
        Self {
            content: String::new(),
            font: None,
            size: 16.0,
            line_height: None,
            color: [1.0, 1.0, 1.0, 1.0],
            align: UiTextAlign::Left,
            wrap: true,
        }
    }
}

/// Standard interactive state updated each frame by UI hit-testing.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UiInteraction {
    #[default]
    None,
    Hovered,
    Pressed,
    Disabled,
}

/// Computed screen-space geometry in logical pixels populated by `UiSurface`.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiComputedNode {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub content_width: f32,
    pub content_height: f32,
    /// Intersected ancestor scissor rectangle `[x, y, width, height]` in logical px, if clipped.
    pub clip_rect: Option<[f32; 4]>,
    /// Effective visibility after ancestor `UiVisible`, `Display::None`, and closed `UiModal` checks.
    pub visible: bool,
    /// Scale factor active when this node was computed.
    pub dpi_scale: f32,
}

impl UiComputedNode {
    pub fn rect(&self) -> [f32; 4] {
        [self.x, self.y, self.width, self.height]
    }

    pub fn contains(&self, px: f32, py: f32) -> bool {
        self.visible
            && self.width > 0.0
            && self.height > 0.0
            && px >= self.x
            && py >= self.y
            && px <= self.x + self.width
            && py <= self.y + self.height
    }

    pub fn clipped_contains(&self, px: f32, py: f32) -> bool {
        if !self.contains(px, py) {
            return false;
        }
        if let Some([cx, cy, cw, ch]) = self.clip_rect {
            if cw <= 0.0 || ch <= 0.0 {
                return false;
            }
            px >= cx && py >= cy && px <= cx + cw && py <= cy + ch
        } else {
            true
        }
    }
}

pub fn intersect_rect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiButton {
    pub disabled: bool,
    pub hover_color: Option<[f32; 4]>,
    pub pressed_color: Option<[f32; 4]>,
    pub disabled_color: Option<[f32; 4]>,
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiProgressBar {
    pub value: f32,
    pub fill_color: [f32; 4],
    pub vertical: bool,
}

impl Default for UiProgressBar {
    fn default() -> Self {
        Self {
            value: 0.0,
            fill_color: [0.24, 0.58, 0.96, 1.0],
            vertical: false,
        }
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiSlider {
    pub min: f32,
    pub max: f32,
    pub value: f32,
    pub step: f32,
    pub vertical: bool,
    pub fill_color: [f32; 4],
    pub thumb_color: [f32; 4],
    pub disabled: bool,
    pub dragging: bool,
}

impl Default for UiSlider {
    fn default() -> Self {
        Self {
            min: 0.0,
            max: 1.0,
            value: 0.0,
            step: 0.0,
            vertical: false,
            fill_color: [0.24, 0.58, 0.96, 1.0],
            thumb_color: [1.0, 1.0, 1.0, 1.0],
            disabled: false,
            dragging: false,
        }
    }
}

impl UiSlider {
    pub fn clamp_and_snap(&self, raw: f32) -> f32 {
        let lo = self.min.min(self.max);
        let hi = self.min.max(self.max);
        let clamped = raw.clamp(lo, hi);
        if self.step > 0.0 && self.step.is_finite() {
            let steps = ((clamped - lo) / self.step).round();
            (lo + steps * self.step).clamp(lo, hi)
        } else {
            clamped
        }
    }

    pub fn normalized(&self) -> f32 {
        let span = self.max - self.min;
        if span.abs() <= f32::EPSILON {
            0.0
        } else {
            ((self.value - self.min) / span).clamp(0.0, 1.0)
        }
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiCheckbox {
    pub checked: bool,
    pub check_color: [f32; 4],
    pub disabled: bool,
}

impl Default for UiCheckbox {
    fn default() -> Self {
        Self {
            checked: false,
            check_color: [0.24, 0.58, 0.96, 1.0],
            disabled: false,
        }
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiToggle {
    pub checked: bool,
    pub on_color: [f32; 4],
    pub off_color: [f32; 4],
    pub knob_color: [f32; 4],
    pub disabled: bool,
}

impl Default for UiToggle {
    fn default() -> Self {
        Self {
            checked: false,
            on_color: [0.24, 0.58, 0.96, 1.0],
            off_color: [0.28, 0.31, 0.36, 1.0],
            knob_color: [1.0, 1.0, 1.0, 1.0],
            disabled: false,
        }
    }
}

#[derive(Component, Clone, Debug, Default, PartialEq, Eq)]
pub struct UiRadioGroup {
    pub selected: String,
}

#[derive(Component, Clone, Debug, PartialEq)]
pub struct UiRadioButton {
    pub group: String,
    pub value: String,
    pub dot_color: [f32; 4],
    pub disabled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollDragAxis {
    Horizontal,
    Vertical,
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiScrollView {
    pub scroll_x: bool,
    pub scroll_y: bool,
    pub show_scrollbar: bool,
    pub scrollbar_color: [f32; 4],
    pub dragging_axis: Option<ScrollDragAxis>,
    pub drag_start_pointer: [f32; 2],
    pub drag_start_scroll: [f32; 2],
}

impl Default for UiScrollView {
    fn default() -> Self {
        Self {
            scroll_x: false,
            scroll_y: true,
            show_scrollbar: true,
            scrollbar_color: [0.65, 0.70, 0.78, 0.7],
            dragging_axis: None,
            drag_start_pointer: [0.0; 2],
            drag_start_scroll: [0.0; 2],
        }
    }
}

#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct UiScrollPosition {
    pub x: f32,
    pub y: f32,
    pub max_x: f32,
    pub max_y: f32,
}

#[derive(Component, Clone, Debug, PartialEq)]
pub struct UiTextInput {
    pub value: String,
    pub placeholder: String,
    pub max_len: Option<usize>,
    pub disabled: bool,
    pub focused: bool,
    /// Caret index measured in Unicode scalar (`char`) indices within `value`.
    pub caret: usize,
    /// Optional selection anchor measured in Unicode scalar (`char`) indices.
    pub selection_anchor: Option<usize>,
    pub caret_blink: f32,
    pub text_color: [f32; 4],
    pub placeholder_color: [f32; 4],
    pub font_size: f32,
}

impl Default for UiTextInput {
    fn default() -> Self {
        Self {
            value: String::new(),
            placeholder: String::new(),
            max_len: None,
            disabled: false,
            focused: false,
            caret: 0,
            selection_anchor: None,
            caret_blink: 0.0,
            text_color: [1.0, 1.0, 1.0, 1.0],
            placeholder_color: [0.55, 0.60, 0.68, 1.0],
            font_size: 16.0,
        }
    }
}

impl UiTextInput {
    pub fn char_len(&self) -> usize {
        self.value.chars().count()
    }

    pub fn byte_offset_for_char(&self, char_idx: usize) -> usize {
        self.value
            .char_indices()
            .nth(char_idx)
            .map_or(self.value.len(), |(byte_idx, _)| byte_idx)
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?;
        let lo = anchor.min(self.caret).min(self.char_len());
        let hi = anchor.max(self.caret).min(self.char_len());
        (lo != hi).then_some((lo, hi))
    }

    pub fn clamp_caret(&mut self) {
        let len = self.char_len();
        self.caret = self.caret.min(len);
        if let Some(anchor) = &mut self.selection_anchor {
            *anchor = (*anchor).min(len);
            if *anchor == self.caret {
                self.selection_anchor = None;
            }
        }
    }
}

#[derive(Component, Clone, Debug, PartialEq)]
pub struct UiDropdown {
    pub options: Vec<String>,
    pub selected: usize,
    pub open: bool,
    pub hovered_option: Option<usize>,
    pub disabled: bool,
    pub menu_bg: [f32; 4],
    pub highlight_color: [f32; 4],
    pub text_color: [f32; 4],
    pub font_size: f32,
}

impl Default for UiDropdown {
    fn default() -> Self {
        Self {
            options: Vec::new(),
            selected: 0,
            open: false,
            hovered_option: None,
            disabled: false,
            menu_bg: [0.14, 0.16, 0.20, 0.98],
            highlight_color: [0.24, 0.58, 0.96, 1.0],
            text_color: [1.0, 1.0, 1.0, 1.0],
            font_size: 16.0,
        }
    }
}

impl UiDropdown {
    pub fn selected_label(&self) -> &str {
        self.options
            .get(self.selected)
            .map(String::as_str)
            .unwrap_or("")
    }

    pub fn item_height(&self) -> f32 {
        (self.font_size * 1.85).max(28.0)
    }

    pub fn menu_rect(&self, node: &UiComputedNode) -> [f32; 4] {
        let h = self.item_height() * self.options.len() as f32;
        [node.x, node.y + node.height + 2.0, node.width.max(120.0), h]
    }
}

#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct UiModal {
    pub open: bool,
    pub close_on_backdrop: bool,
    pub close_on_escape: bool,
    pub scrim_color: [f32; 4],
}

impl Default for UiModal {
    fn default() -> Self {
        Self {
            open: false,
            close_on_backdrop: true,
            close_on_escape: true,
            scrim_color: [0.0, 0.0, 0.0, 0.58],
        }
    }
}

/// Typed UI events emitted by interactive widgets and consumed by `on_ui_event`.
#[derive(Clone, Debug, PartialEq)]
pub enum UiEvent {
    Click {
        id: String,
        entity: Entity,
    },
    ValueChanged {
        id: String,
        entity: Entity,
        value: f32,
    },
    Toggled {
        id: String,
        entity: Entity,
        checked: bool,
    },
    SelectionChanged {
        id: String,
        entity: Entity,
        index: usize,
        value: String,
    },
    TextChanged {
        id: String,
        entity: Entity,
        text: String,
    },
    Submitted {
        id: String,
        entity: Entity,
        text: String,
    },
    ModalClosed {
        id: String,
        entity: Entity,
    },
    PointerDown {
        id: String,
        entity: Entity,
        pointer: PointerId,
        button: Option<MouseButton>,
        pos: [f32; 2],
    },
    PointerUp {
        id: String,
        entity: Entity,
        pointer: PointerId,
        button: Option<MouseButton>,
        pos: [f32; 2],
    },
    HoverEnter {
        id: String,
        entity: Entity,
    },
    HoverExit {
        id: String,
        entity: Entity,
    },
    FocusGained {
        id: String,
        entity: Entity,
    },
    FocusLost {
        id: String,
        entity: Entity,
    },
}

impl UiEvent {
    pub fn entity(&self) -> Entity {
        match self {
            Self::Click { entity, .. }
            | Self::ValueChanged { entity, .. }
            | Self::Toggled { entity, .. }
            | Self::SelectionChanged { entity, .. }
            | Self::TextChanged { entity, .. }
            | Self::Submitted { entity, .. }
            | Self::ModalClosed { entity, .. }
            | Self::PointerDown { entity, .. }
            | Self::PointerUp { entity, .. }
            | Self::HoverEnter { entity, .. }
            | Self::HoverExit { entity, .. }
            | Self::FocusGained { entity, .. }
            | Self::FocusLost { entity, .. } => *entity,
        }
    }
}
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiInstance(pub AssetUid, pub u64, pub u32);
pub(crate) fn root_order(w: &crate::ecs::EcsWorld, e: Entity) -> (u64, u32, u64) {
    (
        w.get::<UiInstance>(e).map_or(0, |i| i.1),
        w.get::<crate::scene::components::Hierarchy>(e)
            .map_or(0, |h| h.order),
        e.to_bits(),
    )
}

/// Resource indexing `UiId` strings and mounted `.ui.toml` page root entities.
#[derive(Resource, Clone, Debug, Default)]
pub struct UiIdIndex {
    pub by_persistent: HashMap<(AssetUid, u32), Entity>,
    pub by_page: HashMap<AssetUid, HashMap<String, Entity>>,
    pub next_order: u64,
    pub pages: HashMap<AssetUid, Vec<Entity>>,
}

impl UiIdIndex {
    pub fn get(&self, id: &str) -> Option<Entity> {
        let mut all = self.by_page.values().filter_map(|m| m.get(id).copied());
        let first = all.next()?;
        all.next().is_none().then_some(first)
    }
    pub fn lookup(&self, page: Option<AssetUid>, id: &str) -> Option<Entity> {
        match page {
            Some(p) => self.by_page.get(&p)?.get(id).copied(),
            None => self.get(id),
        }
    }
}

/// Resource holding the current frame's emitted `UiEvent` queue.
#[derive(Resource, Clone, Debug, Default)]
pub struct UiEventQueue {
    pub events: Vec<UiEvent>,
}

impl UiEventQueue {
    pub fn push(&mut self, event: UiEvent) {
        self.events.push(event);
    }

    pub fn drain(&mut self) -> Vec<UiEvent> {
        std::mem::take(&mut self.events)
    }
}
