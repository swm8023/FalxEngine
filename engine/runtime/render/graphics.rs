use crate::foundation::{Result, ensure};
use crate::rhi::{gfx, gpu};

pub struct Texture2D(pub gfx::Texture);
pub struct Texture3D(pub gfx::Texture);
pub struct Buffer(pub gfx::Buffer);

impl Texture2D {
    pub fn create(
        device: &dyn gfx::Device,
        size: [u32; 2],
        format: gfx::Format,
        usage: gfx::TextureUsage,
    ) -> Result<Self> {
        Ok(Self(device.create_texture(gfx::TextureDescription {
            width: size[0],
            height: size[1],
            depth: 1,
            dimension: gfx::Dimension::D2,
            format,
            usage,
        })?))
    }
}

impl Texture3D {
    pub fn create(device: &dyn gfx::Device, extent: [u32; 3], format: gfx::Format) -> Result<Self> {
        Ok(Self(device.create_texture(gfx::TextureDescription {
            width: extent[0],
            height: extent[1],
            depth: extent[2],
            dimension: gfx::Dimension::D3,
            format,
            usage: gfx::TextureUsage::Sampled,
        })?))
    }
}

#[derive(Clone, Copy)]
pub struct Shaders<'a> {
    pub primitive: gfx::ShaderCode<'a>,
    pub texture_check: gfx::ShaderCode<'a>,
}

pub async fn verify_textures(device: &dyn gfx::Device, shader: gfx::ShaderCode<'_>) -> Result<()> {
    use gfx::{Binding, Format, TextureUsage};

    let image = Texture2D::create(device, [1, 1], Format::Rgba8, TextureUsage::Sampled)?;
    let volume = Texture3D::create(device, [1, 1, 2], Format::Rgba8)?;
    device.write_texture(&image.0, &[255, 0, 0, 255])?;
    device.write_texture(&volume.0, &[0, 255, 0, 255, 0, 0, 255, 255])?;
    let image_view = device.create_view(&image.0)?;
    let volume_view = device.create_view(&volume.0)?;
    let sampler = device.create_sampler()?;
    let description = gfx::PipelineDescription::builtin(gfx::Shader::TextureCheck, Format::Rgba8);
    let pipeline = device.create_pipeline(description, shader)?;
    ensure(
        pipeline.same_object(&device.create_pipeline(description, shader)?),
        "equivalent graphics pipeline was not reused",
    )?;
    let alpha_pipeline = device.create_pipeline(
        gfx::PipelineDescription {
            blend: gfx::Blend::Alpha,
            ..description
        },
        shader,
    )?;
    ensure(
        !pipeline.same_object(&alpha_pipeline),
        "changed graphics state reused the same PSO",
    )?;
    let bindings = device.create_bindings(
        &pipeline,
        &[
            Binding::Texture(&image_view),
            Binding::Texture(&volume_view),
            Binding::Sampler(&sampler),
        ],
    )?;
    let intermediate = Texture2D::create(device, [2, 1], Format::Rgba8, TextureUsage::ColorTarget)?;
    let intermediate_view = device.create_view(&intermediate.0)?;
    let target = Texture2D::create(device, [2, 1], Format::Rgba8, TextureUsage::ColorTarget)?;
    let target_view = device.create_view(&target.0)?;
    let sample_intermediate = device.create_bindings(
        &pipeline,
        &[
            Binding::Texture(&intermediate_view),
            Binding::Texture(&volume_view),
            Binding::Sampler(&sampler),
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
        pass.set_pipeline(&pipeline);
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
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &sample_intermediate);
        pass.draw(0..3, 0..1);
    }
    let submission = device.queue().submit(vec![encoder.finish()])?;
    let pixels = device.read_rgba(&intermediate.0).await?;
    device.queue().wait(submission).await?;
    ensure(
        device.queue().is_complete(submission)?,
        "draw completion was not reported after readback",
    )?;
    ensure(
        pixels == [255, 0, 0, 255, 0, 0, 255, 255],
        &format!("unexpected 2D/3D texture sampling result: {pixels:?}"),
    )?;
    let pixels = device.read_rgba(&target.0).await?;
    ensure(
        matches!(
            pixels.as_slice(),
            [127..=128, 0, 127..=128, 255, 0, 0, 255, 255]
        ),
        &format!("later pass failed to sample the result of both earlier draws: {pixels:?}"),
    )
}

pub async fn verify_compute(device: &dyn gpu::Device, shader: gpu::ShaderStage<'_>) -> Result<()> {
    let storage = device.buffer(4, gpu::BufferUsage::STORAGE | gpu::BufferUsage::COPY_SRC)?;
    let readback = device.buffer(4, gpu::BufferUsage::COPY_DST | gpu::BufferUsage::MAP_READ)?;
    let layout = device.bind_group_layout(&[gpu::BindingLayoutEntry {
        binding: 0,
        visibility: gpu::ShaderStages::COMPUTE,
        kind: gpu::BindingKind::Storage { read_only: false },
        has_dynamic_offset: false,
    }])?;
    let bindings = device.bind_group(
        &layout,
        &[gpu::BindingEntry {
            binding: 0,
            resource: gpu::Binding::Buffer(&storage),
        }],
    )?;
    let pipeline = device.compute_pipeline(&gpu::ComputePipelineDesc {
        label: "Falx compute check",
        shader,
        layout: &[layout],
        workgroup_size: [1, 1, 1],
    })?;
    let mut encoder = device.encoder();
    {
        let mut pass = encoder.compute_pass("Write the verification value");
        pass.set_pipeline(&pipeline);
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
