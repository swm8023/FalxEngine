use crate::foundation::{Result, ensure};
use crate::render::pbr::PbrShaders;
use crate::render::shader::{PipelineCache, ShaderIndex, SystemPipelineState};
use crate::rhi::{gfx, gpu};

fn create_texture_2d(
    device: &dyn gpu::Device,
    size: [u32; 2],
    format: gfx::Format,
    usage: gpu::TextureUsage,
) -> Result<gfx::Texture> {
    device.texture(gpu::TextureDesc {
        size: [size[0], size[1], 1],
        dimension: gfx::Dimension::D2,
        format,
        usage,
        mip_levels: 1,
        samples: 1,
    })
}

fn create_texture_3d(
    device: &dyn gpu::Device,
    extent: [u32; 3],
    format: gfx::Format,
) -> Result<gfx::Texture> {
    device.texture(gpu::TextureDesc {
        size: extent,
        dimension: gfx::Dimension::D3,
        format,
        usage: gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST,
        mip_levels: 1,
        samples: 1,
    })
}

async fn run_texture_check_passes(
    device: &dyn gpu::Device,
    pipeline: &gfx::GraphicsPipeline,
    layout: &gpu::BindGroupLayout,
) -> Result<()> {
    use gfx::Format;
    let sampled_usage = gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_DST;
    let target_usage =
        gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::SAMPLED | gpu::TextureUsage::COPY_SRC;

    let image = create_texture_2d(device, [1, 1], Format::Rgba8, sampled_usage)?;
    let volume = create_texture_3d(device, [1, 1, 2], Format::Rgba8)?;
    device.upload_texture(&image, &[255, 0, 0, 255])?;
    device.upload_texture(&volume, &[0, 255, 0, 255, 0, 0, 255, 255])?;
    let image_view = device.view(&image)?;
    let volume_view = device.view(&volume)?;
    let sampler = device.sampler()?;
    let bindings = device.bind_group(
        layout,
        &[
            gpu::BindingEntry {
                binding: 0,
                resource: gpu::Binding::Texture(&image_view),
            },
            gpu::BindingEntry {
                binding: 1,
                resource: gpu::Binding::Texture(&volume_view),
            },
            gpu::BindingEntry {
                binding: 2,
                resource: gpu::Binding::Sampler(&sampler),
            },
        ],
    )?;
    let intermediate = create_texture_2d(device, [2, 1], Format::Rgba8, target_usage)?;
    let intermediate_view = device.view(&intermediate)?;
    let target = create_texture_2d(device, [2, 1], Format::Rgba8, target_usage)?;
    let target_view = device.view(&target)?;
    let sample_intermediate = device.bind_group(
        layout,
        &[
            gpu::BindingEntry {
                binding: 0,
                resource: gpu::Binding::Texture(&intermediate_view),
            },
            gpu::BindingEntry {
                binding: 1,
                resource: gpu::Binding::Texture(&volume_view),
            },
            gpu::BindingEntry {
                binding: 2,
                resource: gpu::Binding::Sampler(&sampler),
            },
        ],
    )?;
    let mut encoder = device.encoder();
    {
        let mut pass = encoder.render_pass(gpu::RenderPassDesc {
            label: "2D/3D texture check",
            colors: &[gpu::ColorAttachment {
                view: &intermediate_view,
                resolve: None,
                load: gpu::LoadOp::Clear([0., 0., 0., 1.]),
                store: gpu::StoreOp::Store,
            }],
            depth: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bindings);
        pass.set_scissor([0, 0, 1, 1]);
        pass.draw(0..3, 0..1);
        pass.set_scissor([1, 0, 1, 1]);
        pass.draw(0..3, 0..1);
    }
    {
        let mut pass = encoder.render_pass(gpu::RenderPassDesc {
            label: "Sample the preceding pass",
            colors: &[gpu::ColorAttachment {
                view: &target_view,
                resolve: None,
                load: gpu::LoadOp::Clear([0., 0., 0., 1.]),
                store: gpu::StoreOp::Store,
            }],
            depth: None,
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &sample_intermediate);
        pass.draw(0..3, 0..1);
    }
    let submission = device.queue().submit(vec![encoder.finish()])?;
    let pixels = device.read_rgba(&intermediate).await?;
    device.queue().wait(submission).await?;
    ensure(
        device.queue().is_complete(submission)?,
        "draw completion was not reported after readback",
    )?;
    ensure(
        pixels == [255, 0, 0, 255, 0, 0, 255, 255],
        &format!("unexpected 2D/3D texture sampling result: {pixels:?}"),
    )?;
    let pixels = device.read_rgba(&target).await?;
    ensure(
        matches!(
            pixels.as_slice(),
            [127..=128, 0, 127..=128, 255, 0, 0, 255, 255]
        ),
        &format!("later pass failed to sample the result of both earlier draws: {pixels:?}"),
    )
}

/// Verifies 2D/3D texture upload, sampling, and PSO cache discrimination using raw `gpu::ShaderStage`s.
pub async fn verify_textures(
    device: &dyn gpu::Device,
    vertex: gpu::ShaderStage<'_>,
    fragment: gpu::ShaderStage<'_>,
) -> Result<()> {
    let layout = device.bind_group_layout(&[
        gpu::BindingLayoutEntry::new(0, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Texture2D),
        gpu::BindingLayoutEntry::new(1, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Texture3D),
        gpu::BindingLayoutEntry::new(2, gpu::ShaderStages::FRAGMENT, gpu::BindingKind::Sampler),
    ])?;
    let desc = gpu::GraphicsPipelineDesc {
        label: "texture-check",
        vertex,
        fragment: Some(fragment),
        layout: std::slice::from_ref(&layout),
        vertex_buffers: &[],
        colors: &[gpu::ColorTarget {
            format: gfx::Format::Rgba8,
            blend: gfx::Blend::Replace,
        }],
        depth: None,
        topology: gfx::Topology::TriangleList,
        cull: gfx::CullMode::None,
        samples: 1,
    };
    let pipeline = device.graphics_pipeline(&desc)?;
    ensure(
        pipeline.same_object(&device.graphics_pipeline(&desc)?),
        "equivalent graphics pipeline was not reused",
    )?;
    let alpha_pipeline = device.graphics_pipeline(&gpu::GraphicsPipelineDesc {
        colors: &[gpu::ColorTarget {
            format: gfx::Format::Rgba8,
            blend: gfx::Blend::Alpha,
        }],
        ..desc
    })?;
    ensure(
        !pipeline.same_object(&alpha_pipeline),
        "changed graphics state reused the same PSO",
    )?;
    run_texture_check_passes(device, &pipeline, &layout).await
}

/// Verifies 2D/3D texture sampling and PSO reuse via the unified Shader 2.0 (`FLXSHD02`)
/// `ShaderIndex` + `PipelineCache` path.
pub async fn verify_textures_v2(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
) -> Result<()> {
    let index = ShaderIndex::build(shaders.library);
    let mut cache = PipelineCache::new();
    let empty = device.bind_group_layout(&[])?;
    let key = index.fullscreen_key("texture_check", gfx::Format::Rgba8, &[])?;
    let (pipeline, layout) = {
        let pipe = cache.get_or_create(device, shaders, key, &empty)?;
        let (layout0, _) = pipe.group0()?;
        (pipe.raw.clone(), layout0.clone())
    };
    let reused = cache.get_or_create(device, shaders, key, &empty)?.raw.clone();
    ensure(
        pipeline.same_object(&reused),
        "equivalent graphics pipeline was not reused",
    )?;
    let mut alpha_state = SystemPipelineState::fullscreen(gfx::Format::Rgba8);
    alpha_state.blend = gfx::Blend::Alpha;
    let alpha_key = index.system_key("texture_check", alpha_state, &[])?;
    let alpha_pipeline = cache
        .get_or_create(device, shaders, alpha_key, &empty)?
        .raw
        .clone();
    ensure(
        !pipeline.same_object(&alpha_pipeline),
        "changed graphics state reused the same PSO",
    )?;
    run_texture_check_passes(device, &pipeline, &layout).await
}

async fn run_compute_check_pass(
    device: &dyn gpu::Device,
    pipeline: &gpu::ComputePipeline,
    layout: &gpu::BindGroupLayout,
) -> Result<()> {
    let storage = device.buffer(4, gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_SRC)?;
    let readback = device.buffer(4, gpu::BufferUsage::COPY_DST | gpu::BufferUsage::MAP_READ)?;
    let bindings = device.bind_group(
        layout,
        &[gpu::BindingEntry {
            binding: 0,
            resource: gpu::Binding::Buffer(&storage),
        }],
    )?;
    let mut encoder = device.encoder();
    {
        let mut pass = encoder.compute_pass("Write the verification value");
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bindings);
        pass.dispatch([1, 1, 1]);
    }
    encoder.copy_buffer(&storage, 0, &readback, 0, 4);
    let submission = device.queue().submit(vec![encoder.finish()])?;
    let bytes = device.read_buffer(&readback, 0..4, submission).await?;
    device.queue().wait(submission).await?;
    ensure(
        bytes == 0x12345678u32.to_le_bytes(),
        "unexpected compute readback result",
    )?;
    ensure(
        device.queue().is_complete(submission)?,
        "compute completion was not reported after readback",
    )
}

pub async fn verify_compute(device: &dyn gpu::Device, shader: gpu::ShaderStage<'_>) -> Result<()> {
    let layout = device.bind_group_layout(&[gpu::BindingLayoutEntry {
        binding: 0,
        visibility: gpu::ShaderStages::COMPUTE,
        kind: gpu::BindingKind::Storage { read_only: false },
        has_dynamic_offset: false,
    }])?;
    let pipeline = device.compute_pipeline(&gpu::ComputePipelineDesc {
        label: "Falx compute check",
        shader,
        layout: std::slice::from_ref(&layout),
        workgroup_size: [1, 1, 1],
    })?;
    run_compute_check_pass(device, &pipeline, &layout).await
}

/// Verifies compute dispatch and readback via the unified Shader 2.0 (`FLXSHD02`)
/// `ShaderIndex` + `PipelineCache` path.
pub async fn verify_compute_v2(
    device: &dyn gpu::Device,
    shaders: PbrShaders<'_>,
) -> Result<()> {
    let index = ShaderIndex::build(shaders.library);
    let mut cache = PipelineCache::new();
    let key = index.compute_key("compute_check", &[])?;
    let (pipeline, layout) = {
        let entry = cache.get_or_build_compute(device, shaders, key)?;
        let (layout0, _) = entry.group0()?;
        (entry.raw.clone(), layout0.clone())
    };
    run_compute_check_pass(device, &pipeline, &layout).await
}
