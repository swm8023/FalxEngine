//! Incremental `taffy` Flexbox/Grid/Absolute layout synchronization, text measurement,
//! `ScrollView` content-extent clamping, and scissor clip propagation into `UiComputedNode`.

use crate::ecs::{BevyChildren as Children, ChildOf, EcsWorld, Entity, Resource};
use crate::fileloader::cooked::{
    UiAlignItems, UiDisplay, UiFlexDirection, UiFlexWrap, UiJustifyContent, UiOverflowAxis,
    UiPositionType, UiRectDef, UiTextAlign, UiVal,
};
use crate::fileloader::uid::AssetUid;
use crate::scene::assets::AssetStore;
use crate::ui::components::{
    UiBorder, UiCheckbox, UiComputedNode, UiDropdown, UiModal, UiNode, UiProgressBar,
    UiRadioButton, UiScrollPosition, UiScrollView, UiSlider, UiText, UiTextInput, UiToggle,
    UiVisible, intersect_rect,
};
use crate::ui::glyph_atlas::TextShaperAndAtlas;
use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use taffy::{
    AlignItems, AvailableSpace, Dimension, Display, FlexDirection, FlexWrap, JustifyContent,
    LayoutInput, LayoutOutput, LengthPercentage, LengthPercentageAuto, NodeId, Overflow, Point,
    Position, Rect, Size, Style, TaffyTree, compute_leaf_layout,
    style_helpers::evenly_sized_tracks,
};

#[derive(Clone, Debug)]
enum LeafMeasureSpec {
    Text {
        content: String,
        font: Option<AssetUid>,
        size: f32,
        line_height: Option<f32>,
        wrap: bool,
        align: UiTextAlign,
    },
    Fixed(f32, f32),
}

/// Wrapper around `TaffyTree<Entity>` + cached `Style` map.
///
/// SAFETY: Falx disables Taffy's `calc` feature, so `CompactLengthInner` never stores any live
/// raw pointer (only packed `f32` bit values and integer tags). All mutations occur under `&mut`
/// access on the owning `World` thread.
struct SendSyncTaffy {
    tree: TaffyTree<Entity>,
    last_styles: HashMap<Entity, Style>,
}

unsafe impl Send for SendSyncTaffy {}
unsafe impl Sync for SendSyncTaffy {}

/// Per-`World` ECS resource owning the incremental `taffy::TaffyTree`, entity↔node map, and
/// `cosmic-text` text shaper + glyph atlas.
#[derive(Resource)]
pub struct UiSurface {
    taffy: SendSyncTaffy,
    root_container: NodeId,
    entity_to_node: HashMap<Entity, NodeId>,
    last_children: HashMap<NodeId, Vec<NodeId>>,
    text: Mutex<TextShaperAndAtlas>,
    viewport_size: [f32; 2],
    dpi_scale: f32,
    layout_generation: u64,
    nodes: Option<crate::ecs::query::QueryState<Entity,crate::ecs::With<UiNode>>>,
}

impl Default for UiSurface {
    fn default() -> Self {
        let mut taffy = TaffyTree::new();
        let root_container = taffy
            .new_leaf(Style {
                display: Display::Block,
                size: Size {
                    width: Dimension::length(1280.0),
                    height: Dimension::length(720.0),
                },
                ..Default::default()
            })
            .expect("create root UI taffy node");
        Self {
            taffy: SendSyncTaffy {
                tree: taffy,
                last_styles: HashMap::new(),
            },
            root_container,
            entity_to_node: HashMap::new(),
            last_children: HashMap::new(),
            text: Mutex::new(TextShaperAndAtlas::default()),
            viewport_size: [1280.0, 720.0],
            dpi_scale: 1.0,
            layout_generation: 0,
            nodes:None,
        }
    }
}

impl UiSurface {
    pub fn text(&mut self) -> &mut TextShaperAndAtlas {
        self.text.get_mut().expect("UiSurface text mutex poisoned")
    }

    pub fn viewport_size(&self) -> [f32; 2] {
        self.viewport_size
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    pub fn layout_generation(&self) -> u64 {
        self.layout_generation
    }

    pub fn tracked_node_count(&self) -> usize {
        self.entity_to_node.len()
    }

    /// Synchronizes all ECS UI entities into `taffy::TaffyTree`, computes Flexbox/Grid/Absolute
    /// layout with `cosmic-text` leaf measurement, updates `UiScrollPosition` bounds, and writes
    /// screen-space `UiComputedNode` rectangles + ancestor scissor clip bounds.
    pub fn sync_and_compute(
        &mut self,
        world: &mut EcsWorld,
        assets: Option<&AssetStore>,
        viewport_size: [f32; 2],
        dpi_scale: f32,
    ) {
        let vp_w = viewport_size[0].max(1.0);
        let vp_h = viewport_size[1].max(1.0);
        let dpi = dpi_scale.clamp(0.5, 4.0);
        let viewport_changed = (self.viewport_size[0] - vp_w).abs() > 0.01
            || (self.viewport_size[1] - vp_h).abs() > 0.01
            || (self.dpi_scale - dpi).abs() > 0.001;
        self.viewport_size = [vp_w, vp_h];
        self.dpi_scale = dpi;

        if world.component_id::<UiNode>().is_none() && self.entity_to_node.is_empty() {
            return;
        }
        // 1. Gather live UI entities in deterministic order.
        let mut live_entities: Vec<Entity> = Vec::new();
        {
            let query = self.nodes.get_or_insert_with(|| world.query_filtered());
            for entity in query.iter(world) {
                live_entities.push(entity);
            }
        }
        let live_set: HashSet<Entity> = live_entities.iter().copied().collect();

        // 2. Remove Taffy nodes for despawned / stripped UI entities.
        let stale: Vec<Entity> = self
            .entity_to_node
            .keys()
            .copied()
            .filter(|e| !live_set.contains(e))
            .collect();
        for entity in stale {
            if let Some(node_id) = self.entity_to_node.remove(&entity) {
                let _ = self.taffy.tree.remove(node_id);
                self.last_children.remove(&node_id);
            }
            self.taffy.last_styles.remove(&entity);
        }

        // 3. Collect font UIDs and sync custom project fonts from AssetStore.
        if let Some(store) = assets {
            let mut font_uids = Vec::new();
            for &entity in &live_entities {
                if let Some(txt) = world.get::<UiText>(entity)
                    && let Some(uid) = txt.font
                {
                    font_uids.push(uid);
                }
            }
            if !font_uids.is_empty() {
                self.text().sync_fonts_from_store(store, font_uids);
            }
        }

        // 4. Create missing Taffy nodes, sync styles, and build leaf measurement specs.
        let mut measure_specs: HashMap<Entity, LeafMeasureSpec> = HashMap::new();
        for &entity in &live_entities {
            let node_id = *self.entity_to_node.entry(entity).or_insert_with(|| {
                self.taffy
                    .tree
                    .new_leaf_with_context(Style::default(), entity)
                    .expect("create UI taffy node")
            });

            let ui_node = world.get::<UiNode>(entity).expect("UiNode present");
            let visible = world.get::<UiVisible>(entity).is_none_or(|v| v.0);
            let modal_closed = world.get::<UiModal>(entity).is_some_and(|m| !m.open);
            let border = world.get::<UiBorder>(entity).copied();
            let style = build_taffy_style(ui_node, visible && !modal_closed, border);

            let style_changed = self.taffy.last_styles.get(&entity) != Some(&style);
            if style_changed {
                let _ = self.taffy.tree.set_style(node_id, style.clone());
                self.taffy.last_styles.insert(entity, style);
            }

            if let Some(spec) = extract_leaf_measure_spec(world, entity) {
                // Mark leaf dirty if text content or DPI could change its measured intrinsic size.
                if viewport_changed || world.get::<UiText>(entity).is_some() {
                    let _ = self.taffy.tree.mark_dirty(node_id);
                }
                measure_specs.insert(entity, spec);
            }
        }

        // 5. Sync hierarchy into Taffy (top-level UI nodes attach to root_container).
        let mut root_ui_entities = Vec::new();
        for &entity in &live_entities {
            let has_ui_parent = world
                .get::<ChildOf>(entity)
                .is_some_and(|parent| live_set.contains(&parent.parent()));
            if !has_ui_parent {
                root_ui_entities.push(entity);
            }
        }
        // Mount order, then authored sibling order.
        root_ui_entities.sort_by_key(|&e| super::root_order(world, e));

        let root_child_nodes: Vec<NodeId> = root_ui_entities
            .iter()
            .filter_map(|e| self.entity_to_node.get(e).copied())
            .collect();
        if self.last_children.get(&self.root_container) != Some(&root_child_nodes) {
            let _ = self
                .taffy
                .tree
                .set_children(self.root_container, &root_child_nodes);
            self.last_children
                .insert(self.root_container, root_child_nodes);
        }

        for &entity in &live_entities {
            let node_id = self.entity_to_node[&entity];
            let child_nodes: Vec<NodeId> = world
                .get::<Children>(entity)
                .map(|children| {
                    children
                        .iter()
                        .copied()
                        .filter_map(|c| self.entity_to_node.get(&c).copied())
                        .collect()
                })
                .unwrap_or_default();
            if self.last_children.get(&node_id) != Some(&child_nodes) {
                let _ = self.taffy.tree.set_children(node_id, &child_nodes);
                self.last_children.insert(node_id, child_nodes);
            }
        }

        // 6. Update root viewport container style and run Taffy layout solver.
        let root_style = Style {
            display: Display::Block,
            size: Size {
                width: Dimension::length(vp_w),
                height: Dimension::length(vp_h),
            },
            ..Default::default()
        };
        if viewport_changed || self.taffy.tree.style(self.root_container).ok() != Some(&root_style)
        {
            let _ = self.taffy.tree.set_style(self.root_container, root_style);
        }

        let text_shaper = self.text.get_mut().expect("UiSurface text mutex poisoned");
        let _ = self.taffy.tree.compute_layout_with_measure(
            self.root_container,
            Size {
                width: AvailableSpace::Definite(vp_w),
                height: AvailableSpace::Definite(vp_h),
            },
            |inputs: LayoutInput,
             _node_id: NodeId,
             context: Option<&mut Entity>,
             style: &Style|
             -> LayoutOutput {
                compute_leaf_layout(
                    inputs,
                    style,
                    |_, _| 0.0,
                    |known_dimensions, available_space| {
                        let Some(entity) = context.as_deref().copied() else {
                            return known_dimensions.unwrap_or(Size::ZERO);
                        };
                        let Some(spec) = measure_specs.get(&entity) else {
                            return known_dimensions.unwrap_or(Size::ZERO);
                        };
                        let measured = match spec {
                            LeafMeasureSpec::Fixed(w, h) => Size {
                                width: *w,
                                height: *h,
                            },
                            LeafMeasureSpec::Text {
                                content,
                                font,
                                size,
                                line_height,
                                wrap,
                                align,
                            } => {
                                let max_w =
                                    known_dimensions.width.or(match available_space.width {
                                        AvailableSpace::Definite(w) => Some(w),
                                        AvailableSpace::MinContent => Some(1.0),
                                        AvailableSpace::MaxContent => None,
                                    });
                                let (w, h) = text_shaper.measure_text(
                                    content,
                                    *font,
                                    *size,
                                    *line_height,
                                    *wrap,
                                    *align,
                                    max_w,
                                    dpi,
                                );
                                Size {
                                    width: w,
                                    height: h,
                                }
                            }
                        };
                        Size {
                            width: known_dimensions.width.unwrap_or(measured.width),
                            height: known_dimensions.height.unwrap_or(measured.height),
                        }
                    },
                )
            },
        );

        // 7. Propagate absolute screen-space rectangles, scroll offsets, and scissor clip rects.
        for &root_entity in &root_ui_entities {
            self.propagate_computed(world, root_entity, 0.0, 0.0, None, true, dpi);
        }

        self.layout_generation = self.layout_generation.wrapping_add(1).max(1);
    }

    #[allow(clippy::too_many_arguments)]
    fn propagate_computed(
        &self,
        world: &mut EcsWorld,
        entity: Entity,
        parent_origin_x: f32,
        parent_origin_y: f32,
        inherited_clip: Option<[f32; 4]>,
        parent_visible: bool,
        dpi_scale: f32,
    ) {
        let Some(&node_id) = self.entity_to_node.get(&entity) else {
            return;
        };
        let Ok(layout) = self.taffy.tree.layout(node_id).copied() else {
            return;
        };

        let self_visible = world.get::<UiVisible>(entity).is_none_or(|v| v.0);
        let modal_closed = world.get::<UiModal>(entity).is_some_and(|m| !m.open);
        let display_none = world
            .get::<UiNode>(entity)
            .is_some_and(|n| n.display == UiDisplay::None);
        let effective_visible = parent_visible && self_visible && !modal_closed && !display_none;

        let x = parent_origin_x + layout.location.x;
        let y = parent_origin_y + layout.location.y;
        let width = layout.size.width;
        let height = layout.size.height;

        let ui_children: Vec<Entity> = world
            .get::<Children>(entity)
            .map(|c| {
                c.iter()
                    .copied()
                    .filter(|child| self.entity_to_node.contains_key(child))
                    .collect()
            })
            .unwrap_or_default();

        // Measure child extent in local coordinates for ScrollView content sizing.
        let mut content_w = width;
        let mut content_h = height;
        for &child in &ui_children {
            if let Some(&child_node) = self.entity_to_node.get(&child)
                && let Ok(cl) = self.taffy.tree.layout(child_node)
            {
                content_w = content_w.max(cl.location.x + cl.size.width);
                content_h = content_h.max(cl.location.y + cl.size.height);
            }
        }

        // Clamp ScrollPosition to computed scrollable bounds.
        let (scroll_x, scroll_y) = if world.get::<UiScrollView>(entity).is_some() {
            let max_x = (content_w - width).max(0.0);
            let max_y = (content_h - height).max(0.0);
            if let Some(mut sp) = world.get_mut::<UiScrollPosition>(entity) {
                sp.max_x = max_x;
                sp.max_y = max_y;
                sp.x = sp.x.clamp(0.0, max_x);
                sp.y = sp.y.clamp(0.0, max_y);
                (sp.x, sp.y)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        let computed = UiComputedNode {
            x,
            y,
            width,
            height,
            content_width: content_w,
            content_height: content_h,
            clip_rect: inherited_clip,
            visible: effective_visible,
            dpi_scale,
        };
        if let Some(mut comp) = world.get_mut::<UiComputedNode>(entity) {
            *comp = computed;
        } else {
            world.entity_mut(entity).insert(computed);
        }

        // Determine clip rectangle for children.
        let clips_children = world.get::<UiNode>(entity).is_some_and(|n| {
            matches!(n.overflow_x, UiOverflowAxis::Clip | UiOverflowAxis::Scroll)
                || matches!(n.overflow_y, UiOverflowAxis::Clip | UiOverflowAxis::Scroll)
        }) || world.get::<UiScrollView>(entity).is_some();

        let child_clip = if clips_children {
            let own_rect = [x, y, width.max(0.0), height.max(0.0)];
            Some(match inherited_clip {
                Some(prev) => intersect_rect(prev, own_rect),
                None => own_rect,
            })
        } else {
            inherited_clip
        };

        let child_origin_x = x - scroll_x;
        let child_origin_y = y - scroll_y;
        for child in ui_children {
            self.propagate_computed(
                world,
                child,
                child_origin_x,
                child_origin_y,
                child_clip,
                effective_visible,
                dpi_scale,
            );
        }
    }
}

fn extract_leaf_measure_spec(world: &EcsWorld, entity: Entity) -> Option<LeafMeasureSpec> {
    if let Some(txt) = world.get::<UiText>(entity) {
        return Some(LeafMeasureSpec::Text {
            content: txt.content.clone(),
            font: txt.font,
            size: txt.size,
            line_height: txt.line_height,
            wrap: txt.wrap,
            align: txt.align,
        });
    }
    if world.get::<UiCheckbox>(entity).is_some() || world.get::<UiRadioButton>(entity).is_some() {
        return Some(LeafMeasureSpec::Fixed(20.0, 20.0));
    }
    if world.get::<UiToggle>(entity).is_some() {
        return Some(LeafMeasureSpec::Fixed(44.0, 24.0));
    }
    if let Some(slider) = world.get::<UiSlider>(entity) {
        return Some(if slider.vertical {
            LeafMeasureSpec::Fixed(24.0, 140.0)
        } else {
            LeafMeasureSpec::Fixed(160.0, 24.0)
        });
    }
    if let Some(bar) = world.get::<UiProgressBar>(entity) {
        return Some(if bar.vertical {
            LeafMeasureSpec::Fixed(16.0, 120.0)
        } else {
            LeafMeasureSpec::Fixed(160.0, 16.0)
        });
    }
    if let Some(input) = world.get::<UiTextInput>(entity) {
        return Some(LeafMeasureSpec::Fixed(
            180.0,
            (input.font_size * 1.9).max(30.0),
        ));
    }
    if let Some(dd) = world.get::<UiDropdown>(entity) {
        return Some(LeafMeasureSpec::Fixed(180.0, dd.item_height()));
    }
    None
}

fn map_dim(v: UiVal) -> Dimension {
    match v {
        UiVal::Auto => Dimension::auto(),
        UiVal::Px(px) => Dimension::length(px),
        UiVal::Percent(pct) => Dimension::percent(pct / 100.0),
    }
}

fn map_lp(v: UiVal) -> LengthPercentage {
    match v {
        UiVal::Auto => LengthPercentage::length(0.0),
        UiVal::Px(px) => LengthPercentage::length(px),
        UiVal::Percent(pct) => LengthPercentage::percent(pct / 100.0),
    }
}

fn map_lpa(v: UiVal) -> LengthPercentageAuto {
    match v {
        UiVal::Auto => LengthPercentageAuto::auto(),
        UiVal::Px(px) => LengthPercentageAuto::length(px),
        UiVal::Percent(pct) => LengthPercentageAuto::percent(pct / 100.0),
    }
}

fn map_rect_lpa(r: UiRectDef) -> Rect<LengthPercentageAuto> {
    Rect {
        left: map_lpa(r.left),
        right: map_lpa(r.right),
        top: map_lpa(r.top),
        bottom: map_lpa(r.bottom),
    }
}

fn map_rect_lp(r: UiRectDef) -> Rect<LengthPercentage> {
    Rect {
        left: map_lp(r.left),
        right: map_lp(r.right),
        top: map_lp(r.top),
        bottom: map_lp(r.bottom),
    }
}

fn map_overflow(o: UiOverflowAxis) -> Overflow {
    match o {
        UiOverflowAxis::Visible => Overflow::Visible,
        UiOverflowAxis::Clip => Overflow::Clip,
        UiOverflowAxis::Scroll => Overflow::Scroll,
    }
}

fn build_taffy_style(node: &UiNode, visible: bool, border: Option<UiBorder>) -> Style {
    let display = if !visible {
        Display::None
    } else {
        match node.display {
            UiDisplay::Flex => Display::Flex,
            UiDisplay::Grid => Display::Grid,
            UiDisplay::Block => Display::Block,
            UiDisplay::None => Display::None,
        }
    };
    let border_rect = if let Some(b) = border {
        Rect {
            left: LengthPercentage::length(b.width[0].max(0.0)),
            right: LengthPercentage::length(b.width[1].max(0.0)),
            top: LengthPercentage::length(b.width[2].max(0.0)),
            bottom: LengthPercentage::length(b.width[3].max(0.0)),
        }
    } else {
        Rect::zero()
    };

    Style {
        display,
        position: match node.position_type {
            UiPositionType::Relative => Position::Relative,
            UiPositionType::Absolute => Position::Absolute,
        },
        inset: Rect {
            left: map_lpa(node.left),
            right: map_lpa(node.right),
            top: map_lpa(node.top),
            bottom: map_lpa(node.bottom),
        },
        size: Size {
            width: map_dim(node.width),
            height: map_dim(node.height),
        },
        min_size: Size {
            width: map_lpa(node.min_width),
            height: map_lpa(node.min_height),
        },
        max_size: Size {
            width: map_lpa(node.max_width),
            height: map_lpa(node.max_height),
        },
        aspect_ratio: node.aspect_ratio,
        margin: map_rect_lpa(node.margin),
        padding: map_rect_lp(node.padding),
        border: border_rect,
        flex_direction: match node.flex_direction {
            UiFlexDirection::Row => FlexDirection::Row,
            UiFlexDirection::Column => FlexDirection::Column,
            UiFlexDirection::RowReverse => FlexDirection::RowReverse,
            UiFlexDirection::ColumnReverse => FlexDirection::ColumnReverse,
        },
        flex_wrap: match node.flex_wrap {
            UiFlexWrap::NoWrap => FlexWrap::NoWrap,
            UiFlexWrap::Wrap => FlexWrap::Wrap,
            UiFlexWrap::WrapReverse => FlexWrap::WrapReverse,
        },
        align_items: match node.align_items {
            UiAlignItems::Stretch => AlignItems::STRETCH,
            UiAlignItems::FlexStart => AlignItems::FLEX_START,
            UiAlignItems::FlexEnd => AlignItems::FLEX_END,
            UiAlignItems::Center => AlignItems::CENTER,
            UiAlignItems::Baseline => AlignItems::BASELINE,
        },
        justify_content: match node.justify_content {
            UiJustifyContent::FlexStart => JustifyContent::FLEX_START,
            UiJustifyContent::FlexEnd => JustifyContent::FLEX_END,
            UiJustifyContent::Center => JustifyContent::CENTER,
            UiJustifyContent::SpaceBetween => JustifyContent::SPACE_BETWEEN,
            UiJustifyContent::SpaceAround => JustifyContent::SPACE_AROUND,
            UiJustifyContent::SpaceEvenly => JustifyContent::SPACE_EVENLY,
        },
        flex_grow: node.flex_grow,
        flex_shrink: node.flex_shrink,
        flex_basis: map_dim(node.flex_basis),
        gap: Size {
            width: LengthPercentage::length(node.column_gap.max(0.0)),
            height: LengthPercentage::length(node.row_gap.max(0.0)),
        },
        grid_template_columns: if node.grid_columns > 0 {
            evenly_sized_tracks(node.grid_columns)
        } else {
            Vec::new()
        },
        grid_template_rows: if node.grid_rows > 0 {
            evenly_sized_tracks(node.grid_rows)
        } else {
            Vec::new()
        },
        overflow: Point {
            x: map_overflow(node.overflow_x),
            y: map_overflow(node.overflow_y),
        },
        ..Default::default()
    }
}
