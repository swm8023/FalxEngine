//! `cosmic-text` multilingual shaping, explicit font byte registration (zero OS font scan),
//! and shelf-packed RGBA8 dynamic glyph atlas with incremental GPU upload chunks.

use crate::fileloader::cooked::UiTextAlign;
use crate::fileloader::uid::AssetUid;
use crate::scene::assets::AssetStore;
use cosmic_text::{
    Align, Attrs, Buffer, CacheKey, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent,
    Wrap, fontdb,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Embedded compact SIL OFL 1.1 fallback sans-serif font (Inter Regular) so UI text renders
/// reliably across WebGPU, DX12, PC Vulkan, and Android without scanning host OS fonts.
pub const FALLBACK_FONT_BYTES: &[u8] = include_bytes!("fallback_font.ttf");

/// Default width and height (in texels) of each RGBA8 glyph atlas page.
pub const GLYPH_ATLAS_PAGE_SIZE: u32 = 1024;
const GLYPH_PADDING: u32 = 1;

/// Incremental RGBA8 texture sub-region upload produced when new glyphs are rasterized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphAtlasUpload {
    pub page: u32,
    pub page_width: u32,
    pub page_height: u32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Cached glyph placement and UV rectangle inside a glyph atlas page.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlyphEntry {
    pub page: u32,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub width: u32,
    pub height: u32,
    pub left: i32,
    pub top: i32,
    pub is_color: bool,
}

/// Shaped and positioned glyph ready to emit into `UiDrawList` (logical pixel coordinates
/// relative to the text box origin).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PositionedGlyph {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
    pub page: u32,
    pub color: [f32; 4],
    pub is_color: bool,
}

#[derive(Clone, Debug)]
struct ShelfRow {
    y: u32,
    height: u32,
    cursor_x: u32,
}

#[derive(Clone, Debug)]
struct AtlasPage {
    width: u32,
    height: u32,
    shelves: Vec<ShelfRow>,
    next_y: u32,
    pixels: Vec<u8>,
}

impl AtlasPage {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            shelves: Vec::new(),
            next_y: GLYPH_PADDING,
            pixels: vec![0; (width * height * 4) as usize],
        }
    }

    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let padded_w = w + GLYPH_PADDING;
        let padded_h = h + GLYPH_PADDING;
        if padded_w > self.width || padded_h > self.height {
            return None;
        }
        // Fit into an existing shelf with matching height tolerance first.
        for shelf in &mut self.shelves {
            if h <= shelf.height
                && shelf.height <= h.saturating_mul(2).max(16)
                && shelf.cursor_x + padded_w <= self.width
            {
                let x = shelf.cursor_x;
                shelf.cursor_x += padded_w;
                return Some((x, shelf.y));
            }
        }
        // Open a new shelf.
        if self.next_y + padded_h <= self.height {
            let y = self.next_y;
            self.next_y += padded_h;
            self.shelves.push(ShelfRow {
                y,
                height: h,
                cursor_x: GLYPH_PADDING + padded_w,
            });
            return Some((GLYPH_PADDING, y));
        }
        None
    }

    fn blit_rgba(&mut self, x: u32, y: u32, w: u32, h: u32, rgba: &[u8]) {
        for row in 0..h {
            let src_start = (row * w * 4) as usize;
            let dst_start = (((y + row) * self.width + x) * 4) as usize;
            let byte_len = (w * 4) as usize;
            self.pixels[dst_start..dst_start + byte_len]
                .copy_from_slice(&rgba[src_start..src_start + byte_len]);
        }
    }
}

/// Owns `cosmic-text`'s `FontSystem`, `SwashCache`, registered project fonts, and the CPU-side
/// shelf-packed glyph atlas. Never scans host OS font directories.
pub struct TextShaperAndAtlas {
    font_system: FontSystem,
    swash_cache: SwashCache,
    fallback_family: String,
    loaded_fonts: HashMap<AssetUid, (u64, String)>,
    pages: Vec<AtlasPage>,
    page_size: u32,
    glyph_cache: HashMap<CacheKey, Option<GlyphEntry>>,
    pending_uploads: Vec<GlyphAtlasUpload>,
    // A renderer can alternate between independently packed editor, preview
    // and Play atlases even when they contain the same number of glyphs.
    atlas_id: u32,
    atlas_generation: u64,
}

impl Default for TextShaperAndAtlas {
    fn default() -> Self {
        Self::new(GLYPH_ATLAS_PAGE_SIZE)
    }
}

impl TextShaperAndAtlas {
    pub fn new(page_size: u32) -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT_ATLAS: AtomicU32 = AtomicU32::new(1);
        let mut font_system = FontSystem::new_with_fonts(std::iter::once(fontdb::Source::Binary(
            Arc::new(FALLBACK_FONT_BYTES),
        )));
        let fallback_family = font_system
            .db()
            .faces()
            .next()
            .and_then(|f| f.families.first())
            .map(|(name, _)| name.clone())
            .unwrap_or_else(|| "Inter".to_owned());
        font_system.db_mut().set_sans_serif_family(&fallback_family);
        font_system.db_mut().set_serif_family(&fallback_family);
        font_system.db_mut().set_monospace_family(&fallback_family);

        Self {
            font_system,
            swash_cache: SwashCache::new(),
            fallback_family,
            loaded_fonts: HashMap::new(),
            pages: vec![AtlasPage::new(page_size, page_size)],
            page_size,
            glyph_cache: HashMap::new(),
            pending_uploads: Vec::new(),
            atlas_id: NEXT_ATLAS.fetch_add(1, Ordering::Relaxed),
            atlas_generation: 1,
        }
    }

    pub fn fallback_family(&self) -> &str {
        &self.fallback_family
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn page_size(&self) -> u32 {
        self.page_size
    }

    pub fn atlas_id(&self) -> u32 {
        self.atlas_id
    }

    pub fn atlas_generation(&self) -> u64 {
        self.atlas_generation
    }

    pub fn cached_glyph_count(&self) -> usize {
        self.glyph_cache.values().filter(|v| v.is_some()).count()
    }

    /// Registers raw `.ttf`/`.otf` bytes for `uid` explicitly without touching host OS fonts.
    pub fn register_font_bytes(
        &mut self,
        uid: AssetUid,
        version: u64,
        bytes: &[u8],
    ) -> Option<String> {
        if let Some((prev_ver, family)) = self.loaded_fonts.get(&uid)
            && *prev_ver == version
        {
            return Some(family.clone());
        }
        let before: HashSet<fontdb::ID> = self.font_system.db().faces().map(|f| f.id).collect();
        self.font_system.db_mut().load_font_data(bytes.to_vec());
        let added_family = self
            .font_system
            .db()
            .faces()
            .find(|f| !before.contains(&f.id))
            .and_then(|f| f.families.first())
            .map(|(name, _)| name.clone());
        if let Some(family) = added_family {
            self.loaded_fonts.insert(uid, (version, family.clone()));
            Some(family)
        } else {
            None
        }
    }

    /// Ensures every font UID present in `store` is registered inside `FontSystem`.
    pub fn sync_fonts_from_store(
        &mut self,
        store: &AssetStore,
        font_uids: impl IntoIterator<Item = AssetUid>,
    ) {
        for uid in font_uids {
            if let Some((version, font_asset)) = store.get_font_by_uid(uid) {
                let needs_load = self
                    .loaded_fonts
                    .get(&uid)
                    .is_none_or(|(prev_ver, _)| *prev_ver != version);
                if needs_load {
                    let _ = self.register_font_bytes(uid, version, &font_asset.bytes);
                }
            }
        }
    }

    /// Measures logical `(width, height)` required to display `text` within optional `max_width`.
    #[allow(clippy::too_many_arguments)]
    pub fn measure_text(
        &mut self,
        text: &str,
        font: Option<AssetUid>,
        size: f32,
        line_height: Option<f32>,
        wrap: bool,
        align: UiTextAlign,
        max_width: Option<f32>,
        dpi_scale: f32,
    ) -> (f32, f32) {
        let dpi = dpi_scale.clamp(0.5, 4.0);
        let logical_size = size.max(1.0);
        let logical_lh = line_height.unwrap_or(logical_size * 1.3).max(logical_size);
        if text.is_empty() {
            return (0.0, logical_lh);
        }

        let metrics = Metrics::new(logical_size * dpi, logical_lh * dpi);
        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_wrap(if wrap { Wrap::WordOrGlyph } else { Wrap::None });
        buffer.set_size(max_width.map(|w| (w * dpi).max(1.0)), None);
        let family_name = font
            .and_then(|uid| self.loaded_fonts.get(&uid))
            .map(|(_, name)| name.as_str());
        let attrs = match family_name {
            Some(name) => Attrs::new().family(Family::Name(name)),
            None => Attrs::new().family(Family::SansSerif),
        };
        let cosmic_align = match align {
            UiTextAlign::Left => Some(Align::Left),
            UiTextAlign::Center => Some(Align::Center),
            UiTextAlign::Right => Some(Align::Right),
        };
        buffer.set_text(text, &attrs, Shaping::Advanced, cosmic_align);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut max_w: f32 = 0.0;
        let mut total_h: f32 = 0.0;
        for run in buffer.layout_runs() {
            max_w = max_w.max(run.line_w);
            total_h = total_h.max(run.line_top + run.line_height);
        }
        let w = (max_w / dpi).ceil();
        let h = (total_h / dpi).max(logical_lh).ceil();
        (w, h)
    }

    /// Shapes `text` inside `box_width` x `box_height`, rasterizes any uncached glyphs into the
    /// shelf atlas, queues `GlyphAtlasUpload` delta chunks, and returns logical glyph quads.
    #[allow(clippy::too_many_arguments)]
    pub fn shape_and_rasterize(
        &mut self,
        text: &str,
        font: Option<AssetUid>,
        size: f32,
        line_height: Option<f32>,
        color: [f32; 4],
        wrap: bool,
        align: UiTextAlign,
        box_width: f32,
        box_height: Option<f32>,
        dpi_scale: f32,
    ) -> Vec<PositionedGlyph> {
        if text.is_empty() {
            return Vec::new();
        }
        let dpi = dpi_scale.clamp(0.5, 4.0);
        let logical_size = size.max(1.0);
        let logical_lh = line_height.unwrap_or(logical_size * 1.3).max(logical_size);
        let metrics = Metrics::new(logical_size * dpi, logical_lh * dpi);

        let mut buffer = Buffer::new(&mut self.font_system, metrics);
        buffer.set_wrap(if wrap { Wrap::WordOrGlyph } else { Wrap::None });
        let phys_w = (box_width * dpi).max(1.0);
        let phys_h = box_height.map(|h| (h * dpi).max(1.0));
        buffer.set_size(Some(phys_w), phys_h);

        let family_name = font
            .and_then(|uid| self.loaded_fonts.get(&uid))
            .map(|(_, name)| name.as_str());
        let attrs = match family_name {
            Some(name) => Attrs::new().family(Family::Name(name)),
            None => Attrs::new().family(Family::SansSerif),
        };
        let cosmic_align = match align {
            UiTextAlign::Left => Some(Align::Left),
            UiTextAlign::Center => Some(Align::Center),
            UiTextAlign::Right => Some(Align::Right),
        };
        buffer.set_text(text, &attrs, Shaping::Advanced, cosmic_align);
        buffer.shape_until_scroll(&mut self.font_system, false);

        let mut out = Vec::new();
        for run in buffer.layout_runs() {
            let line_y = run.line_y.round();
            for glyph in run.glyphs.iter() {
                let physical = glyph.physical((0.0, 0.0), 1.0);
                if let Some(entry) = self.ensure_glyph(physical.cache_key) {
                    let gx = (physical.x + entry.left) as f32 / dpi;
                    let gy = (line_y + physical.y as f32 - entry.top as f32) / dpi;
                    let gw = entry.width as f32 / dpi;
                    let gh = entry.height as f32 / dpi;
                    out.push(PositionedGlyph {
                        x: gx,
                        y: gy,
                        width: gw,
                        height: gh,
                        uv_min: entry.uv_min,
                        uv_max: entry.uv_max,
                        page: entry.page,
                        color: if entry.is_color { [1.0; 4] } else { color },
                        is_color: entry.is_color,
                    });
                }
            }
        }
        out
    }

    fn ensure_glyph(&mut self, key: CacheKey) -> Option<GlyphEntry> {
        if let Some(cached) = self.glyph_cache.get(&key) {
            return *cached;
        }
        let image = self
            .swash_cache
            .get_image_uncached(&mut self.font_system, key);
        let Some(image) = image else {
            self.glyph_cache.insert(key, None);
            return None;
        };
        let w = image.placement.width;
        let h = image.placement.height;
        if w == 0 || h == 0 {
            self.glyph_cache.insert(key, None);
            return None;
        }

        let (rgba, is_color) = match image.content {
            SwashContent::Mask => {
                let mut buf = Vec::with_capacity((w * h * 4) as usize);
                for &alpha in &image.data {
                    buf.extend_from_slice(&[255, 255, 255, alpha]);
                }
                (buf, false)
            }
            SwashContent::Color => (image.data, true),
            SwashContent::SubpixelMask => {
                let mut buf = Vec::with_capacity((w * h * 4) as usize);
                for rgb in image.data.as_chunks::<3>().0 {
                    let a = ((u16::from(rgb[0]) + u16::from(rgb[1]) + u16::from(rgb[2])) / 3) as u8;
                    buf.extend_from_slice(&[255, 255, 255, a]);
                }
                (buf, false)
            }
        };

        let (page_idx, px, py) = self.allocate_slot(w, h)?;
        let page = &mut self.pages[page_idx];
        page.blit_rgba(px, py, w, h, &rgba);
        let pw = page.width;
        let ph = page.height;

        self.pending_uploads.push(GlyphAtlasUpload {
            page: page_idx as u32,
            page_width: pw,
            page_height: ph,
            x: px,
            y: py,
            width: w,
            height: h,
            rgba,
        });
        self.atlas_generation = self.atlas_generation.wrapping_add(1).max(1);

        let entry = GlyphEntry {
            page: page_idx as u32,
            uv_min: [px as f32 / pw as f32, py as f32 / ph as f32],
            uv_max: [(px + w) as f32 / pw as f32, (py + h) as f32 / ph as f32],
            width: w,
            height: h,
            left: image.placement.left,
            top: image.placement.top,
            is_color,
        };
        self.glyph_cache.insert(key, Some(entry));
        Some(entry)
    }

    fn allocate_slot(&mut self, w: u32, h: u32) -> Option<(usize, u32, u32)> {
        for (idx, page) in self.pages.iter_mut().enumerate() {
            if let Some((x, y)) = page.alloc(w, h) {
                return Some((idx, x, y));
            }
        }
        let new_size = self
            .page_size
            .max(w.next_power_of_two())
            .max(h.next_power_of_two())
            .max(256);
        let mut page = AtlasPage::new(new_size, new_size);
        let (x, y) = page.alloc(w, h)?;
        let idx = self.pages.len();
        self.pages.push(page);
        Some((idx, x, y))
    }

    /// Drains newly rasterized sub-region uploads accumulated since the last extraction.
    pub fn drain_uploads(&mut self) -> Vec<GlyphAtlasUpload> {
        std::mem::take(&mut self.pending_uploads)
    }

    /// Produces full-page RGBA8 uploads for initializing a newly created GPU `UiRenderCache`.
    pub fn full_page_uploads(&self) -> Vec<GlyphAtlasUpload> {
        self.pages
            .iter()
            .enumerate()
            .map(|(idx, page)| GlyphAtlasUpload {
                page: idx as u32,
                page_width: page.width,
                page_height: page.height,
                x: 0,
                y: 0,
                width: page.width,
                height: page.height,
                rgba: page.pixels.clone(),
            })
            .collect()
    }
}
