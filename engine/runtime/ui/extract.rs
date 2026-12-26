//! Thread-safe 2D UI draw list extraction (`UiDrawList`, `UiQuadCmd`, `UiPass`)
//! flattening ECS-UI nodes, 9-slice images, mainstream widget visuals, and shaped glyphs
//! in exact `UiStack` Z-order with hardware scissor clip rectangles.

use crate::ecs::{ChildOf, EcsWorld, Entity};
use crate::fileloader::cooked::{
    UiAlignItems, UiFlexDirection, UiImageScaleMode, UiJustifyContent, UiTextAlign,
};
use crate::fileloader::uid::AssetUid;
use crate::foundation::TargetId;
use crate::scene::assets::AssetStore;
use crate::ui::components::{
    UiBackgroundColor, UiBorder, UiBorderRadius, UiButton, UiCheckbox, UiComputedNode, UiDropdown,
    UiIdIndex, UiImage, UiInteraction, UiModal, UiNode, UiOutline, UiProgressBar, UiRadioButton,
    UiRadioGroup, UiScrollPosition, UiScrollView, UiSlider, UiText, UiTextInput, UiToggle,
};
use crate::ui::glyph_atlas::GlyphAtlasUpload;
use crate::ui::layout::UiSurface;
use crate::ui::stack::build_ui_stack;
use std::sync::Arc;

/// Rendering mode encoded into `UiQuad.flags.x` in `engine/assets/shaders/ui.wesl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum UiQuadMode {
    SolidRect = 0,
    Textured = 1,
    GlyphMask = 2,
    GlyphColor = 3,
}

/// Texture source bound for a UI quad batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum UiQuadTexture {
    None,
    Asset(AssetUid),
    GlyphPage(u32),
}

/// Flattened 2D UI quad primitive in logical viewport pixels (top-left origin).
#[derive(Clone, Debug, PartialEq)]
pub struct UiQuadCmd {
    /// `[x, y, width, height]` in logical pixels.
    pub rect: [f32; 4],
    /// `[u0, v0, u1, v1]` texture coordinates.
    pub uv_rect: [f32; 4],
    /// Fill/tint color in sRGB `[0.0, 1.0]`.
    pub fill_color: [f32; 4],
    /// Border color in sRGB `[0.0, 1.0]`.
    pub border_color: [f32; 4],
    /// Independent `[left, right, top, bottom]` border widths in logical pixels.
    pub border_width: [f32; 4],
    /// Corner radii `[top_left, top_right, bottom_right, bottom_left]` in logical pixels.
    pub radius: [f32; 4],
    pub mode: UiQuadMode,
    pub texture: UiQuadTexture,
    /// Optional scissor clip rectangle `[x, y, width, height]` in logical pixels.
    pub clip_rect: Option<[f32; 4]>,
}

impl UiQuadCmd {
    pub fn solid(rect: [f32; 4], fill_color: [f32; 4], clip_rect: Option<[f32; 4]>) -> Self {
        Self {
            rect,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            fill_color,
            border_color: [0.0; 4],
            border_width: [0.0; 4],
            radius: [0.0; 4],
            mode: UiQuadMode::SolidRect,
            texture: UiQuadTexture::None,
            clip_rect,
        }
    }
}

/// Immutable per-frame 2D UI snapshot transferred across the Game → Render → RHI boundary.
#[derive(Clone, Debug, Default)]
pub struct UiDrawList {
    pub viewport_size: [f32; 2],
    pub dpi_scale: f32,
    pub quads: Vec<UiQuadCmd>,
    pub atlas_id: u32,
    pub atlas_generation: u64,
    pub atlas_uploads: Vec<GlyphAtlasUpload>,
    pub atlas_full_pages: Vec<GlyphAtlasUpload>,
}

impl UiDrawList {
    pub fn is_empty(&self) -> bool {
        self.quads.is_empty()
    }
}

/// Per-target UI render pass attached to `Frame::ui_passes`.
#[derive(Clone)]
pub struct UiPass {
    pub target: TargetId,
    pub draw_list: Arc<UiDrawList>,
    pub assets: AssetStore,
}

const SCROLLBAR_DRAW_THICKNESS: f32 = 6.0;
const SCROLLBAR_MARGIN: f32 = 2.0;

/// Flattens all visible ECS-UI nodes in `world` into an immutable `Arc<UiDrawList>` in `UiStack`
/// back-to-front Z-order, rasterizing any newly needed glyphs into `UiSurface`.
pub fn extract_ui_draw_list(world: &mut EcsWorld, assets: Option<&AssetStore>) -> Arc<UiDrawList> {
    let stack = build_ui_stack(world);
    world.insert_resource(stack.clone());

    let mut surface = world.remove_resource::<UiSurface>().unwrap_or_default();
    let viewport_size = surface.viewport_size();
    let dpi_scale = surface.dpi_scale();

    let mut quads = Vec::new();
    let mut pending_scrollbars: Vec<(Entity, UiComputedNode, UiScrollView, UiScrollPosition)> =
        Vec::new();
    let mut open_dropdowns: Vec<(UiComputedNode, UiDropdown, Option<AssetUid>)> = Vec::new();

    for &entity in &stack.entities {
        // Flush any ScrollView scrollbar once traversal leaves that ScrollView's subtree so
        // scrollbars draw above their own clipped children but strictly beneath later siblings/modals.
        while let Some((sv_entity, _, _, _)) = pending_scrollbars.last() {
            if is_descendant_of(world, entity, *sv_entity) {
                break;
            }
            let (_, sv_comp, sv, sp) = pending_scrollbars.pop().expect("scrollbar present");
            emit_scrollbar_quads(&mut quads, sv_comp, sv, sp);
        }

        let Some(comp) = world.get::<UiComputedNode>(entity).copied() else {
            continue;
        };
        if !comp.visible || comp.width <= 0.0 || comp.height <= 0.0 {
            continue;
        }
        let rect = comp.rect();
        let clip = comp.clip_rect;
        let interaction = world
            .get::<UiInteraction>(entity)
            .copied()
            .unwrap_or(UiInteraction::None);

        // 1. Open Modal full-viewport scrim rendered behind the modal container itself.
        if let Some(modal) = world.get::<UiModal>(entity).copied()
            && modal.open
        {
            // Any scrollbars or dropdowns belonging to layers beneath this modal must finish
            // before the modal scrim dims the background.
            while let Some((_, sv_comp, sv, sp)) = pending_scrollbars.pop() {
                emit_scrollbar_quads(&mut quads, sv_comp, sv, sp);
            }
            if !open_dropdowns.is_empty() {
                emit_dropdown_menus(&mut quads, &mut surface, &mut open_dropdowns, dpi_scale);
            }
            if modal.scrim_color[3] > 0.001 {
                quads.push(UiQuadCmd::solid(
                    [0.0, 0.0, viewport_size[0], viewport_size[1]],
                    modal.scrim_color,
                    None,
                ));
            }
        }

        // 2. Outer Outline (drawn outside border box without changing layout).
        if let Some(outline) = world.get::<UiOutline>(entity).copied()
            && outline.width > 0.0
            && outline.color[3] > 0.001
        {
            let expand = outline.offset + outline.width;
            let rad = world
                .get::<UiBorderRadius>(entity)
                .map_or([0.0; 4], |r| r.0)
                .map(|r| if r > 0.0 { r + expand } else { 0.0 });
            quads.push(UiQuadCmd {
                rect: [
                    rect[0] - expand,
                    rect[1] - expand,
                    rect[2] + expand * 2.0,
                    rect[3] + expand * 2.0,
                ],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fill_color: [0.0; 4],
                border_color: outline.color,
                border_width: [outline.width; 4],
                radius: rad,
                mode: UiQuadMode::SolidRect,
                texture: UiQuadTexture::None,
                clip_rect: clip,
            });
        }

        // 3. Solid background + border + border radius (with Button state color overrides).
        let border = world.get::<UiBorder>(entity).copied().unwrap_or_default();
        let radius = world
            .get::<UiBorderRadius>(entity)
            .map_or([0.0; 4], |r| r.0);
        let mut bg_color = world
            .get::<UiBackgroundColor>(entity)
            .map_or([0.0; 4], |b| b.0);
        if let Some(btn) = world.get::<UiButton>(entity).copied() {
            bg_color = match interaction {
                UiInteraction::Disabled => btn.disabled_color.unwrap_or([
                    bg_color[0] * 0.5,
                    bg_color[1] * 0.5,
                    bg_color[2] * 0.5,
                    bg_color[3] * 0.7,
                ]),
                UiInteraction::Pressed => btn.pressed_color.unwrap_or([
                    bg_color[0] * 0.78,
                    bg_color[1] * 0.78,
                    bg_color[2] * 0.78,
                    bg_color[3],
                ]),
                UiInteraction::Hovered => btn.hover_color.unwrap_or([
                    (bg_color[0] * 1.15).min(1.0),
                    (bg_color[1] * 1.15).min(1.0),
                    (bg_color[2] * 1.15).min(1.0),
                    bg_color[3],
                ]),
                UiInteraction::None => bg_color,
            };
        }

        let has_bg = bg_color[3] > 0.001;
        let has_border = border.width.iter().any(|&w| w > 0.0) && border.color[3] > 0.001;
        if has_bg || has_border {
            quads.push(UiQuadCmd {
                rect,
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fill_color: bg_color,
                border_color: border.color,
                border_width: border.width,
                radius,
                mode: UiQuadMode::SolidRect,
                texture: UiQuadTexture::None,
                clip_rect: clip,
            });
        }

        // 4. ImageNode (Stretch or 9-slice Sliced).
        if let Some(mut img) = world.get::<UiImage>(entity).copied()
            && !img.texture.is_nil()
            && img.tint[3] > 0.001
        {
            if let Some(bound) = crate::scene::streaming::demand::bound_image(world, entity) {
                img.texture = bound;
            }
            let tex_dims = assets
                .and_then(|s| s.texture_dimensions(img.texture))
                .map(|(w, h)| (w as f32, h as f32));
            emit_image_quads(&mut quads, rect, radius, img, tex_dims, clip);
        }

        // 5. Mainstream widget specialized visuals.
        if let Some(bar) = world.get::<UiProgressBar>(entity).copied() {
            if !has_bg {
                let mut track = UiQuadCmd::solid(rect, [0.16, 0.18, 0.22, 0.95], clip);
                track.radius = if radius == [0.0; 4] { [4.0; 4] } else { radius };
                quads.push(track);
            }
            let ratio = bar.value.clamp(0.0, 1.0);
            if ratio > 0.0 {
                let fill_rect = if bar.vertical {
                    let fh = rect[3] * ratio;
                    [rect[0], rect[1] + rect[3] - fh, rect[2], fh]
                } else {
                    [rect[0], rect[1], rect[2] * ratio, rect[3]]
                };
                let mut fill = UiQuadCmd::solid(fill_rect, bar.fill_color, clip);
                fill.radius = if radius == [0.0; 4] { [4.0; 4] } else { radius };
                quads.push(fill);
            }
        }

        if let Some(slider) = world.get::<UiSlider>(entity).copied() {
            let t = slider.normalized();
            let alpha = if slider.disabled { 0.5 } else { 1.0 };
            if slider.vertical {
                let track_w = (rect[2] * 0.28).clamp(4.0, 10.0);
                let tx = rect[0] + (rect[2] - track_w) * 0.5;
                let mut track = UiQuadCmd::solid(
                    [tx, rect[1], track_w, rect[3]],
                    [0.22, 0.25, 0.30, alpha],
                    clip,
                );
                track.radius = [track_w * 0.5; 4];
                quads.push(track);

                let fh = rect[3] * t;
                if fh > 0.5 {
                    let mut fill = UiQuadCmd::solid(
                        [tx, rect[1] + rect[3] - fh, track_w, fh],
                        [
                            slider.fill_color[0],
                            slider.fill_color[1],
                            slider.fill_color[2],
                            slider.fill_color[3] * alpha,
                        ],
                        clip,
                    );
                    fill.radius = [track_w * 0.5; 4];
                    quads.push(fill);
                }

                let thumb_d = rect[2].clamp(12.0, 22.0);
                let thumb_y = rect[1] + rect[3] * (1.0 - t) - thumb_d * 0.5;
                let mut thumb = UiQuadCmd::solid(
                    [
                        rect[0] + (rect[2] - thumb_d) * 0.5,
                        thumb_y,
                        thumb_d,
                        thumb_d,
                    ],
                    [
                        slider.thumb_color[0],
                        slider.thumb_color[1],
                        slider.thumb_color[2],
                        slider.thumb_color[3] * alpha,
                    ],
                    clip,
                );
                thumb.radius = [thumb_d * 0.5; 4];
                quads.push(thumb);
            } else {
                let track_h = (rect[3] * 0.28).clamp(4.0, 10.0);
                let ty = rect[1] + (rect[3] - track_h) * 0.5;
                let mut track = UiQuadCmd::solid(
                    [rect[0], ty, rect[2], track_h],
                    [0.22, 0.25, 0.30, alpha],
                    clip,
                );
                track.radius = [track_h * 0.5; 4];
                quads.push(track);

                let fw = rect[2] * t;
                if fw > 0.5 {
                    let mut fill = UiQuadCmd::solid(
                        [rect[0], ty, fw, track_h],
                        [
                            slider.fill_color[0],
                            slider.fill_color[1],
                            slider.fill_color[2],
                            slider.fill_color[3] * alpha,
                        ],
                        clip,
                    );
                    fill.radius = [track_h * 0.5; 4];
                    quads.push(fill);
                }

                let thumb_d = rect[3].clamp(12.0, 22.0);
                let thumb_x = rect[0] + rect[2] * t - thumb_d * 0.5;
                let mut thumb = UiQuadCmd::solid(
                    [
                        thumb_x,
                        rect[1] + (rect[3] - thumb_d) * 0.5,
                        thumb_d,
                        thumb_d,
                    ],
                    [
                        slider.thumb_color[0],
                        slider.thumb_color[1],
                        slider.thumb_color[2],
                        slider.thumb_color[3] * alpha,
                    ],
                    clip,
                );
                thumb.radius = [thumb_d * 0.5; 4];
                quads.push(thumb);
            }
        }

        if let Some(cb) = world.get::<UiCheckbox>(entity).copied() {
            let side = rect[2].min(rect[3]);
            let bx = rect[0] + (rect[2] - side) * 0.5;
            let by = rect[1] + (rect[3] - side) * 0.5;
            let alpha = if cb.disabled { 0.5 } else { 1.0 };
            quads.push(UiQuadCmd {
                rect: [bx, by, side, side],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fill_color: if cb.checked {
                    [
                        cb.check_color[0],
                        cb.check_color[1],
                        cb.check_color[2],
                        cb.check_color[3] * alpha,
                    ]
                } else {
                    [0.14, 0.16, 0.20, alpha]
                },
                border_color: [0.65, 0.70, 0.78, alpha],
                border_width: [2.0; 4],
                radius: [4.0; 4],
                mode: UiQuadMode::SolidRect,
                texture: UiQuadTexture::None,
                clip_rect: clip,
            });
            if cb.checked && side >= 10.0 {
                let inset = (side * 0.26).max(3.0);
                let mut inner = UiQuadCmd::solid(
                    [
                        bx + inset,
                        by + inset,
                        side - inset * 2.0,
                        side - inset * 2.0,
                    ],
                    [1.0, 1.0, 1.0, alpha],
                    clip,
                );
                inner.radius = [2.0; 4];
                quads.push(inner);
            }
        }

        if let Some(tg) = world.get::<UiToggle>(entity).copied() {
            let alpha = if tg.disabled { 0.5 } else { 1.0 };
            let pill_r = rect[3] * 0.5;
            let track_col = if tg.checked {
                tg.on_color
            } else {
                tg.off_color
            };
            let mut track = UiQuadCmd::solid(
                rect,
                [
                    track_col[0],
                    track_col[1],
                    track_col[2],
                    track_col[3] * alpha,
                ],
                clip,
            );
            track.radius = [pill_r; 4];
            quads.push(track);

            let pad = 3.0;
            let knob_d = (rect[3] - pad * 2.0).max(6.0);
            let knob_x = if tg.checked {
                rect[0] + rect[2] - pad - knob_d
            } else {
                rect[0] + pad
            };
            let mut knob = UiQuadCmd::solid(
                [knob_x, rect[1] + pad, knob_d, knob_d],
                [
                    tg.knob_color[0],
                    tg.knob_color[1],
                    tg.knob_color[2],
                    tg.knob_color[3] * alpha,
                ],
                clip,
            );
            knob.radius = [knob_d * 0.5; 4];
            quads.push(knob);
        }

        if let Some(rb) = world.get::<UiRadioButton>(entity).cloned() {
            let is_selected = is_radio_selected(world, entity, &rb.group, &rb.value);
            let has_label = world
                .get::<UiText>(entity)
                .is_some_and(|t| !t.content.is_empty());
            let (side, bx) = if has_label || rect[2] > rect[3] * 1.4 {
                let d = (rect[3] - 12.0).clamp(14.0, 18.0);
                (d, rect[0] + 8.0)
            } else {
                let d = rect[2].min(rect[3]);
                (d, rect[0] + (rect[2] - d) * 0.5)
            };
            let by = rect[1] + (rect[3] - side) * 0.5;
            let alpha = if rb.disabled { 0.5 } else { 1.0 };
            quads.push(UiQuadCmd {
                rect: [bx, by, side, side],
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fill_color: [0.14, 0.16, 0.20, alpha],
                border_color: if is_selected {
                    [
                        rb.dot_color[0],
                        rb.dot_color[1],
                        rb.dot_color[2],
                        rb.dot_color[3] * alpha,
                    ]
                } else {
                    [0.65, 0.70, 0.78, alpha]
                },
                border_width: [2.0; 4],
                radius: [side * 0.5; 4],
                mode: UiQuadMode::SolidRect,
                texture: UiQuadTexture::None,
                clip_rect: clip,
            });
            if is_selected && side >= 10.0 {
                let inset = (side * 0.26).max(3.5);
                let dot_d = (side - inset * 2.0).max(4.0);
                let mut dot = UiQuadCmd::solid(
                    [bx + inset, by + inset, dot_d, dot_d],
                    [
                        rb.dot_color[0],
                        rb.dot_color[1],
                        rb.dot_color[2],
                        rb.dot_color[3] * alpha,
                    ],
                    clip,
                );
                dot.radius = [dot_d * 0.5; 4];
                quads.push(dot);
            }
        }

        if let Some(ti) = world.get::<UiTextInput>(entity).cloned() {
            if ti.focused {
                quads.push(UiQuadCmd {
                    rect,
                    uv_rect: [0.0, 0.0, 1.0, 1.0],
                    fill_color: [0.0; 4],
                    border_color: [0.35, 0.68, 1.0, 1.0],
                    border_width: [2.0; 4],
                    radius: if radius == [0.0; 4] { [4.0; 4] } else { radius },
                    mode: UiQuadMode::SolidRect,
                    texture: UiQuadTexture::None,
                    clip_rect: clip,
                });
            }
            let pad_x = 8.0;
            let text_x = rect[0] + pad_x;
            let text_w = (rect[2] - pad_x * 2.0).max(1.0);
            let line_h = (ti.font_size * 1.25).max(ti.font_size);
            let text_y = rect[1] + ((rect[3] - line_h) * 0.5).max(0.0);
            let inner_clip = Some(match clip {
                Some(prev) => crate::ui::components::intersect_rect(prev, rect),
                None => rect,
            });

            // Selection highlight rectangle when text is selected.
            if ti.focused
                && let Some((lo, hi)) = ti.selection_range()
            {
                let before = &ti.value[..ti.byte_offset_for_char(lo)];
                let sel_end = &ti.value[..ti.byte_offset_for_char(hi)];
                let (x0, _) = surface.text().measure_text(
                    before,
                    None,
                    ti.font_size,
                    Some(line_h),
                    false,
                    UiTextAlign::Left,
                    None,
                    dpi_scale,
                );
                let (x1, _) = surface.text().measure_text(
                    sel_end,
                    None,
                    ti.font_size,
                    Some(line_h),
                    false,
                    UiTextAlign::Left,
                    None,
                    dpi_scale,
                );
                quads.push(UiQuadCmd::solid(
                    [text_x + x0, text_y, (x1 - x0).max(2.0), line_h],
                    [0.24, 0.52, 0.90, 0.45],
                    inner_clip,
                ));
            }

            let (display_str, display_col) = if ti.value.is_empty() {
                (ti.placeholder.as_str(), ti.placeholder_color)
            } else {
                (ti.value.as_str(), ti.text_color)
            };
            if !display_str.is_empty() {
                let glyphs = surface.text().shape_and_rasterize(
                    display_str,
                    None,
                    ti.font_size,
                    Some(line_h),
                    display_col,
                    false,
                    UiTextAlign::Left,
                    text_w,
                    Some(rect[3]),
                    dpi_scale,
                );
                emit_glyph_quads(&mut quads, text_x, text_y, &glyphs, inner_clip);
            }

            // Blinking caret bar.
            if ti.focused && ti.caret_blink < 0.55 {
                let prefix = &ti.value[..ti.byte_offset_for_char(ti.caret)];
                let (caret_dx, _) = surface.text().measure_text(
                    prefix,
                    None,
                    ti.font_size,
                    Some(line_h),
                    false,
                    UiTextAlign::Left,
                    None,
                    dpi_scale,
                );
                quads.push(UiQuadCmd::solid(
                    [text_x + caret_dx, text_y, 2.0, line_h],
                    ti.text_color,
                    inner_clip,
                ));
            }
        }

        if let Some(dd) = world.get::<UiDropdown>(entity).cloned() {
            let pad_x = 10.0;
            let label = dd.selected_label();
            let line_h = (dd.font_size * 1.25).max(dd.font_size);
            let text_y = rect[1] + ((rect[3] - line_h) * 0.5).max(0.0);
            if !label.is_empty() {
                let glyphs = surface.text().shape_and_rasterize(
                    label,
                    None,
                    dd.font_size,
                    Some(line_h),
                    dd.text_color,
                    false,
                    UiTextAlign::Left,
                    (rect[2] - pad_x * 2.0 - 16.0).max(1.0),
                    Some(rect[3]),
                    dpi_scale,
                );
                emit_glyph_quads(&mut quads, rect[0] + pad_x, text_y, &glyphs, clip);
            }
            // Small chevron indicator bar on right edge.
            let chev_x = rect[0] + rect[2] - 16.0;
            let chev_y = rect[1] + rect[3] * 0.5 - 2.0;
            quads.push(UiQuadCmd::solid(
                [chev_x, chev_y, 8.0, 4.0],
                [dd.text_color[0], dd.text_color[1], dd.text_color[2], 0.8],
                clip,
            ));
            if dd.open {
                let font_uid = world.get::<UiText>(entity).and_then(|t| t.font);
                open_dropdowns.push((comp, dd, font_uid));
            }
        }

        // 6. UiText shaping & glyph quads (respecting node padding, border inset, and vertical centering).
        if let Some(txt) = world.get::<UiText>(entity).cloned()
            && !txt.content.is_empty()
            && txt.color[3] > 0.001
        {
            let node_style = world.get::<UiNode>(entity);
            let node_pad = node_style.map(|n| n.padding).unwrap_or_default();
            let pl = resolve_pad(node_pad.left, rect[2]) + border.width[0];
            let pr = resolve_pad(node_pad.right, rect[2]) + border.width[1];
            let pt = resolve_pad(node_pad.top, rect[3]) + border.width[2];
            let pb = resolve_pad(node_pad.bottom, rect[3]) + border.width[3];
            let box_w = (rect[2] - pl - pr).max(1.0);
            let box_h = (rect[3] - pt - pb).max(1.0);
            let center_vertically = world.get::<UiButton>(entity).is_some()
                || world.get::<UiRadioButton>(entity).is_some()
                || node_style.is_some_and(|n| match n.flex_direction {
                    UiFlexDirection::Row | UiFlexDirection::RowReverse => {
                        n.align_items == UiAlignItems::Center
                    }
                    UiFlexDirection::Column | UiFlexDirection::ColumnReverse => {
                        n.justify_content == UiJustifyContent::Center
                    }
                });
            let text_y = if center_vertically {
                let (_, measured_h) = surface.text().measure_text(
                    &txt.content,
                    txt.font,
                    txt.size,
                    txt.line_height,
                    txt.wrap,
                    txt.align,
                    if txt.wrap { Some(box_w) } else { None },
                    dpi_scale,
                );
                rect[1] + pt + ((box_h - measured_h) * 0.5).max(0.0)
            } else {
                rect[1] + pt
            };
            let glyphs = surface.text().shape_and_rasterize(
                &txt.content,
                txt.font,
                txt.size,
                txt.line_height,
                txt.color,
                txt.wrap,
                txt.align,
                box_w,
                Some(box_h),
                dpi_scale,
            );
            emit_glyph_quads(&mut quads, rect[0] + pl, text_y, &glyphs, clip);
        }

        // Queue scrollbars to flush right after this ScrollView's children finish rendering.
        if let Some(sv) = world.get::<UiScrollView>(entity).copied()
            && sv.show_scrollbar
            && let Some(sp) = world.get::<UiScrollPosition>(entity).copied()
        {
            pending_scrollbars.push((entity, comp, sv, sp));
        }
    }

    // 7. Flush any remaining ScrollView scrollbars still open at end of stack.
    while let Some((_, sv_comp, sv, sp)) = pending_scrollbars.pop() {
        emit_scrollbar_quads(&mut quads, sv_comp, sv, sp);
    }

    // 8. Open Dropdown floating popup menus rendered unclipped at top Z.
    if !open_dropdowns.is_empty() {
        emit_dropdown_menus(&mut quads, &mut surface, &mut open_dropdowns, dpi_scale);
    }

    let atlas_id = surface.text().atlas_id();
    let atlas_generation = surface.text().atlas_generation();
    let atlas_uploads = surface.text().drain_uploads();
    let atlas_full_pages = if !atlas_uploads.is_empty()
        || quads
            .iter()
            .any(|q| matches!(q.texture, UiQuadTexture::GlyphPage(_)))
    {
        surface.text().full_page_uploads()
    } else {
        Vec::new()
    };

    world.insert_resource(surface);

    Arc::new(UiDrawList {
        viewport_size,
        dpi_scale,
        quads,
        atlas_id,
        atlas_generation,
        atlas_uploads,
        atlas_full_pages,
    })
}

fn is_descendant_of(world: &EcsWorld, mut entity: Entity, ancestor: Entity) -> bool {
    while let Some(parent) = world.get::<ChildOf>(entity) {
        let p = parent.parent();
        if p == ancestor {
            return true;
        }
        entity = p;
    }
    false
}

fn emit_scrollbar_quads(
    quads: &mut Vec<UiQuadCmd>,
    comp: UiComputedNode,
    sv: UiScrollView,
    sp: UiScrollPosition,
) {
    if sv.scroll_y && sp.max_y > 0.0 && comp.height > 12.0 {
        let thumb_h = (comp.height * (comp.height / comp.content_height.max(comp.height)))
            .clamp(18.0, comp.height - SCROLLBAR_MARGIN * 2.0);
        let travel = (comp.height - thumb_h - SCROLLBAR_MARGIN * 2.0).max(0.0);
        let ratio = (sp.y / sp.max_y).clamp(0.0, 1.0);
        let mut thumb = UiQuadCmd::solid(
            [
                comp.x + comp.width - SCROLLBAR_DRAW_THICKNESS - SCROLLBAR_MARGIN,
                comp.y + SCROLLBAR_MARGIN + ratio * travel,
                SCROLLBAR_DRAW_THICKNESS,
                thumb_h,
            ],
            sv.scrollbar_color,
            comp.clip_rect,
        );
        thumb.radius = [SCROLLBAR_DRAW_THICKNESS * 0.5; 4];
        quads.push(thumb);
    }
    if sv.scroll_x && sp.max_x > 0.0 && comp.width > 12.0 {
        let thumb_w = (comp.width * (comp.width / comp.content_width.max(comp.width)))
            .clamp(18.0, comp.width - SCROLLBAR_MARGIN * 2.0);
        let travel = (comp.width - thumb_w - SCROLLBAR_MARGIN * 2.0).max(0.0);
        let ratio = (sp.x / sp.max_x).clamp(0.0, 1.0);
        let mut thumb = UiQuadCmd::solid(
            [
                comp.x + SCROLLBAR_MARGIN + ratio * travel,
                comp.y + comp.height - SCROLLBAR_DRAW_THICKNESS - SCROLLBAR_MARGIN,
                thumb_w,
                SCROLLBAR_DRAW_THICKNESS,
            ],
            sv.scrollbar_color,
            comp.clip_rect,
        );
        thumb.radius = [SCROLLBAR_DRAW_THICKNESS * 0.5; 4];
        quads.push(thumb);
    }
}

fn emit_dropdown_menus(
    quads: &mut Vec<UiQuadCmd>,
    surface: &mut UiSurface,
    open_dropdowns: &mut Vec<(UiComputedNode, UiDropdown, Option<AssetUid>)>,
    dpi_scale: f32,
) {
    for (comp, dd, font_uid) in open_dropdowns.drain(..) {
        let menu_rect = dd.menu_rect(&comp);
        let item_h = dd.item_height();
        quads.push(UiQuadCmd {
            rect: menu_rect,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
            fill_color: dd.menu_bg,
            border_color: [0.45, 0.50, 0.60, 0.9],
            border_width: [1.0; 4],
            radius: [4.0; 4],
            mode: UiQuadMode::SolidRect,
            texture: UiQuadTexture::None,
            clip_rect: None,
        });
        let line_h = (dd.font_size * 1.25).max(dd.font_size);
        for (i, option) in dd.options.iter().enumerate() {
            let item_y = menu_rect[1] + i as f32 * item_h;
            if dd.hovered_option == Some(i) || dd.selected == i {
                let col = if dd.hovered_option == Some(i) {
                    dd.highlight_color
                } else {
                    [
                        dd.highlight_color[0],
                        dd.highlight_color[1],
                        dd.highlight_color[2],
                        dd.highlight_color[3] * 0.45,
                    ]
                };
                quads.push(UiQuadCmd::solid(
                    [
                        menu_rect[0] + 2.0,
                        item_y + 1.0,
                        menu_rect[2] - 4.0,
                        item_h - 2.0,
                    ],
                    col,
                    None,
                ));
            }
            let text_y = item_y + ((item_h - line_h) * 0.5).max(0.0);
            let glyphs = surface.text().shape_and_rasterize(
                option,
                font_uid,
                dd.font_size,
                Some(line_h),
                dd.text_color,
                false,
                UiTextAlign::Left,
                (menu_rect[2] - 16.0).max(1.0),
                Some(item_h),
                dpi_scale,
            );
            emit_glyph_quads(quads, menu_rect[0] + 8.0, text_y, &glyphs, None);
        }
    }
}

fn emit_glyph_quads(
    quads: &mut Vec<UiQuadCmd>,
    origin_x: f32,
    origin_y: f32,
    glyphs: &[crate::ui::glyph_atlas::PositionedGlyph],
    clip_rect: Option<[f32; 4]>,
) {
    for g in glyphs {
        if g.width <= 0.0 || g.height <= 0.0 {
            continue;
        }
        quads.push(UiQuadCmd {
            rect: [origin_x + g.x, origin_y + g.y, g.width, g.height],
            uv_rect: [g.uv_min[0], g.uv_min[1], g.uv_max[0], g.uv_max[1]],
            fill_color: g.color,
            border_color: [0.0; 4],
            border_width: [0.0; 4],
            radius: [0.0; 4],
            mode: if g.is_color {
                UiQuadMode::GlyphColor
            } else {
                UiQuadMode::GlyphMask
            },
            texture: UiQuadTexture::GlyphPage(g.page),
            clip_rect,
        });
    }
}

/// Emits 1 quad for `Stretch` or up to 9 quads for `Sliced` (9-slice scaling preserving corners).
fn emit_image_quads(
    quads: &mut Vec<UiQuadCmd>,
    rect: [f32; 4],
    radius: [f32; 4],
    img: UiImage,
    tex_dims: Option<(f32, f32)>,
    clip_rect: Option<[f32; 4]>,
) {
    match img.scale_mode {
        UiImageScaleMode::Stretch => {
            quads.push(UiQuadCmd {
                rect,
                uv_rect: [0.0, 0.0, 1.0, 1.0],
                fill_color: img.tint,
                border_color: [0.0; 4],
                border_width: [0.0; 4],
                radius,
                mode: UiQuadMode::Textured,
                texture: UiQuadTexture::Asset(img.texture),
                clip_rect,
            });
        }
        UiImageScaleMode::Sliced {
            left,
            right,
            top,
            bottom,
        } => {
            let (tw, th) = tex_dims.unwrap_or((rect[2].max(1.0), rect[3].max(1.0)));
            let tw = tw.max(1.0);
            let th = th.max(1.0);
            let sl = left.max(0.0);
            let sr = right.max(0.0);
            let st = top.max(0.0);
            let sb = bottom.max(0.0);

            // Clamp rendered border widths so opposite corners never overlap on tiny targets.
            let h_scale = if sl + sr > rect[2] && (sl + sr) > 0.0 {
                rect[2] / (sl + sr)
            } else {
                1.0
            };
            let v_scale = if st + sb > rect[3] && (st + sb) > 0.0 {
                rect[3] / (st + sb)
            } else {
                1.0
            };
            let dl = sl * h_scale;
            let dr = sr * h_scale;
            let dt = st * v_scale;
            let db = sb * v_scale;

            let xs = [
                rect[0],
                rect[0] + dl,
                rect[0] + rect[2] - dr,
                rect[0] + rect[2],
            ];
            let ys = [
                rect[1],
                rect[1] + dt,
                rect[1] + rect[3] - db,
                rect[1] + rect[3],
            ];
            let us = [
                0.0,
                (sl / tw).clamp(0.0, 1.0),
                (1.0 - sr / tw).clamp(0.0, 1.0),
                1.0,
            ];
            let vs = [
                0.0,
                (st / th).clamp(0.0, 1.0),
                (1.0 - sb / th).clamp(0.0, 1.0),
                1.0,
            ];

            for row in 0..3 {
                let h = ys[row + 1] - ys[row];
                if h <= 0.01 {
                    continue;
                }
                for col in 0..3 {
                    let w = xs[col + 1] - xs[col];
                    if w <= 0.01 {
                        continue;
                    }
                    quads.push(UiQuadCmd {
                        rect: [xs[col], ys[row], w, h],
                        uv_rect: [us[col], vs[row], us[col + 1], vs[row + 1]],
                        fill_color: img.tint,
                        border_color: [0.0; 4],
                        border_width: [0.0; 4],
                        radius: [0.0; 4],
                        mode: UiQuadMode::Textured,
                        texture: UiQuadTexture::Asset(img.texture),
                        clip_rect,
                    });
                }
            }
        }
    }
}

fn resolve_pad(v: crate::fileloader::cooked::UiVal, basis: f32) -> f32 {
    match v {
        crate::fileloader::cooked::UiVal::Auto => 0.0,
        crate::fileloader::cooked::UiVal::Px(px) => px.max(0.0),
        crate::fileloader::cooked::UiVal::Percent(pct) => (basis * pct / 100.0).max(0.0),
    }
}

fn is_radio_selected(world: &EcsWorld, entity: Entity, group_name: &str, value: &str) -> bool {
    if let Some(idx) = world.get_resource::<UiIdIndex>()
        && let Some(group_e) = idx.lookup(
            world.get::<super::UiInstance>(entity).map(|i| i.0),
            group_name,
        )
        && let Some(group) = world.get::<UiRadioGroup>(group_e)
    {
        return group.selected == value;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, SamplerConfig, TextureAsset, TextureMip,
        UiImageDef, UiLayoutAsset, UiNodeDef, UiOverflowAxis, UiTextDef, UiVal, UiWidgetDef,
    };
    use crate::ui::{mount_ui_layout, update_ui_layout};

    #[test]
    fn extract_emits_9slice_quads_clip_rects_z_order_and_glyph_uploads() {
        let mut world = EcsWorld::new();
        let store = AssetStore::default();
        let tex_uid = AssetUid::deterministic("test", "/assets/textures/panel_9slice");
        store.upsert_texture(
            tex_uid,
            Arc::new(TextureAsset {
                width: 64,
                height: 64,
                layers: 1,
                dimension: CookedTextureDimension::D2,
                format: CookedPixelFormat::Rgba8UnormSrgb,
                sampler: SamplerConfig::default(),
                mips: vec![TextureMip {
                    width: 64,
                    height: 64,
                    data: vec![255; 64 * 64 * 4],
                }],
            }),
        );

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);

        let mut clip_box = UiNodeDef {
            id: "clip_box".into(),
            parent: Some("root".into()),
            ..Default::default()
        };
        clip_box.style.width = UiVal::Px(240.0);
        clip_box.style.height = UiVal::Px(120.0);
        clip_box.style.overflow_x = UiOverflowAxis::Clip;
        clip_box.style.overflow_y = UiOverflowAxis::Clip;

        let mut panel = UiNodeDef {
            id: "panel".into(),
            parent: Some("clip_box".into()),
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
                content: "Falx UI".into(),
                font: None,
                size: 18.0,
                line_height: None,
                color: [1.0; 4],
                align: UiTextAlign::Left,
                wrap: false,
            }),
            widget: Some(UiWidgetDef::ProgressBar {
                value: 0.5,
                fill_color: [0.2, 0.7, 0.9, 1.0],
                vertical: false,
            }),
            ..Default::default()
        };
        panel.style.width = UiVal::Px(200.0);
        panel.style.height = UiVal::Px(80.0);

        let page_uid = AssetUid::deterministic("test", "/assets/ui/extract_test");
        mount_ui_layout(
            &mut world,
            page_uid,
            &UiLayoutAsset {
                name: "Extract".into(),
                default_font: None,
                nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                    root, clip_box, panel,
                ]),
            },
        )
        .unwrap();
        update_ui_layout(&mut world, Some(&store), [800.0, 600.0], 1.0);

        // Release CPU pixel payload (simulating WebGPU upload-and-release) and verify 9-slice
        // still preserves exact corner UV ratios via retained texture dimensions.
        let tex_ver = store.texture_version(tex_uid).unwrap();
        store.release_texture_payload(tex_uid, tex_ver);
        assert!(store.get_texture_by_uid(tex_uid).is_none());

        let list = extract_ui_draw_list(&mut world, Some(&store));
        let textured: Vec<_> = list
            .quads
            .iter()
            .filter(|q| {
                q.mode == UiQuadMode::Textured && q.texture == UiQuadTexture::Asset(tex_uid)
            })
            .collect();
        assert_eq!(textured.len(), 9, "9-slice image must expand into 9 quads");
        // Verify corner UV preservation: top-left corner has 8px size and 8/64 = 0.125 UV.
        assert!((textured[0].rect[2] - 8.0).abs() < 0.01);
        assert!((textured[0].uv_rect[2] - 0.125).abs() < 0.001);
        // Verify center stretched region: width = 200 - 16 = 184, UV = [0.125..0.875].
        assert!((textured[4].rect[2] - 184.0).abs() < 0.01);
        assert!((textured[4].uv_rect[0] - 0.125).abs() < 0.001);
        assert!((textured[4].uv_rect[2] - 0.875).abs() < 0.001);
        // All children inherit clip_box scissor rect.
        assert_eq!(textured[0].clip_rect, Some([0.0, 0.0, 240.0, 120.0]));

        let glyphs: Vec<_> = list
            .quads
            .iter()
            .filter(|q| matches!(q.mode, UiQuadMode::GlyphMask | UiQuadMode::GlyphColor))
            .collect();
        assert!(!glyphs.is_empty(), "expected glyph quads for UiText");
        assert!(
            !list.atlas_uploads.is_empty(),
            "expected glyph atlas uploads on first extraction"
        );
    }

    #[test]
    fn scrollbar_flushes_below_modal_and_radio_indicator_aligns_left_of_label() {
        let mut world = EcsWorld::new();
        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);
        root.style.flex_direction = UiFlexDirection::Column;

        let mut radio = UiNodeDef {
            id: "radio_opt".into(),
            parent: Some("root".into()),
            text: Some(UiTextDef {
                content: "Normal".into(),
                font: None,
                size: 14.0,
                line_height: None,
                color: [1.0; 4],
                align: UiTextAlign::Left,
                wrap: false,
            }),
            widget: Some(UiWidgetDef::RadioButton {
                group: "grp".into(),
                value: "normal".into(),
                dot_color: [0.2, 0.6, 1.0, 1.0],
                disabled: false,
            }),
            ..Default::default()
        };
        radio.style.width = UiVal::Px(150.0);
        radio.style.height = UiVal::Px(30.0);

        let mut sv = UiNodeDef {
            id: "sv".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::ScrollView {
                scroll_x: false,
                scroll_y: true,
                show_scrollbar: true,
                scrollbar_color: [0.9, 0.8, 0.7, 1.0],
            }),
            ..Default::default()
        };
        sv.style.width = UiVal::Px(200.0);
        sv.style.height = UiVal::Px(50.0);
        sv.style.overflow_y = UiOverflowAxis::Scroll;

        let mut sv_child = UiNodeDef {
            id: "sv_child".into(),
            parent: Some("sv".into()),
            ..Default::default()
        };
        sv_child.style.width = UiVal::Px(180.0);
        sv_child.style.height = UiVal::Px(200.0);
        sv_child.style.flex_shrink = 0.0;

        let mut modal = UiNodeDef {
            id: "modal".into(),
            parent: Some("root".into()),
            global_z_index: Some(100),
            widget: Some(UiWidgetDef::Modal {
                open: true,
                close_on_backdrop: true,
                close_on_escape: true,
                scrim_color: [0.1, 0.2, 0.3, 0.75],
            }),
            ..Default::default()
        };
        modal.style.position_type = crate::fileloader::cooked::UiPositionType::Absolute;
        modal.style.width = UiVal::Percent(100.0);
        modal.style.height = UiVal::Percent(100.0);

        let page_uid = AssetUid::deterministic("test", "/assets/ui/zorder_test");
        mount_ui_layout(
            &mut world,
            page_uid,
            &UiLayoutAsset {
                name: "ZOrder".into(),
                default_font: None,
                nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                    root, radio, sv, sv_child, modal,
                ]),
            },
        )
        .unwrap();
        update_ui_layout(&mut world, None, [800.0, 600.0], 1.0);
        let list = extract_ui_draw_list(&mut world, None);

        // Radio indicator circle must be left-aligned (not centered over the 150px button).
        let radio_circle = list
            .quads
            .iter()
            .find(|q| {
                q.mode == UiQuadMode::SolidRect
                    && (q.rect[2] - q.rect[3]).abs() < 0.01
                    && q.radius[0] >= 7.0
            })
            .expect("radio circle quad present");
        assert!(
            radio_circle.rect[0] < 20.0,
            "radio indicator should be left-aligned, got x={}",
            radio_circle.rect[0]
        );

        // Scrollbar thumb must be emitted strictly before the open modal scrim.
        let scrollbar_idx = list
            .quads
            .iter()
            .position(|q| q.fill_color == [0.9, 0.8, 0.7, 1.0])
            .expect("scrollbar quad present");
        let scrim_idx = list
            .quads
            .iter()
            .position(|q| q.fill_color == [0.1, 0.2, 0.3, 0.75])
            .expect("modal scrim quad present");
        assert!(
            scrollbar_idx < scrim_idx,
            "scrollbar ({scrollbar_idx}) must draw beneath modal scrim ({scrim_idx})"
        );
    }
}
