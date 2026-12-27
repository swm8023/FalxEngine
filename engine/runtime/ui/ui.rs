//! Bevy-style screen-space ECS-UI subsystem:
//! - Declarative `.ui.toml` mounting directly into `EcsWorld`
//! - Incremental `taffy` Flexbox / CSS Grid / Absolute layout + scissor clip propagation
//! - `cosmic-text` multilingual shaping & shelf-packed RGBA8 glyph atlas (zero OS font scan)

pub mod components;
pub mod extract;
pub mod glyph_atlas;
pub mod interaction;
pub mod layout;
pub mod loader;
pub mod stack;

pub use components::*;
pub use extract::{UiDrawList, UiPass, UiQuadCmd, UiQuadMode, UiQuadTexture, extract_ui_draw_list};
pub use glyph_atlas::{
    FALLBACK_FONT_BYTES, GLYPH_ATLAS_PAGE_SIZE, GlyphAtlasUpload, GlyphEntry, PositionedGlyph,
    TextShaperAndAtlas,
};
pub use interaction::{
    PointerCapture, PointerCaptureKind, UiFocus, process_ui_interaction, set_ui_focus,
};
pub use layout::UiSurface;
pub use loader::{clear_all_ui, mount_ui_layout, unmount_ui_layout};
pub use stack::{UiStack, build_ui_stack};

use crate::ecs::EcsWorld;
use crate::scene::assets::AssetStore;

/// Ensures `UiSurface`, `UiIdIndex`, and `UiEventQueue` resources exist in `world`.
pub fn ensure_ui_resources(world: &mut EcsWorld) {
    if !world.contains_resource::<UiSurface>() {
        world.insert_resource(UiSurface::default());
    }
    if !world.contains_resource::<UiIdIndex>() {
        world.insert_resource(UiIdIndex::default());
    }
    if !world.contains_resource::<UiEventQueue>() {
        world.insert_resource(UiEventQueue::default());
    }
    if !world.contains_resource::<UiFocus>() {
        world.insert_resource(UiFocus::default());
    }
    if !world.contains_resource::<UiStack>() {
        world.insert_resource(UiStack::default());
    }
}

/// Synchronizes all UI nodes in `world` into `UiSurface`, computes incremental layout,
/// and updates `UiComputedNode` + `UiScrollPosition` bounds.
pub fn update_ui_layout(
    world: &mut EcsWorld,
    assets: Option<&AssetStore>,
    viewport_size: [f32; 2],
    dpi_scale: f32,
) {
    ensure_ui_resources(world);
    let mut surface = world.remove_resource::<UiSurface>().unwrap_or_default();
    surface.sync_and_compute(world, assets, viewport_size, dpi_scale);
    world.insert_resource(surface);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        FontAsset, UiAlignItems, UiDisplay, UiFlexDirection, UiJustifyContent, UiLayoutAsset,
        UiNodeDef, UiOverflowAxis, UiPositionType, UiRectDef, UiTextAlign, UiTextDef, UiVal,
        UiWidgetDef,
    };
    use crate::fileloader::uid::AssetUid;
    use std::sync::Arc;

    #[test]
    fn mount_and_unmount_ui_layout_lifecycle() {
        let mut world = EcsWorld::new();
        let page_uid = AssetUid::deterministic("test", "/assets/ui/hud");
        let layout = UiLayoutAsset {
            name: "Hud".into(),
            default_font: None,
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                UiNodeDef {
                    id: "root".into(),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "title".into(),
                    parent: Some("root".into()),
                    text: Some(UiTextDef {
                        content: "Falx HUD".into(),
                        font: None,
                        size: 20.0,
                        line_height: None,
                        color: [1.0; 4],
                        align: UiTextAlign::Left,
                        wrap: true,
                    }),
                    ..Default::default()
                },
                UiNodeDef {
                    id: "start_btn".into(),
                    parent: Some("root".into()),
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

        let roots = mount_ui_layout(&mut world, page_uid, &layout).unwrap();
        assert_eq!(roots.len(), 1);
        assert!(world.resource::<UiIdIndex>().get("root").is_some());
        assert!(world.resource::<UiIdIndex>().get("title").is_some());
        assert!(world.resource::<UiIdIndex>().get("start_btn").is_some());

        update_ui_layout(&mut world, None, [800.0, 600.0], 1.0);
        assert_eq!(world.resource::<UiSurface>().tracked_node_count(), 3);

        // Unmounting despawns entire hierarchy and removes tracked taffy nodes on next sync.
        let removed = unmount_ui_layout(&mut world, page_uid);
        assert_eq!(removed, 3);
        assert!(world.resource::<UiIdIndex>().get("root").is_none());
        assert!(world.resource::<UiIdIndex>().get("start_btn").is_none());

        update_ui_layout(&mut world, None, [800.0, 600.0], 1.0);
        assert_eq!(world.resource::<UiSurface>().tracked_node_count(), 0);
    }

    #[test]
    fn taffy_layout_computes_flexbox_grid_absolute_and_overflow_clip_rects() {
        let mut world = EcsWorld::new();
        let page_uid = AssetUid::deterministic("test", "/assets/ui/layout_test");

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);
        root.style.flex_direction = UiFlexDirection::Column;
        root.style.padding = UiRectDef::px(20.0);
        root.style.row_gap = 10.0;

        // Flexbox row with 2 flex_grow items
        let mut flex_row = UiNodeDef {
            id: "flex_row".into(),
            parent: Some("root".into()),
            ..Default::default()
        };
        flex_row.style.width = UiVal::Percent(100.0);
        flex_row.style.height = UiVal::Px(60.0);
        flex_row.style.column_gap = 20.0;
        flex_row.style.justify_content = UiJustifyContent::SpaceBetween;
        flex_row.style.align_items = UiAlignItems::Center;

        let mut flex_a = UiNodeDef {
            id: "flex_a".into(),
            parent: Some("flex_row".into()),
            ..Default::default()
        };
        flex_a.style.flex_grow = 1.0;
        flex_a.style.height = UiVal::Px(40.0);

        let mut flex_b = UiNodeDef {
            id: "flex_b".into(),
            parent: Some("flex_row".into()),
            ..Default::default()
        };
        flex_b.style.flex_grow = 1.0;
        flex_b.style.height = UiVal::Px(40.0);

        // 2-column CSS Grid
        let mut grid = UiNodeDef {
            id: "grid".into(),
            parent: Some("root".into()),
            ..Default::default()
        };
        grid.style.display = UiDisplay::Grid;
        grid.style.width = UiVal::Px(220.0);
        grid.style.height = UiVal::Px(100.0);
        grid.style.grid_columns = 2;
        grid.style.column_gap = 20.0;

        let mut g1 = UiNodeDef {
            id: "g1".into(),
            parent: Some("grid".into()),
            ..Default::default()
        };
        g1.style.height = UiVal::Px(50.0);
        let mut g2 = UiNodeDef {
            id: "g2".into(),
            parent: Some("grid".into()),
            ..Default::default()
        };
        g2.style.height = UiVal::Px(50.0);

        // Clipped ScrollView container
        let mut scroll = UiNodeDef {
            id: "scroll".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::ScrollView {
                scroll_x: false,
                scroll_y: true,
                show_scrollbar: true,
                scrollbar_color: [0.6, 0.6, 0.6, 0.8],
            }),
            ..Default::default()
        };
        scroll.style.width = UiVal::Px(200.0);
        scroll.style.height = UiVal::Px(100.0);
        scroll.style.flex_direction = UiFlexDirection::Column;
        scroll.style.overflow_y = UiOverflowAxis::Scroll;

        let mut tall_child = UiNodeDef {
            id: "tall_child".into(),
            parent: Some("scroll".into()),
            ..Default::default()
        };
        tall_child.style.width = UiVal::Px(180.0);
        tall_child.style.height = UiVal::Px(260.0);
        tall_child.style.flex_shrink = 0.0;

        // Absolute positioned badge
        let mut badge = UiNodeDef {
            id: "badge".into(),
            parent: Some("root".into()),
            ..Default::default()
        };
        badge.style.position_type = UiPositionType::Absolute;
        badge.style.right = UiVal::Px(12.0);
        badge.style.top = UiVal::Px(16.0);
        badge.style.width = UiVal::Px(80.0);
        badge.style.height = UiVal::Px(30.0);

        let layout = UiLayoutAsset {
            name: "LayoutTest".into(),
            default_font: None,
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                root, flex_row, flex_a, flex_b, grid, g1, g2, scroll, tall_child, badge,
            ]),
        };
        mount_ui_layout(&mut world, page_uid, &layout).unwrap();
        update_ui_layout(&mut world, None, [800.0, 600.0], 1.0);

        let get_node = |w: &EcsWorld, id: &str| {
            let e = w.resource::<UiIdIndex>().get(id).unwrap();
            *w.get::<UiComputedNode>(e).unwrap()
        };

        // Flexbox row width = 800 - 40 padding = 760; 2 equal items + 20 gap => 370 each.
        let a = get_node(&world, "flex_a");
        let b = get_node(&world, "flex_b");
        assert!((a.width - 370.0).abs() < 1.0, "a={a:?}");
        assert!((b.width - 370.0).abs() < 1.0, "b={b:?}");
        assert!((b.x - (a.x + a.width + 20.0)).abs() < 1.0);
        // Vertically centered in 60px row: y = 20 + (60 - 40)/2 = 30.
        assert!((a.y - 30.0).abs() < 1.0, "a={a:?}");

        // Grid 2 columns in 220px with 20px gap => 100px each.
        let c1 = get_node(&world, "g1");
        let c2 = get_node(&world, "g2");
        assert!((c1.width - 100.0).abs() < 1.0, "c1={c1:?}");
        assert!((c2.width - 100.0).abs() < 1.0, "c2={c2:?}");
        assert!((c2.x - (c1.x + 120.0)).abs() < 1.0, "c1={c1:?} c2={c2:?}");

        // Absolute badge: right=12, width=80 in 800px root => x=708, top=16 => y=16.
        let bd = get_node(&world, "badge");
        assert!((bd.x - 708.0).abs() < 1.0, "badge={bd:?}");
        assert!((bd.y - 16.0).abs() < 1.0, "badge={bd:?}");

        // ScrollView scissor clip propagation & scroll offset clamping.
        let sc_entity = world.resource::<UiIdIndex>().get("scroll").unwrap();
        let sc_rect = get_node(&world, "scroll");
        let sp = *world.get::<UiScrollPosition>(sc_entity).unwrap();
        assert!((sp.max_y - 160.0).abs() < 1.0, "sp={sp:?}");
        let tc0 = get_node(&world, "tall_child");
        assert_eq!(tc0.clip_rect, Some(sc_rect.rect()));
        assert!((tc0.y - sc_rect.y).abs() < 1.0);

        // Scroll down by 50px (and test clamping above max_y).
        world.get_mut::<UiScrollPosition>(sc_entity).unwrap().y = 50.0;
        update_ui_layout(&mut world, None, [800.0, 600.0], 1.0);
        let tc1 = get_node(&world, "tall_child");
        assert!((tc1.y - (sc_rect.y - 50.0)).abs() < 1.0, "tc1={tc1:?}");
    }

    #[test]
    fn cosmic_text_wraps_multilingual_text_and_packs_glyph_atlas_uploads() {
        let mut shaper = TextShaperAndAtlas::default();
        assert!(!shaper.fallback_family().is_empty());

        let (single_w, single_h) = shaper.measure_text(
            "Hello Falx Engine UI layout test with wrapping",
            None,
            18.0,
            None,
            false,
            UiTextAlign::Left,
            None,
            1.0,
        );
        let (wrapped_w, wrapped_h) = shaper.measure_text(
            "Hello Falx Engine UI layout test with wrapping",
            None,
            18.0,
            None,
            true,
            UiTextAlign::Left,
            Some(120.0),
            1.0,
        );
        assert!(single_w > 120.0);
        assert!(wrapped_w <= 125.0, "wrapped_w={wrapped_w}");
        assert!(
            wrapped_h > single_h * 1.5,
            "wrapped_h={wrapped_h} should wrap to multiple lines vs single_h={single_h}"
        );

        let glyphs = shaper.shape_and_rasterize(
            "Falx UI 123 中文",
            None,
            20.0,
            None,
            [1.0, 0.9, 0.8, 1.0],
            true,
            UiTextAlign::Left,
            300.0,
            None,
            1.0,
        );
        assert!(!glyphs.is_empty(), "expected rasterized glyph quads");
        let uploads = shaper.drain_uploads();
        assert!(!uploads.is_empty(), "expected incremental glyph atlas uploads");
        assert!(shaper.cached_glyph_count() >= uploads.len());
        for u in &uploads {
            assert_eq!(u.rgba.len(), (u.width * u.height * 4) as usize);
        }

        // Second shape of the exact same string hits the glyph cache and emits zero new uploads.
        let glyphs2 = shaper.shape_and_rasterize(
            "Falx UI 123 中文",
            None,
            20.0,
            None,
            [1.0, 0.9, 0.8, 1.0],
            true,
            UiTextAlign::Left,
            300.0,
            None,
            1.0,
        );
        assert_eq!(glyphs.len(), glyphs2.len());
        assert!(shaper.drain_uploads().is_empty());

        // Explicit FontAsset registration from AssetStore works cleanly.
        let store = AssetStore::default();
        let font_uid = AssetUid::deterministic("test", "/assets/fonts/custom");
        store.upsert_font(
            font_uid,
            Arc::new(FontAsset {
                name: "custom".into(),
                bytes: FALLBACK_FONT_BYTES.to_vec(),
            }),
        );
        shaper.sync_fonts_from_store(&store, [font_uid]);
        let (cw, ch) = shaper.measure_text(
            "Custom Font",
            Some(font_uid),
            16.0,
            None,
            false,
            UiTextAlign::Center,
            None,
            2.0,
        );
        assert!(cw > 0.0 && ch >= 16.0);
    }
}
