//! Cross-platform 2D ECS-UI RenderGraph feature executing at `FeaturePoint::AfterOutput`
//! (after ToneMap / PostProcess, directly onto the final display output target).

use crate::foundation::Result;
use crate::render::draw_resources::DrawResources;
use crate::render::features::{
    PipelineCache, PipelineExecEnv, PipelineKey, RenderFeature, SceneTextures, ShaderIndex,
    ViewBuildContext,
};
use crate::render::graph::{
    AttachmentAccess, GpuUniform, RenderGraph, RgPassParams, SystemShaderContract,
};
use crate::render::resource::GpuResourceCache;
use crate::rhi::{gfx, gpu};
use crate::ui::{GlyphAtlasUpload, UiDrawList, UiPass, UiQuadCmd, UiQuadTexture};

const UI_QUAD_GPU_STRIDE: usize = 112; // 7 * 16 bytes (6x vec4<f32> + 1x vec4<u32>)

/// Strongly typed GPU uniform matching `engine/assets/shaders/system/ui.wesl::UiBatch`.
#[repr(C)]
#[derive(Clone, Copy, GpuUniform)]
pub struct UiBatchGpu {
    pub viewport: [f32; 2],
    pub base_quad: u32,
    pub _pad: u32,
}

#[derive(RgPassParams)]
struct UiOverlayParams {
    #[rg(uniform_pod = UiBatchGpu, name = "ui_batch")]
    ui_batch: gfx::Buffer,
    #[rg(external_storage_read, name = "quads")]
    quads: gfx::Buffer,
    #[rg(external_texture, name = "ui_tex")]
    ui_tex: gfx::TextureView,
    #[rg(sampler, name = "ui_sampler")]
    ui_sampler: gfx::Sampler,
}

pub const fn contract() -> SystemShaderContract {
    SystemShaderContract {
        role: "ui_2d",
        collect_bindings: UiOverlayParams::collect_schema,
        keywords: &["OUTPUT_SRGB"],
    }
}

struct GlyphGpuPage {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    texture: gfx::Texture,
    view: gfx::TextureView,
}

/// GPU-side cache owned by `PbrRenderer` holding resident glyph atlas page textures and
/// the dynamic storage buffer for per-frame 2D `UiQuad` instances.
#[derive(Default)]
pub struct UiRenderCache {
    glyph_pages: Vec<GlyphGpuPage>,
    synced_atlas_id: u32,
    synced_atlas_generation: u64,
    quad_buffer: Option<(gfx::Buffer, u64)>,
}

impl UiRenderCache {
    pub fn clear(&mut self) {
        self.glyph_pages.clear();
        self.synced_atlas_id = 0;
        self.synced_atlas_generation = 0;
        self.quad_buffer = None;
    }

    fn sync_glyph_atlas(&mut self, device: &dyn gpu::Device, draw_list: &UiDrawList) -> Result<()> {
        if self.synced_atlas_id != draw_list.atlas_id {
            self.glyph_pages.clear();
            self.synced_atlas_generation = 0;
            self.synced_atlas_id = draw_list.atlas_id;
        }
        // Each glyph upload advances the generation once. A skipped frame can drain
        // deltas before the GPU sees them, so recover from the current page snapshot.
        let missing = draw_list
            .atlas_generation
            .saturating_sub(self.synced_atlas_generation);
        let needs_full = missing > draw_list.atlas_uploads.len() as u64
            || self.synced_atlas_generation == 0
            || self.synced_atlas_generation > draw_list.atlas_generation
            || (self.glyph_pages.is_empty() && !draw_list.atlas_full_pages.is_empty());

        let uploads: &[GlyphAtlasUpload] = if needs_full && !draw_list.atlas_full_pages.is_empty() {
            &draw_list.atlas_full_pages
        } else if self.synced_atlas_generation != draw_list.atlas_generation {
            &draw_list.atlas_uploads
        } else {
            return Ok(());
        };

        if uploads.is_empty() {
            self.synced_atlas_generation = draw_list.atlas_generation;
            return Ok(());
        }

        let mut dirty_pages = Vec::new();
        for u in uploads {
            let idx = u.page as usize;
            while self.glyph_pages.len() <= idx {
                let w = u.page_width.max(1);
                let h = u.page_height.max(1);
                let tex = device.labeled_texture(
                    "UiGlyphAtlas",
                    gpu::TextureDesc {
                        size: [w, h, 1],
                        dimension: gfx::Dimension::D2,
                        format: gfx::Format::Rgba8,
                        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
                        mip_levels: 1,
                        samples: 1,
                    },
                )?;
                let view = device.view(&tex)?;
                self.glyph_pages.push(GlyphGpuPage {
                    width: w,
                    height: h,
                    pixels: vec![0; (w * h * 4) as usize],
                    texture: tex,
                    view,
                });
            }
            let page = &mut self.glyph_pages[idx];
            if page.width != u.page_width || page.height != u.page_height {
                let w = u.page_width.max(1);
                let h = u.page_height.max(1);
                let tex = device.labeled_texture(
                    "UiGlyphAtlas",
                    gpu::TextureDesc {
                        size: [w, h, 1],
                        dimension: gfx::Dimension::D2,
                        format: gfx::Format::Rgba8,
                        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
                        mip_levels: 1,
                        samples: 1,
                    },
                )?;
                let view = device.view(&tex)?;
                page.width = w;
                page.height = h;
                page.pixels = vec![0; (w * h * 4) as usize];
                page.texture = tex;
                page.view = view;
            }
            blit_upload(page, u);
            if !dirty_pages.contains(&idx) {
                dirty_pages.push(idx);
            }
        }

        for idx in dirty_pages {
            let page = &self.glyph_pages[idx];
            device.upload_texture(&page.texture, &page.pixels)?;
        }
        self.synced_atlas_generation = draw_list.atlas_generation;
        Ok(())
    }

    fn upload_quads(
        &mut self,
        device: &dyn gpu::Device,
        quads: &[UiQuadCmd],
    ) -> Result<gfx::Buffer> {
        let byte_len = (quads.len().max(1) * UI_QUAD_GPU_STRIDE) as u64;
        let need_alloc = self
            .quad_buffer
            .as_ref()
            .is_none_or(|(_, cap)| *cap < byte_len);
        if need_alloc {
            let cap = byte_len.next_power_of_two().max(4096);
            let buf = device.labeled_buffer(
                "UiQuadStorage",
                cap,
                gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_DST,
            )?;
            self.quad_buffer = Some((buf, cap));
        }
        let mut raw = Vec::with_capacity(quads.len() * UI_QUAD_GPU_STRIDE);
        for q in quads {
            pack_ui_quad(q, &mut raw);
        }
        let (buf, _) = self.quad_buffer.as_ref().expect("quad buffer allocated");
        if !raw.is_empty() {
            device.upload_buffer(buf, 0, &raw)?;
        }
        Ok(buf.clone())
    }

    fn glyph_view(&self, page: u32) -> Option<&gfx::TextureView> {
        self.glyph_pages.get(page as usize).map(|p| &p.view)
    }
}

fn blit_upload(page: &mut GlyphGpuPage, u: &GlyphAtlasUpload) {
    if u.x + u.width > page.width || u.y + u.height > page.height {
        return;
    }
    let expected = (u.width * u.height * 4) as usize;
    if u.rgba.len() != expected {
        return;
    }
    if u.x == 0 && u.y == 0 && u.width == page.width && u.height == page.height {
        page.pixels.copy_from_slice(&u.rgba);
        return;
    }
    let row_bytes = (u.width * 4) as usize;
    for row in 0..u.height {
        let src = (row * u.width * 4) as usize;
        let dst = (((u.y + row) * page.width + u.x) * 4) as usize;
        page.pixels[dst..dst + row_bytes].copy_from_slice(&u.rgba[src..src + row_bytes]);
    }
}

#[test]
fn glyph_atlas_recovers_when_the_first_frame_of_a_new_label_was_skipped() {
    use crate::render::graph::tests::FakeDevice;
    use crate::ui::TextShaperAndAtlas;

    let device = FakeDevice::default_wgpu_like();
    let mut cache = UiRenderCache::default();
    let mut text = TextShaperAndAtlas::new(256);
    let mut frame = |label: &str| {
        text.shape_and_rasterize(
            label,
            None,
            16.0,
            None,
            [1.0; 4],
            false,
            Default::default(),
            120.0,
            None,
            1.0,
        );
        UiDrawList {
            atlas_id: text.atlas_id(),
            atlas_generation: text.atlas_generation(),
            atlas_uploads: text.drain_uploads(),
            atlas_full_pages: text.full_page_uploads(),
            ..Default::default()
        }
    };
    cache.sync_glyph_atlas(&device, &frame("01")).unwrap();
    let skipped = frame("02");
    assert!(!skipped.atlas_uploads.is_empty());
    let next = frame("02");
    assert!(next.atlas_uploads.is_empty());
    cache.sync_glyph_atlas(&device, &next).unwrap();
    assert!(cache.glyph_pages[0].pixels == next.atlas_full_pages[0].rgba);
}

#[test]
fn preview_and_play_atlases_with_equal_generations_do_not_share_glyphs() {
    use crate::render::graph::tests::FakeDevice;
    use crate::ui::TextShaperAndAtlas;
    let device = FakeDevice::default_wgpu_like();
    let mut cache = UiRenderCache::default();
    let frame = |size| {
        let mut text = TextShaperAndAtlas::new(128);
        text.shape_and_rasterize(
            "Play",
            None,
            size,
            None,
            [1.0; 4],
            false,
            Default::default(),
            120.,
            None,
            1.,
        );
        UiDrawList {
            atlas_id: text.atlas_id(),
            atlas_generation: text.atlas_generation(),
            atlas_full_pages: text.full_page_uploads(),
            ..Default::default()
        }
    };
    let preview = frame(12.);
    let play = frame(20.);
    assert_eq!(preview.atlas_generation, play.atlas_generation);
    assert_ne!(preview.atlas_id, play.atlas_id);
    assert!(preview.atlas_full_pages[0].rgba != play.atlas_full_pages[0].rgba);
    for draw in [&preview, &play, &preview] {
        cache.sync_glyph_atlas(&device, draw).unwrap();
        assert!(cache.glyph_pages[0].pixels == draw.atlas_full_pages[0].rgba);
    }
}

fn pack_ui_quad(q: &UiQuadCmd, out: &mut Vec<u8>) {
    for v in q
        .rect
        .into_iter()
        .chain(q.uv_rect)
        .chain(q.fill_color)
        .chain(q.border_color)
        .chain(q.border_width)
        .chain(q.radius)
    {
        out.extend_from_slice(&v.to_le_bytes());
    }
    let flags: [u32; 4] = [q.mode as u32, 0, 0, 0];
    for f in flags {
        out.extend_from_slice(&f.to_le_bytes());
    }
}

#[derive(Clone)]
pub struct UiBatchDraw {
    pub batch_ubo: gfx::Buffer,
    pub quad_buf: gfx::Buffer,
    pub tex_view: gfx::TextureView,
    pub sampler: gfx::Sampler,
    pub scissor: [u32; 4],
    pub quad_count: u32,
}

#[derive(Clone)]
pub struct UiPreparedView {
    pub pipeline_key: PipelineKey,
    pub viewport: [u32; 4],
    pub batches: Vec<UiBatchDraw>,
}

/// Prepares GPU glyph atlas uploads, quad storage buffer, and per-(scissor, texture) batches
/// for one view's `UiPass`. Returns `Ok(None)` when no UI quads need drawing or the active
/// `ShaderLibrary` does not include the built-in `ui_2d` shader.
#[allow(clippy::too_many_arguments)]
pub(crate) fn prepare_view_ui(
    device: &dyn gpu::Device,
    shader_index: &ShaderIndex,
    pipelines: &PipelineCache,
    cache: &mut GpuResourceCache,
    ui_cache: &mut UiRenderCache,
    resources: &mut DrawResources,
    ui_pass: &UiPass,
    target_size: [u32; 2],
    output_format: gfx::Format,
) -> Result<Option<UiPreparedView>> {
    if ui_pass.draw_list.is_empty() || target_size[0] == 0 || target_size[1] == 0 {
        return Ok(None);
    }
    let Some(pipeline_key) = shader_index.ui_2d(output_format) else {
        return Ok(None);
    };
    if !pipelines.contains_key(&pipeline_key) {
        return Ok(None);
    }

    ui_cache.sync_glyph_atlas(device, &ui_pass.draw_list)?;
    let quad_buf = ui_cache.upload_quads(device, &ui_pass.draw_list.quads)?;

    let vp_w = ui_pass.draw_list.viewport_size[0].max(1.0);
    let vp_h = ui_pass.draw_list.viewport_size[1].max(1.0);
    let scale_x = target_size[0] as f32 / vp_w;
    let scale_y = target_size[1] as f32 / vp_h;
    let full_scissor = [0, 0, target_size[0], target_size[1]];

    // Group consecutive quads sharing the same physical scissor rect and texture source.
    let mut batches: Vec<UiBatchDraw> = Vec::new();
    let quads = &ui_pass.draw_list.quads;
    let mut i = 0usize;
    while i < quads.len() {
        let scissor = compute_physical_scissor(quads[i].clip_rect, scale_x, scale_y, target_size);
        let tex_key = quads[i].texture;
        let start = i;
        i += 1;
        while i < quads.len() {
            let next_sc =
                compute_physical_scissor(quads[i].clip_rect, scale_x, scale_y, target_size);
            if next_sc == scissor && quads[i].texture == tex_key {
                i += 1;
            } else {
                break;
            }
        }
        let Some(scissor) = scissor else {
            continue;
        };

        let batch_ubo = resources.uniform_pod(
            device,
            &UiBatchGpu {
                viewport: [vp_w, vp_h],
                base_quad: start as u32,
                _pad: 0,
            },
        )?;

        // Resolve texture view & sampler for this batch.
        let (tex_view, sampler) = match tex_key {
            UiQuadTexture::None => {
                let fb = cache.fallbacks();
                (fb.white_view.clone(), fb.clamp_sampler.clone())
            }
            UiQuadTexture::GlyphPage(page) => {
                let fb = cache.fallbacks();
                let view = ui_cache
                    .glyph_view(page)
                    .cloned()
                    .unwrap_or_else(|| fb.white_view.clone());
                (view, fb.clamp_sampler.clone())
            }
            UiQuadTexture::Asset(uid) => {
                // A first image can still be streaming. Keep the background and
                // other controls visible instead of covering them with a white quad.
                // Extraction retains a previous binding on replacement.
                let Some(gpu_tex) = cache.texture_by_uid(device, &ui_pass.assets, uid)? else {
                    continue;
                };
                (gpu_tex.view.clone(), gpu_tex.sampler.clone())
            }
        };

        batches.push(UiBatchDraw {
            batch_ubo,
            quad_buf: quad_buf.clone(),
            tex_view,
            sampler,
            scissor,
            quad_count: (i - start) as u32,
        });
    }

    if batches.is_empty() {
        return Ok(None);
    }
    Ok(Some(UiPreparedView {
        pipeline_key,
        viewport: full_scissor,
        batches,
    }))
}

fn compute_physical_scissor(
    clip_rect: Option<[f32; 4]>,
    scale_x: f32,
    scale_y: f32,
    target_size: [u32; 2],
) -> Option<[u32; 4]> {
    let Some([x, y, w, h]) = clip_rect else {
        return Some([0, 0, target_size[0], target_size[1]]);
    };
    let x0 = (x * scale_x).floor().max(0.0) as u32;
    let y0 = (y * scale_y).floor().max(0.0) as u32;
    let x1 = ((x + w) * scale_x).ceil().clamp(0.0, target_size[0] as f32) as u32;
    let y1 = ((y + h) * scale_y).ceil().clamp(0.0, target_size[1] as f32) as u32;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some([x0, y0, x1 - x0, y1 - y0])
}

/// Built-in RenderGraph feature compositing 2D ECS-UI quads directly over the post-tonemapped
/// display target at `FeaturePoint::AfterOutput`. Adds zero passes when no UI is mounted.
pub struct UiRenderFeature;

impl RenderFeature for UiRenderFeature {
    fn name(&self) -> &'static str {
        "UiRenderFeature"
    }

    fn add_passes<'g, 'e, 'v>(
        &self,
        graph: &mut RenderGraph<'g, PipelineExecEnv<'e>>,
        view: &mut ViewBuildContext<'v>,
    ) -> Result<()> {
        let Some(prepared) = view.prepared.ui.take() else {
            return Ok(());
        };
        let scene = graph.blackboard().require::<SceneTextures>()?.clone();
        let mut pass = graph.add_raster_pass("UiOverlay");
        let pipe_key = prepared.pipeline_key;
        let viewport = prepared.viewport;
        let mut bound_batches = Vec::with_capacity(prepared.batches.len());
        for batch in prepared.batches {
            let bound = pass.bind_params(UiOverlayParams {
                ui_batch: batch.batch_ubo,
                quads: batch.quad_buf,
                ui_tex: batch.tex_view,
                ui_sampler: batch.sampler,
            })?;
            bound_batches.push((bound, batch.scissor, batch.quad_count));
        }
        pass.use_color_target(0, scene.output, AttachmentAccess::ReadModifyWrite);
        pass.execute(move |ctx| {
            let mut resolved_groups = Vec::with_capacity(bound_batches.len());
            for (bound, _, _) in &bound_batches {
                let bg = ctx.build_params_bind_group_with::<UiOverlayParams, _>(bound, |env| {
                    env.pipelines[&pipe_key].group0()
                })?;
                resolved_groups.push(bg);
            }
            let (rp, env) = ctx.split_raster_and_env()?;
            let pipe = &env.pipelines[&pipe_key];
            rp.set_viewport(viewport);
            rp.set_pipeline(&pipe.raw);
            for ((_, scissor, quad_count), bg) in bound_batches.iter().zip(resolved_groups.iter()) {
                rp.set_scissor(*scissor);
                rp.set_bind_group(0, bg);
                rp.draw(0..6, 0..*quad_count);
            }
            Ok(())
        });
        Ok(())
    }
}
