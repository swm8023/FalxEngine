//! Scene drawing scheduler: coarse culling, `RendererListFilter`, platform-adaptive 64-bit
//! `SortKey`, `ObjectUniformSlab` dynamic offsets, compact `DrawItem`s, and `RendererListSystem`.
//!
//! Unidirectional dependency boundary:
//! `rhi` <- `render/graph` <- `render/scene_draw` <- `render/features` <- `render/pipeline`.

pub mod cull;
pub mod draw;
pub mod filter;
pub mod parallel;
pub mod registry;
pub mod slab;
pub mod sort;

pub use cull::{
    COARSE_CULL_OBJECT_THRESHOLD, COARSE_CULL_VIEW_THRESHOLD, CoarseCuller, CullFrustum,
    CullObjectMeta, CullResult, CullViewDesc, CullViewId, CullViewKind, ObjectClip, ViewCull,
};
pub use draw::{
    CompiledRendererList, DrawGeometry, DrawItem, DrawPayload, DrawSubmitter, IndexedDrawSubmitter,
};
pub use filter::{
    FilterObjectMeta, FilterSubmeshMeta, MatchedDrawList, MatchedDrawRef, PassTag,
    RenderQueueRange, RendererListFilter, SortMode, filter_visible_draws,
};
pub use parallel::ParallelRunner;
pub use registry::{PARALLEL_LIST_BUILD_THRESHOLD, RegisteredRendererList, RendererListSystem};
pub use slab::{
    OBJECT_UNIFORM_BYTES, ObjectBindGroupCache, ObjectUniformData, ObjectUniformSlab,
    align_object_stride,
};
pub use sort::{SortContext, SortKey, SortKeyInput};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::AlphaMode;
    use crate::fileloader::uid::AssetUid;
    use crate::foundation::CameraPose;
    use crate::foundation::math::{Mat4, Vec3, Vec4};
    use crate::render::graph::tests::FakeDevice;
    use crate::render::graph::{
        AttachmentAccess, RenderGraphCache, RendererListCullPolicy, ResourceStateFlags,
        RgTextureDesc,
    };
    use crate::rhi::gpu::Device as _;
    use crate::rhi::{gfx, gpu};

    fn perspective_frustum(eye: [f32; 3], look_at: [f32; 3], clip: Option<Vec4>) -> CullFrustum {
        let pose = CameraPose {
            eye,
            look_at,
            fov_y: std::f32::consts::FRAC_PI_2,
            near: 0.5,
            far: 100.0,
        };
        let vp = pose.projection(1.0).view_projection();
        let forward = (Vec3::from_array(look_at) - Vec3::from_array(eye)).normalize();
        CullFrustum::from_view_proj(vp, Vec3::from_array(eye), forward, 0.5, 100.0, false, clip)
    }

    fn make_cull_object(
        idx: u32,
        pos: [f32; 3],
        cullable: bool,
        cast_shadow: bool,
        layer: u32,
    ) -> CullObjectMeta {
        CullObjectMeta {
            object_index: idx,
            object_key: u64::from(idx) + 1,
            world_center: pos,
            world_extent: [0.5, 0.5, 0.5],
            cullable,
            cast_shadow,
            render_layer_mask: layer,
            model: Mat4::from_translation(Vec3::from_array(pos)),
            local_aabb_min: [-0.5, -0.5, -0.5],
            local_aabb_max: [0.5, 0.5, 0.5],
        }
    }

    #[test]
    fn two_stage_coarse_cull_respects_frustum_shadow_clip_and_conservative_bypass() {
        let runner = ParallelRunner::sequential();
        let primary = perspective_frustum([0.0, 0.0, 5.0], [0.0, 0.0, 0.0], None);
        let shadow = perspective_frustum([0.0, 10.0, 0.0], [0.0, 0.0, 0.0], None);

        let objects = vec![
            make_cull_object(0, [0.0, 0.0, 0.0], true, true, 1), // visible in both
            make_cull_object(1, [0.0, 0.0, 50.0], true, true, 1), // behind primary camera
            make_cull_object(2, [0.0, 0.0, 50.0], false, true, 1), // skinned/custom bypass
            make_cull_object(3, [0.0, 0.0, 0.0], true, false, 1), // visible primary, no shadow
        ];

        let mut view_cull = ViewCull::stage1(&runner, &objects, primary, &[shadow]);
        assert_eq!(view_cull.primary().unwrap().visible_objects, vec![0, 2, 3]);

        let shadow_id = view_cull.shadow_tile_id(0).unwrap();
        // Object 3 has cast_shadow = false; object 1 is outside shadow frustum; 0 & 2 survive.
        assert_eq!(view_cull.get(shadow_id).unwrap().visible_objects, vec![0, 2]);

        // Stage 2: planar mirror at z = -1.0 clipping everything with z < -1.0 (plane n = (0,0,1,1)).
        let planar_frustum =
            perspective_frustum([0.0, 0.0, 5.0], [0.0, 0.0, 0.0], Some(Vec4::new(0.0, 0.0, 1.0, 1.0)));
        let mut objects_stage2 = objects;
        objects_stage2.push(make_cull_object(4, [0.0, 0.0, -5.0], true, true, 1)); // behind clip plane
        let ids = view_cull.append_views(
            &runner,
            &objects_stage2,
            &[CullViewDesc::new(CullViewKind::PlanarCapture(0), planar_frustum)],
        );
        assert_eq!(ids.len(), 1);
        assert_eq!(view_cull.get(ids[0]).unwrap().visible_objects, vec![0, 2, 3]);
    }

    #[test]
    fn parallel_runner_matches_sequential_deterministically_for_large_scene() {
        let seq = ParallelRunner::sequential();
        let par = ParallelRunner::with_max_threads(4);

        let primary = perspective_frustum([0.0, 2.0, 12.0], [0.0, 0.0, 0.0], None);
        let shadows = vec![
            perspective_frustum([10.0, 12.0, 5.0], [0.0, 0.0, 0.0], None),
            perspective_frustum([-10.0, 12.0, 5.0], [0.0, 0.0, 0.0], None),
            perspective_frustum([0.0, 15.0, -10.0], [0.0, 0.0, 0.0], None),
        ];

        let objects: Vec<CullObjectMeta> = (0..1024u32)
            .map(|i| {
                let x = ((i % 32) as f32 - 16.0) * 1.5;
                let z = ((i / 32) as f32 - 16.0) * 1.5;
                make_cull_object(i, [x, 0.0, z], i % 17 != 0, i % 3 != 0, 1 << (i % 4))
            })
            .collect();

        let cull_seq = ViewCull::stage1(&seq, &objects, primary, &shadows);
        let cull_par = ViewCull::stage1(&par, &objects, primary, &shadows);

        assert_eq!(cull_seq.views().len(), cull_par.views().len());
        for (a, b) in cull_seq.views().iter().zip(cull_par.views().iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.kind, b.kind);
            assert_eq!(a.visible_objects, b.visible_objects);
            assert!(a.visible_objects.windows(2).all(|w| w[0] < w[1]));
        }

        // Also test single-view chunk parallelism (threshold = 256, 1024 items).
        let single_seq = ViewCull::stage1(&seq, &objects, primary, &[]);
        let single_par = ViewCull::stage1(&par, &objects, primary, &[]);
        assert_eq!(
            single_seq.primary().unwrap().visible_objects,
            single_par.primary().unwrap().visible_objects
        );
    }

    #[test]
    fn sort_key_matrix_enforces_imr_tbdr_reuse_depth_alpha_test_and_transparent_rules() {
        let base = SortKeyInput {
            alpha_mode: AlphaMode::Opaque,
            view_depth: 10.0,
            near: 0.1,
            far: 100.0,
            pipeline_id: 2,
            material_id: 5,
            mesh_id: 7,
            object_group_id: 1,
            queue_priority: 0,
            stable_tie_breaker: 1,
        };

        // 1. Opaque strictly before AlphaTest on both IMR and TBDR (even if AlphaTest is nearer).
        let far_opaque = SortKeyInput {
            view_depth: 90.0,
            ..base
        };
        let near_mask = SortKeyInput {
            alpha_mode: AlphaMode::Mask,
            view_depth: 1.0,
            pipeline_id: 0,
            material_id: 0,
            mesh_id: 0,
            ..base
        };
        for (is_tile_based, reuse_depth) in [(false, false), (false, true), (true, false), (true, true)] {
            let ctx = SortContext {
                is_tile_based,
                reuse_depth,
                mode: SortMode::PlatformOpaque,
            };
            assert!(
                SortKey::encode(ctx, far_opaque) < SortKey::encode(ctx, near_mask),
                "Opaque must precede AlphaTest for is_tile_based={is_tile_based} reuse_depth={reuse_depth}"
            );
        }

        // 2. IMR without reuse_depth: nearer depth bucket precedes farther even with higher PSO id.
        let near_pso9 = SortKeyInput {
            view_depth: 5.0,
            pipeline_id: 9,
            ..base
        };
        let far_pso1 = SortKeyInput {
            view_depth: 50.0,
            pipeline_id: 1,
            ..base
        };
        let imr_no_prepass = SortContext {
            is_tile_based: false,
            reuse_depth: false,
            mode: SortMode::PlatformOpaque,
        };
        assert!(SortKey::encode(imr_no_prepass, near_pso9) < SortKey::encode(imr_no_prepass, far_pso1));

        // 3. IMR with reuse_depth == true AND TBDR: lower PSO id precedes regardless of depth.
        for ctx in [
            SortContext {
                is_tile_based: false,
                reuse_depth: true,
                mode: SortMode::PlatformOpaque,
            },
            SortContext {
                is_tile_based: true,
                reuse_depth: false,
                mode: SortMode::PlatformOpaque,
            },
            SortContext {
                is_tile_based: false,
                reuse_depth: false,
                mode: SortMode::OptimizeState,
            },
        ] {
            assert!(SortKey::encode(ctx, far_pso1) < SortKey::encode(ctx, near_pso9));
        }

        // 4. Transparent BackToFront: farther renders first; equal depth respects queue & tie-breaker.
        let trans_ctx = SortContext {
            is_tile_based: true,
            reuse_depth: false,
            mode: SortMode::BackToFront,
        };
        let t_far = SortKeyInput {
            alpha_mode: AlphaMode::Blend,
            view_depth: 40.0,
            stable_tie_breaker: 10,
            ..base
        };
        let t_near = SortKeyInput {
            alpha_mode: AlphaMode::Blend,
            view_depth: 4.0,
            stable_tie_breaker: 1,
            ..base
        };
        let t_tie_a = SortKeyInput {
            alpha_mode: AlphaMode::Blend,
            view_depth: 10.0,
            stable_tie_breaker: 3,
            ..base
        };
        let t_tie_b = SortKeyInput {
            alpha_mode: AlphaMode::Blend,
            view_depth: 10.0,
            stable_tie_breaker: 4,
            ..base
        };
        let t_late_queue = SortKeyInput {
            alpha_mode: AlphaMode::Blend,
            view_depth: 99.0,
            queue_priority: 2,
            ..base
        };
        assert!(SortKey::encode(trans_ctx, t_far) < SortKey::encode(trans_ctx, t_near));
        assert!(SortKey::encode(trans_ctx, t_tie_a) < SortKey::encode(trans_ctx, t_tie_b));
        assert!(SortKey::encode(trans_ctx, t_near) < SortKey::encode(trans_ctx, t_late_queue));

        // 5. Explicit FrontToBack override beats TBDR state-first.
        let ftb_ctx = SortContext {
            is_tile_based: true,
            reuse_depth: true,
            mode: SortMode::FrontToBack,
        };
        assert!(SortKey::encode(ftb_ctx, near_pso9) < SortKey::encode(ftb_ctx, far_pso1));
    }

    #[test]
    fn object_uniform_slab_aligns_offsets_grows_and_caches_object_bind_groups() {
        let device = FakeDevice::default_wgpu_like();
        let align = device.capabilities().min_uniform_buffer_offset_alignment;
        let mut slab = ObjectUniformSlab::new(align);
        assert_eq!(slab.stride(), 512);

        slab.begin_frame(align);
        let mut offsets = Vec::new();
        for i in 0..80 {
            let mut data = ObjectUniformData::default();
            data.flags = [i as f32, 1.0, 0.0, 0.0];
            let off = slab.push(&data).unwrap();
            assert_eq!(off % align, 0);
            offsets.push(off);
        }
        assert_eq!(offsets[0], 0);
        assert_eq!(offsets[1], 512);
        assert_eq!(offsets[79], 79 * 512);

        let buf = slab.flush(&device).unwrap().expect("slab gpu buffer");
        assert!(slab.capacity_slots() >= 80);
        assert_eq!(slab.capacity_slots(), 128); // grew from 64 -> 128

        let layout = device
            .bind_group_layout(&[gpu::BindingLayoutEntry::new(
                0,
                gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
                gpu::BindingKind::Uniform,
            )
            .with_dynamic_offset()])
            .unwrap();
        let mut group_cache = ObjectBindGroupCache::default();
        let g1 = group_cache
            .get_or_create_object_only(&device, &layout, &buf, slab.stride())
            .unwrap();
        let g2 = group_cache
            .get_or_create_object_only(&device, &layout, &buf, slab.stride())
            .unwrap();
        assert!(g1.same_resource(&g2));
        assert_eq!(group_cache.len(), 1);
    }

    #[test]
    fn filter_predicates_and_renderer_list_system_build_only_alive_lists() {
        let frustum = perspective_frustum([0.0, 0.0, 5.0], [0.0, 0.0, 0.0], None);
        let cull = CullResult {
            id: CullViewId::PRIMARY,
            kind: CullViewKind::Primary,
            frustum,
            visible_objects: vec![0, 1],
        };
        let mat_opaque = AssetUid::deterministic("test", "opaque");
        let mat_glass = AssetUid::deterministic("test", "glass");
        let objects = vec![
            Some(FilterObjectMeta {
                object_key: 100,
                model: Mat4::IDENTITY,
                render_layer_mask: 0b01,
                cast_shadow: true,
                cullable: true,
                submeshes: vec![
                    FilterSubmeshMeta {
                        submesh_index: 0,
                        material_uid: mat_opaque,
                        alpha_mode: AlphaMode::Opaque,
                        transmissive: false,
                        double_sided: false,
                        planar_index: Some(0),
                        queue_priority: 0,
                        aabb_min: [-0.5; 3],
                        aabb_max: [0.5; 3],
                        world_center: [0.0; 3],
                    },
                    FilterSubmeshMeta {
                        submesh_index: 1,
                        material_uid: mat_glass,
                        alpha_mode: AlphaMode::Blend,
                        transmissive: true,
                        double_sided: false,
                        planar_index: Some(1),
                        queue_priority: 0,
                        aabb_min: [-0.5; 3],
                        aabb_max: [0.5; 3],
                        world_center: [0.0; 3],
                    },
                ],
            }),
            Some(FilterObjectMeta {
                object_key: 200,
                model: Mat4::IDENTITY,
                render_layer_mask: 0b10,
                cast_shadow: false,
                cullable: true,
                submeshes: vec![FilterSubmeshMeta {
                    submesh_index: 0,
                    material_uid: mat_opaque,
                    alpha_mode: AlphaMode::Mask,
                    transmissive: false,
                    double_sided: true,
                    planar_index: None,
                    queue_priority: 0,
                    aabb_min: [-0.5; 3],
                    aabb_max: [0.5; 3],
                    world_center: [0.0; 3],
                }],
            }),
        ];

        // Layer 1 opaque (excluding nothing) -> submesh (0, 0) with planar_index 0.
        let opaque_filter =
            RendererListFilter::forward_opaque(CullViewId::PRIMARY, false).with_layer_mask(0b01);
        let opaque_matched = filter_visible_draws(&cull, &objects, &opaque_filter);
        assert_eq!(opaque_matched.len(), 1);
        assert!(!opaque_matched.has_transmissive);
        assert_eq!(opaque_matched.planar_indices, vec![0]);

        // Transparent across all layers -> hits glass submesh (0, 1).
        let trans_filter = RendererListFilter::transparent(CullViewId::PRIMARY);
        let trans_matched = filter_visible_draws(&cull, &objects, &trans_filter);
        assert_eq!(trans_matched.len(), 1);
        assert!(trans_matched.has_transmissive);
        assert_eq!(trans_matched.planar_indices, vec![1]);

        // Exclude glass slot -> transparent list becomes empty!
        let excluded_filter = RendererListFilter {
            exclude_slot: Some((100, 1)),
            ..trans_filter
        };
        assert!(filter_visible_draws(&cull, &objects, &excluded_filter).is_empty());

        // Wire into RenderGraph: register opaque (alive) + empty transparent (culled).
        let device = FakeDevice::default_wgpu_like();
        let mut rg_cache = RenderGraphCache::default();
        let mut graph = rg_cache.begin_frame::<()>();
        let mut lists = RendererListSystem::new();
        let opaque_reg = lists.register_list(&mut graph, "Opaque", opaque_filter, opaque_matched);
        let empty_reg = lists.register_list(
            &mut graph,
            "EmptyTrans",
            excluded_filter,
            MatchedDrawList::default(),
        );
        let desc = RgTextureDesc::d2(16, 16, gfx::Format::Rgba8Srgb);
        let out_tex = device
            .texture(gpu::TextureDesc {
                size: [16, 16, 1],
                dimension: gfx::Dimension::D2,
                format: gfx::Format::Rgba8Srgb,
                usage: gpu::TextureUsage::RENDER_ATTACHMENT,
                mip_levels: 1,
                samples: 1,
            })
            .unwrap();
        let out_view = device.view(&out_tex).unwrap();
        let out = graph.import_texture(
            "Out",
            Some(out_tex),
            out_view,
            desc,
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );
        {
            let mut pb = graph.add_raster_pass("ForwardOpaque");
            pb.use_color_target(0, out, AttachmentAccess::WriteClear([0.0; 4]));
            let _ = pb.use_renderer_list(opaque_reg.handle, RendererListCullPolicy::KeepPassIfEmpty);
            pb.execute(|_| Ok(()));
        }
        {
            let mut pb = graph.add_raster_pass("Transparent");
            pb.use_color_target(0, out, AttachmentAccess::ReadModifyWrite);
            let _ = pb.use_renderer_list(empty_reg.handle, RendererListCullPolicy::CullPassIfEmpty);
            pb.execute(|_| Ok(()));
        }

        let mut encoder = device.encoder();
        let runner = ParallelRunner::with_max_threads(2);
        let mut env = ();
        let mut observed_alive = Vec::new();
        graph
            .compile_and_execute_with_lists(
                &device,
                &mut encoder,
                &mut env,
                |_dev, alive, _resolved, _| {
                observed_alive = alive.to_vec();
                assert_eq!(lists.alive_unique_objects(alive), vec![0]);
                lists.build_alive_lists(&runner, alive, |_, _, _| {
                    Ok(CompiledRendererList::default())
                })
            })
            .unwrap();
        assert_eq!(observed_alive, vec![opaque_reg.list_id]);
        assert_eq!(lists.compiled_count(), 1);
        assert!(lists.compiled(opaque_reg.list_id).is_some());
        assert!(lists.compiled(empty_reg.list_id).is_none());
    }

    #[test]
    fn indexed_draw_submitter_records_dynamic_offsets_and_deduplicates_material_group() {
        let device = FakeDevice::default_wgpu_like();
        let layout0 = device.bind_group_layout(&[]).unwrap();
        let layout1 = device
            .bind_group_layout(&[gpu::BindingLayoutEntry::new(
                0,
                gpu::ShaderStages::FRAGMENT,
                gpu::BindingKind::Uniform,
            )])
            .unwrap();
        let layout2 = device
            .bind_group_layout(&[gpu::BindingLayoutEntry::new(
                0,
                gpu::ShaderStages::VERTEX | gpu::ShaderStages::FRAGMENT,
                gpu::BindingKind::Uniform,
            )
            .with_dynamic_offset()])
            .unwrap();
        let pso = device
            .graphics_pipeline(&gpu::GraphicsPipelineDesc {
                label: "test",
                vertex: gpu::ShaderStage {
                    source: gpu::ShaderSource::Wgsl(""),
                    entry: "vs",
                    constants: &[],
                },
                fragment: None,
                layout: &[layout0, layout1.clone(), layout2.clone()],
                vertex_buffers: &[],
                topology: gfx::Topology::TriangleList,
                cull: gfx::CullMode::Back,
                colors: &[],
                depth: None,
                samples: 1,
            })
            .unwrap();
        let mat_buf = device.buffer(256, gpu::BufferUsage::UNIFORM).unwrap();
        let mat_group = device
            .bind_group(
                &layout1,
                &[gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::Buffer(&mat_buf),
                }],
            )
            .unwrap();
        let slab_buf = device.buffer(1024, gpu::BufferUsage::UNIFORM).unwrap();
        let obj_group = device
            .bind_group(
                &layout2,
                &[gpu::BindingEntry {
                    binding: 0,
                    resource: gpu::Binding::BufferSlice {
                        buffer: &slab_buf,
                        offset: 0,
                        size: Some(512),
                    },
                }],
            )
            .unwrap();
        let vb = device.buffer(128, gpu::BufferUsage::VERTEX).unwrap();
        let ib = device.buffer(64, gpu::BufferUsage::INDEX).unwrap();

        let compiled = CompiledRendererList {
            pipelines: vec![pso],
            material_groups: vec![mat_group],
            object_groups: vec![obj_group],
            payload: DrawPayload::Indexed(vec![
                DrawItem {
                    sort_key: 1,
                    pipeline_idx: 0,
                    pass_group_idx: 0,
                    material_group_idx: Some(0),
                    object_group_idx: 0,
                    object_offset: 0,
                    geometry: DrawGeometry::IndexedMesh {
                        vertex_buffer: vb.clone(),
                        vertex_bytes: 128,
                        index_buffer: ib.clone(),
                        index_bytes: 64,
                        first_index: 0,
                        index_count: 3,
                        base_vertex: 0,
                    },
                },
                DrawItem {
                    sort_key: 2,
                    pipeline_idx: 0,
                    pass_group_idx: 0,
                    material_group_idx: Some(0),
                    object_group_idx: 0,
                    object_offset: 512,
                    geometry: DrawGeometry::IndexedMesh {
                        vertex_buffer: vb,
                        vertex_bytes: 128,
                        index_buffer: ib,
                        index_bytes: 64,
                        first_index: 0,
                        index_count: 3,
                        base_vertex: 0,
                    },
                },
            ]),
        };

        let mut encoder = device.encoder();
        {
            let mut pass = encoder.render_pass(gpu::RenderPassDesc {
                label: "Test",
                colors: &[],
                depth: None,
            });
            let count = IndexedDrawSubmitter.submit(&mut pass, &compiled).unwrap();
            assert_eq!(count, 2);
        }
        let cb = encoder.finish();
        let cmds = cb.into_commands(device.id()).unwrap();
        let Some(gpu::Command::Render { commands, .. }) = cmds.first() else {
            panic!("expected render pass");
        };
        let mut g1_binds = 0;
        let mut g2_offsets = Vec::new();
        let mut draws = 0;
        for cmd in commands {
            match cmd {
                gpu::RenderCommand::Binding(1, _, _) => g1_binds += 1,
                gpu::RenderCommand::Binding(2, _, offs) => g2_offsets.push(offs.as_slice().to_vec()),
                gpu::RenderCommand::DrawIndexed(_, _, _) => draws += 1,
                _ => {}
            }
        }
        assert_eq!(g1_binds, 1, "Group 1 material bind must deduplicate across identical materials");
        assert_eq!(g2_offsets, vec![vec![0], vec![512]]);
        assert_eq!(draws, 2);
    }
}
