//! Compute-to-raster conformance for native Falx RHI. All readback is after submission.
#![cfg(all(windows, feature = "city-gpu"))]

use falx_runtime::{
    fileloader::{shader::Stage, shader_v2::StageBlobPayload},
    foundation::tasks::block_on,
    rhi::{
        gfx,
        gpu::{self, Device},
    },
    wgpu_backend::WgpuDevice,
};
use falx_shader_build::{
    ProjectSources, ShaderCompileRequestV2, ShaderTarget, compile_single_shader_v2,
};
use std::path::Path;

fn module(
    device: &WgpuDevice,
    target: ShaderTarget,
    kind: Stage,
    code: &str,
) -> (gpu::ShaderModule, String) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../build/verification/gpu-driven-render-v1");
    let sources = ProjectSources::from([
        (
            "indirect.shader.toml".into(),
            b"name = \"Indirect\"\nsource = \"indirect.wesl\"".to_vec(),
        ),
        ("indirect.wesl".into(), code.as_bytes().to_vec()),
    ]);
    let shader = compile_single_shader_v2(
        &root,
        &sources,
        &ShaderCompileRequestV2::default_only("indirect.shader.toml"),
        target,
    )
    .unwrap();
    let stage = shader.entry.variants[0]
        .stages
        .iter()
        .find(|s| s.kind == kind)
        .unwrap();
    // SAFETY: compiled above for the exact device target and binding layout used below.
    let source = unsafe {
        match &shader.blobs[stage.blob_index as usize].payload {
            StageBlobPayload::Dxil(bytes) => gpu::ShaderSource::dxil(bytes),
            StageBlobPayload::Spirv(words) => gpu::ShaderSource::spirv(words),
            _ => unreachable!(),
        }
    };
    let module = device
        .create_shader_module(&gpu::ShaderModuleDesc {
            label: "indirect",
            source,
            entry: &stage.entry,
            workgroup_size: stage.workgroup_size,
        })
        .unwrap();
    (module, stage.entry.clone())
}

fn stage(m: &(gpu::ShaderModule, String)) -> gpu::ShaderStage<'_> {
    gpu::ShaderStage {
        module: &m.0,
        entry: &m.1,
        constants: &[],
    }
}

const PRODUCER: &str = r#"
@shader(domain(compute), hidden)
@group(0) @binding(0) var<storage, read_write> args: array<u32, 10>;
@group(0) @binding(1) var<storage, read_write> indices: array<u32, 13>;
@pass(role(compute_check), name(compute))
@compute @workgroup_size(1)
fn compute_main() {
    let prior = args[6];
    let ix = array<u32, 6>(0,1,2,2,1,3);
    for (var i = 0u; i < 6u; i++) {
        indices[i+1u] = ix[i]+1u;
        indices[i+7u] = ix[i];
    }
    args[0] = 6u;
    args[1] = select(1u, 0u, prior == 0u);
    args[2] = 7u; args[3] = 4u; args[4] = 0u;
    args[5] = 6u;
    args[6] = select(0u, 2u, prior == 0u);
    args[7] = 1u; args[8] = 0xffffffffu; args[9] = 0u;
}
"#;
const RASTER: &str = r#"
@shader(domain(system), hidden)
struct Output {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) id: u32,
}
@vertex
fn vertex_main(@location(0) i: u32, @builtin(instance_index) id: u32) -> Output {
    let x = f32(i & 1u) + f32(id) - 1.0;
    let y = 2.0 * f32(i >> 1u) - 1.0;
    return Output(vec4f(x, y, 0.5, 1), id);
}
@pass(role(primitive), vertex(vertex_main), cull(none))
@fragment
fn fragment_main(v: Output) -> @location(0) vec4f {
    return select(vec4f(1,0,0,1), vec4f(0,1,0,1), v.id == 1u);
}
"#;

fn run(device: WgpuDevice, target: ShaderTarget) {
    use gpu::BufferUsage as U;
    println!(
        "adapter={} limits={:?}",
        device.adapter_name(),
        device.indirect_limits()
    );
    assert!(device.indirect_limits().is_some());
    let args = device
        .buffer(40, U::STORAGE | U::INDIRECT | U::COPY_SRC | U::COPY_DST)
        .unwrap();
    device.upload_buffer(&args, 0, &[0; 40]).unwrap();
    // Use actual vertex fetch for baseVertex. Raw DXIL SV_VertexID is not
    // biased like SPIR-V VertexIndex. Vertex pulling uses baseVertex=0.
    let vertices = device.buffer(32, U::VERTEX | U::COPY_DST).unwrap();
    let corners: Vec<_> = [0u32, 1, 2, 3, 0, 1, 2, 3]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    device.upload_buffer(&vertices, 0, &corners).unwrap();
    let indices = device.buffer(52, U::STORAGE | U::INDEX).unwrap();
    let layout = device
        .bind_group_layout(&[0, 1].map(|slot| {
            gpu::BindingLayoutEntry::new(
                slot,
                gpu::ShaderStages::COMPUTE,
                gpu::BindingKind::Storage { read_only: false },
            )
        }))
        .unwrap();
    let bindings = device
        .bind_group(
            &layout,
            &[
                gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(&args),
                },
                gpu::BindingEntry {
                    binding: 1,
                    resource: gpu::Binding::Buffer(&indices),
                },
            ],
        )
        .unwrap();
    let cs = module(&device, target, Stage::Compute, PRODUCER);
    let vs = module(&device, target, Stage::Vertex, RASTER);
    let fs = module(&device, target, Stage::Fragment, RASTER);
    let producer = device
        .compute_pipeline(&gpu::ComputePipelineDesc {
            label: "make indirect",
            shader: stage(&cs),
            layout: &[layout],
            workgroup_size: [1; 3],
        })
        .unwrap();
    let pipeline = |depth| {
        device
            .graphics_pipeline(&gpu::GraphicsPipelineDesc {
                label: "indirect coverage",
                vertex: stage(&vs),
                fragment: Some(stage(&fs)),
                layout: &[],
                vertex_buffers: &[gpu::VertexBufferLayout {
                    stride: 4,
                    step_mode: gpu::VertexStepMode::Vertex,
                    attributes: &[gpu::VertexAttribute {
                        location: 0,
                        offset: 0,
                        format: gpu::VertexFormat::Uint32,
                    }],
                }],
                colors: &[gpu::ColorTarget {
                    format: gfx::Format::Rgba8,
                    blend: gfx::Blend::Replace,
                }],
                depth,
                topology: gfx::Topology::TriangleList,
                cull: gfx::CullMode::None,
                samples: 1,
            })
            .unwrap()
    };
    let raster = pipeline(None);
    let output = device
        .texture(gpu::TextureDesc {
            size: [32, 8, 1],
            dimension: gfx::Dimension::D2,
            format: gfx::Format::Rgba8,
            usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::COPY_SRC,
            mip_levels: 1,
            samples: 1,
        })
        .unwrap();
    let view = device.view(&output).unwrap();
    let blue = [0, 0, 255, 255];
    let red = [255, 0, 0, 255];
    let green = [0, 255, 0, 255];
    for (frame, colors) in [[blue, blue, red, green], [red, blue, blue, blue]]
        .into_iter()
        .enumerate()
    {
        let staging = device.buffer(40, U::MAP_READ | U::COPY_DST).unwrap();
        let mut encoder = gpu::CommandEncoder::new(device.id());
        {
            let mut p = encoder.compute_pass("produce");
            p.set_pipeline(&producer);
            p.set_bind_group(0, &bindings);
            p.dispatch([1; 3]);
        }
        {
            let mut p = encoder.render_pass(gpu::RenderPassDesc {
                label: "consume",
                colors: &[gpu::ColorAttachment {
                    view: &view,
                    resolve: None,
                    load: gpu::LoadOp::Clear([0., 0., 1., 1.]),
                    store: gpu::StoreOp::Store,
                }],
                depth: None,
            });
            p.set_pipeline(&raster);
            p.set_vertex_buffer(0, &vertices, 0..32);
            p.set_index_buffer(&indices, 0..52, gpu::IndexFormat::U32);
            p.set_viewport([0, 0, 16, 8]);
            p.draw_indexed_indirect(&args, 0).unwrap();
            p.set_viewport([16, 0, 16, 8]);
            p.draw_indexed_indirect(&args, 20).unwrap();
        }
        encoder.copy_buffer(&args, 0, &staging, 0, 40);
        let ticket = device.queue().submit(vec![encoder.finish()]).unwrap();
        let counts = device.last_submission_rendering_counts();
        assert_eq!(counts.indirect_draw_calls, 2);
        let data = block_on(device.read_buffer(&staging, 0..40, ticket)).unwrap();
        let words: Vec<_> = data
            .chunks_exact(4)
            .map(|x| u32::from_le_bytes(x.try_into().unwrap()))
            .collect();
        assert_eq!(
            words,
            [
                6,
                frame as u32,
                7,
                4,
                0,
                6,
                if frame == 0 { 2 } else { 0 },
                1,
                u32::MAX,
                0
            ]
        );
        let pixels = block_on(device.read_rgba(&output)).unwrap();
        assert_eq!(pixels.len(), 32 * 8 * 4);
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            assert_eq!(pixel, colors[i % 32 / 8], "pixel {i}");
        }
        device.check().unwrap();
        println!("{target:?} frame={frame} args={words:?} checked=256 pixels");
    }
    // The surviving indirect command covers x=0..16. Paint two stencil
    // references there, then reuse one PSO, arguments and all bindings at
    // identical viewport/scissor. Only the dynamic reference selects the half.
    let ds = device
        .texture(gpu::TextureDesc {
            size: [32, 8, 1],
            dimension: gfx::Dimension::D2,
            format: gfx::Format::Depth24PlusStencil8,
            usage: gpu::TextureUsage::RENDER_ATTACHMENT,
            mip_levels: 1,
            samples: 1,
        })
        .unwrap();
    let ds = device.view(&ds).unwrap();
    let stencil = |write| {
        let face = gfx::StencilFaceState {
            compare: if write {
                gfx::DepthCompare::Always
            } else {
                gfx::DepthCompare::Equal
            },
            pass_op: if write {
                gfx::StencilOp::Replace
            } else {
                gfx::StencilOp::Keep
            },
            ..Default::default()
        };
        Some(gfx::DepthState {
            format: gfx::Format::Depth24PlusStencil8,
            write: false,
            compare: gfx::DepthCompare::Always,
            bias: Default::default(),
            stencil: Some(gfx::StencilState {
                front: face,
                back: face,
                write_mask: if write { 7 } else { 0 },
                read_mask: 7,
            }),
        })
    };
    let mark = pipeline(stencil(true));
    let probe = pipeline(stencil(false));
    for reference in [1, 2] {
        let mut encoder = gpu::CommandEncoder::new(device.id());
        for write in [true, false] {
            let mut p = encoder.render_pass(gpu::RenderPassDesc {
                label: "indirect stencil identity",
                colors: &[gpu::ColorAttachment {
                    view: &view,
                    resolve: None,
                    load: gpu::LoadOp::Clear([0., 0., 1., 1.]),
                    store: gpu::StoreOp::Store,
                }],
                depth: Some(gpu::DepthAttachment {
                    view: &ds,
                    ops: Some((gpu::LoadOp::Clear(1.), gpu::StoreOp::Store)),
                    stencil_ops: Some((
                        if write {
                            gpu::LoadOp::Clear(0)
                        } else {
                            gpu::LoadOp::Load
                        },
                        gpu::StoreOp::Store,
                    )),
                }),
            });
            p.set_pipeline(if write { &mark } else { &probe });
            p.set_vertex_buffer(0, &vertices, 0..32);
            p.set_index_buffer(&indices, 0..52, gpu::IndexFormat::U32);
            p.set_viewport([0, 0, 32, 8]);
            if write {
                for id in [1, 2] {
                    p.set_scissor([8 * (id - 1), 0, 8, 8]);
                    p.set_stencil_reference(id);
                    p.draw_indexed_indirect(&args, 0).unwrap();
                }
            } else {
                p.set_scissor([0, 0, 32, 8]);
                p.set_stencil_reference(reference);
                p.draw_indexed_indirect(&args, 0).unwrap();
            }
        }
        device.queue().submit(vec![encoder.finish()]).unwrap();
        assert_eq!(
            device
                .last_submission_rendering_counts()
                .indirect_draw_calls,
            3
        );
        let pixels = block_on(device.read_rgba(&output)).unwrap();
        for (i, pixel) in pixels.chunks_exact(4).enumerate() {
            assert_eq!(
                pixel,
                if i % 32 / 8 + 1 == reference as usize {
                    red
                } else {
                    blue
                },
                "stencil {reference} pixel {i}"
            );
        }
        device.check().unwrap();
        println!("STENCIL {target:?} reference={reference} checked=256 pixels");
    }
}

// Exercise the GBuffer attachment and depth/stencil configuration without
// any scene data, compaction, material, or shader-generated index buffers.
fn coplanar(device: WgpuDevice, target: ShaderTarget) {
    use gfx::Format::*;
    use gpu::BufferUsage as U;
    const CODE: &str = r#"
@shader(domain(system), hidden)
struct V {
    @builtin(position) pos: vec4f,
    @location(0) color: vec4f,
}
struct G {
    @location(0) scene: vec4f,
    @location(1) a: vec4f,
    @location(2) b: vec4f,
    @location(3) c: vec4f,
    @location(4) d: vec4f,
}
@vertex
fn vertex_main(@builtin(vertex_index) i: u32) -> V {
    let p = vec2f(f32(i & 1u), f32((i >> 1u) & 1u)) * 2.0 - 1.0;
    let color = select(vec4f(0,1,0,1), vec4f(1,0,0,1), (i & 4u) != 0u);
    if i >= 8u {
        // w = 2.5, left edge clipped. Exactly 35 columns by 44 rows.
        let q = vec2f(-1.0 + 0.4375 * p.x, (22.0 / 45.0) * p.y);
        // A third green quad behind both equal-depth surfaces must fail.
        let z = select(1.25,1.875,i>=16u);
        return V(vec4f(q * 2.5, z, 2.5), color);
    }
    return V(vec4f(p, 0, 1), color);
}
@pass(role(primitive), vertex(vertex_main), cull(none))
@fragment
fn fragment_main(v: V) -> G {
    return G(v.color, v.color, v.color, v.color, v.color);
}
"#;
    let vs = module(&device, target, Stage::Vertex, CODE);
    let fs = module(&device, target, Stage::Fragment, CODE);
    let scene = if device.capabilities().rg11b10ufloat_renderable {
        Rg11b10Ufloat
    } else {
        Rgba16Float
    };
    let formats = [scene, Rgb10a2Unorm, Rgba8Srgb, Rgba8, Rgba8];
    let face = gfx::StencilFaceState {
        compare: gfx::DepthCompare::Always,
        pass_op: gfx::StencilOp::Replace,
        ..Default::default()
    };
    let build = |compare| {
        device
            .graphics_pipeline(&gpu::GraphicsPipelineDesc {
                label: "equal depth export",
                vertex: stage(&vs),
                fragment: Some(stage(&fs)),
                layout: &[],
                vertex_buffers: &[],
                colors: &formats.map(|format| gpu::ColorTarget {
                    format,
                    blend: gfx::Blend::Replace,
                }),
                depth: Some(gfx::DepthState {
                    format: Depth24PlusStencil8,
                    write: false,
                    compare,
                    bias: Default::default(),
                    stencil: Some(gfx::StencilState {
                        front: face,
                        back: face,
                        write_mask: 7,
                        read_mask: 7,
                    }),
                }),
                topology: gfx::Topology::TriangleList,
                cull: gfx::CullMode::None,
                samples: 1,
            })
            .unwrap()
    };
    let pipeline = build(gfx::DepthCompare::Equal);
    // The raw control is useful for diagnosing driver updates. Both runs
    // use exactly the same expected color and per-pixel coverage.
    let matched = if std::env::var_os("FALX_VERIFY_RAW_EQUAL").is_some() {
        gfx::DepthCompare::Equal
    } else {
        device.matched_prepass_compare()
    };
    let replay = build(matched);
    // Use the exact same rasterized Z as the shading draw. A fractional
    // clear value alone may quantize differently on packed depth formats.
    let pre = device
        .graphics_pipeline(&gpu::GraphicsPipelineDesc {
            label: "clipped prepass",
            vertex: stage(&vs),
            fragment: None,
            layout: &[],
            vertex_buffers: &[],
            colors: &[],
            depth: Some(gfx::DepthState {
                format: Depth24PlusStencil8,
                write: true,
                compare: gfx::DepthCompare::LessEqual,
                bias: Default::default(),
                stencil: None,
            }),
            topology: gfx::Topology::TriangleList,
            cull: gfx::CullMode::None,
            samples: 1,
        })
        .unwrap();
    let texture = |format| {
        device
            .texture(gpu::TextureDesc {
                size: [160, 90, 1],
                dimension: gfx::Dimension::D2,
                format,
                usage: gpu::TextureUsage::RENDER_ATTACHMENT | gpu::TextureUsage::COPY_SRC,
                mip_levels: 1,
                samples: 1,
            })
            .unwrap()
    };
    let attachments = formats.map(texture);
    let views = attachments.each_ref().map(|t| device.view(t).unwrap());
    let colors = views.each_ref().map(|view| gpu::ColorAttachment {
        view,
        resolve: None,
        load: gpu::LoadOp::Clear([0., 0., 1., 1.]),
        store: gpu::StoreOp::Store,
    });
    let depth = texture(Depth24PlusStencil8);
    let ds = device.view(&depth).unwrap();
    let upload = |words: &[u32], usage| {
        let data: Vec<_> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let buf = device
            .buffer(data.len() as u64, usage | U::COPY_DST)
            .unwrap();
        device.upload_buffer(&buf, 0, &data).unwrap();
        buf
    };
    let ib = upload(
        &[
            0, 1, 2, 2, 1, 3, 4, 5, 6, 6, 5, 7, 8, 9, 10, 10, 9, 11, 12, 13, 14, 14, 13, 15, 16,
            17, 18, 18, 17, 19,
        ],
        U::INDEX,
    );
    let args = upload(&[12, 1, 0, 0, 0, 18, 1, 12, 0, 0], U::INDIRECT);
    let readback = device.buffer(768 * 90, U::COPY_DST | U::MAP_READ).unwrap();
    let mut wrong = [0; 4];
    let mut green = [0; 4];
    for i in 0..16 {
        let clipped = i >= 8;
        let mut cmd = gpu::CommandEncoder::new(device.id());
        {
            let mut initial = cmd.render_pass(gpu::RenderPassDesc {
                label: "initial depth",
                colors: &[],
                depth: Some(gpu::DepthAttachment {
                    view: &ds,
                    ops: Some((
                        gpu::LoadOp::Clear(if clipped { 1. } else { 0. }),
                        gpu::StoreOp::Store,
                    )),
                    stencil_ops: Some((gpu::LoadOp::Clear(0), gpu::StoreOp::Store)),
                }),
            });
            if clipped {
                initial.set_pipeline(&pre);
                initial.set_viewport([0, 0, 160, 90]);
                initial.set_scissor([0, 0, 160, 90]);
                initial.set_index_buffer(&ib, 0..120, gpu::IndexFormat::U32);
                initial.draw_indexed(12..30, 0, 0..1);
            }
        }
        {
            let mut pass = cmd.render_pass(gpu::RenderPassDesc {
                label: "overlapping quads",
                colors: &colors,
                depth: Some(gpu::DepthAttachment {
                    view: &ds,
                    ops: None,
                    stencil_ops: Some((gpu::LoadOp::Load, gpu::StoreOp::Store)),
                }),
            });
            pass.set_pipeline(if clipped { &replay } else { &pipeline });
            pass.set_viewport([0, 0, 160, 90]);
            pass.set_scissor([0, 0, 160, 90]);
            pass.set_stencil_reference(1);
            pass.set_index_buffer(&ib, 0..120, gpu::IndexFormat::U32);
            if i % 2 == 0 {
                pass.draw_indexed(if clipped { 12..30 } else { 0..12 }, 0, 0..1);
            } else {
                pass.draw_indexed_indirect(&args, if clipped { 20 } else { 0 })
                    .unwrap();
            }
        }
        // GBufferB is sRGB. Copy raw texels so no lighting, conversion or
        // post-process stage can hide a non-red hit.
        cmd.copy_texture_to_buffer(
            &attachments[2],
            &readback,
            gpu::TextureCopy {
                origin: [0; 3],
                extent: [160, 90, 1],
                mip_level: 0,
                offset: 0,
                bytes_per_row: 768,
                rows_per_image: 90,
            },
        );
        let ticket = device.queue().submit(vec![cmd.finish()]).unwrap();
        let pixels = block_on(device.read_buffer(&readback, 0..768 * 90, ticket)).unwrap();
        assert_eq!(pixels.len(), 768 * 90);
        green[usize::from(clipped) * 2 + i % 2] += pixels
            .chunks_exact(768)
            .flat_map(|row| row[..640].chunks_exact(4))
            .filter(|p| *p == [0, 255, 0, 255])
            .count();
        wrong[usize::from(clipped) * 2 + i % 2] += pixels
            .chunks_exact(768)
            .flat_map(|row| row[..640].chunks_exact(4))
            .enumerate()
            .filter(|(index, p)| {
                let inside = index % 160 < 35 && (23..67).contains(&(index / 160));
                let expected = if !clipped || inside {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                };
                *p != expected
            })
            .count();
        device.check().unwrap();
    }
    println!(
        "COPLANAR {} matched={matched:?} full+clipped direct/indirect wrong={wrong:?} green={green:?} per_mode=57600",
        device.adapter_name()
    );
    assert_eq!(wrong, [0; 4]);
}

#[test]
#[ignore = "requires a native Vulkan adapter"]
fn vulkan_equal_depth_export() {
    coplanar(
        block_on(WgpuDevice::vulkan_headless()).unwrap(),
        ShaderTarget::Vulkan,
    );
}

#[test]
#[ignore = "requires DX12 and DXC"]
fn dx12_equal_depth_export() {
    // SAFETY: no native window or surface.
    coplanar(
        block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        ShaderTarget::Dx12,
    );
}

#[test]
#[ignore = "requires a native Vulkan adapter"]
fn vulkan_compute_indexed_indirect() {
    run(
        block_on(WgpuDevice::vulkan_headless()).unwrap(),
        ShaderTarget::Vulkan,
    );
}

#[test]
#[ignore = "requires DX12 and DXC"]
fn dx12_compute_indexed_indirect() {
    // SAFETY: this test has no surface or native window handle.
    run(
        block_on(unsafe { WgpuDevice::dx12(None) }).unwrap(),
        ShaderTarget::Dx12,
    );
}
