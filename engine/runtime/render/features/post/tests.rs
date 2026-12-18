use super::*;
use crate::render::graph::{HistoryReuseMode, RenderGraphCache};

#[test]
fn post_dependencies_and_odd_viewports() {
    let size = [17, 9];
    let mut s = Settings::default();
    let baseline = Plan::new(&s, size);
    assert!(baseline.geometry.is_none() && baseline.steps.is_empty());
    s.bloom = true;
    let bloom = Plan::new(&s, size);
    assert!(bloom.geometry.is_none());
    assert_eq!(bloom.steps[0].size, [9, 5]);
    assert_eq!(bloom.steps[2].size, [3, 2]);
    assert!(
        !bloom
            .steps
            .iter()
            .any(|v| v.role == "post_histogram" || v.role == "post_ao")
    );
    s.bloom = false;
    s.ao = true;
    assert_eq!(Plan::new(&s, size).geometry, Some("pre_depth"));
    s.motion_blur = true;
    let blur = Plan::new(&s, size);
    assert_eq!(blur.geometry, Some("velocity"));
    assert!(!blur.steps.iter().any(|v| v.role == "post_taa"));
    s.taa = true;
    s.flare = true;
    s.dof = true;
    s.fog = true;
    s.exposure_mode = ExposureMode::Auto;
    s.local_exposure = true;
    let plan = Plan::new(&s, [1, 1]);
    let mut available = HashSet::from([
        PostSlot::Scene,
        PostSlot::Shadow,
        PostSlot::OldTaa,
        PostSlot::OldAdapt,
        PostSlot::Velocity,
        PostSlot::Depth,
    ]);
    for op in plan.steps {
        for (_, src) in op.inputs {
            assert!(available.contains(&src), "{:?}", src);
        }
        assert!(op.size.iter().all(|v| *v > 0));
        assert!(available.insert(op.dst));
    }
    assert!(
        available.contains(&PostSlot::Output)
            && available.contains(&PostSlot::Glow)
            && available.contains(&PostSlot::Adapt)
            && available.contains(&PostSlot::Bokeh)
            && available.contains(&PostSlot::Fog)
            && available.contains(&PostSlot::Guided)
    );
}

#[test]
fn sparse_post_stacks_keep_the_color_chain_and_auxiliary_targets_distinct() {
    for mask in 0..128_u8 {
        let settings = Settings {
            fog: mask & 1 != 0,
            ssr: mask & 2 != 0, // SSR alone must still populate next frame's history.
            dof: mask & 4 != 0,
            motion_blur: mask & 8 != 0,
            exposure_mode: if mask & 16 != 0 {
                ExposureMode::Auto
            } else {
                ExposureMode::Camera
            },
            flare: mask & 32 != 0, // Shares the bloom pyramid even without bloom.
            local_exposure: mask & 64 != 0,
            filmic: true,
            ..Default::default()
        };
        let plan = Plan::new(&settings, [15, 7]);
        let source = if settings.motion_blur {
            PostSlot::Motion
        } else if settings.dof {
            PostSlot::Focused
        } else if settings.ssr {
            PostSlot::Taa
        } else if settings.fog {
            PostSlot::Fog
        } else {
            PostSlot::Scene
        };
        let find = |dst| plan.steps.iter().find(|step| step.dst == dst);
        for dst in [PostSlot::Display, PostSlot::Moments, PostSlot::Bright] {
            if let Some(step) = find(dst) {
                assert!(step.inputs.contains(&("src", source)), "{mask}: {dst:?}");
            }
        }
        assert_eq!(find(PostSlot::Glow).is_some(), settings.flare);
        assert_eq!(find(PostSlot::Guided).is_some(), settings.local_exposure);
        assert_eq!(
            find(PostSlot::Taa).map(|s| s.target),
            settings.ssr.then_some(Target::TaaHistory)
        );
        assert_eq!(
            find(PostSlot::Adapt).map(|s| s.target),
            (settings.exposure_mode == ExposureMode::Auto).then_some(Target::ExposureHistory)
        );
        assert_eq!(find(PostSlot::Output).unwrap().target, Target::Output);
        assert_eq!(
            find(PostSlot::Output).unwrap().inputs,
            [("src", PostSlot::Display)]
        );
    }
}

#[test]
fn render_graph_pool_aliases_post_targets_safely_across_feature_combinations() {
    use crate::rhi::gpu::{self, Device as _};
    // Exercises RenderGraph v2's automatic transient pooling + HistoryRegistry extraction
    // across combinations of post-processing toggles without manual Step::slot().
    let dev = crate::render::graph::tests::FakeDevice::default_wgpu_like();
    let size = [256, 128];
    let mut cache = RenderGraphCache::default();
    let taa_slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);
    let adapt_slot = cache.allocate_history_slot(HistoryReuseMode::ExactMatch);

    for mask in [0_u16, 1, 7, 15, 63, 127, 255] {
        let s = Settings {
            ao: mask & 1 != 0,
            ao_full_res: mask & 2 != 0,
            fog: mask & 4 != 0,
            taa: mask & 8 != 0,
            ssr: mask & 16 != 0,
            dof: mask & 32 != 0,
            bloom: mask & 64 != 0,
            motion_blur: mask & 128 != 0,
            local_exposure: true,
            exposure_mode: ExposureMode::Auto,
            ..Settings::default()
        };
        let plan = Plan::new(&s, size);
        let mut graph = cache.begin_frame::<()>();
        let scene_tex =
            graph.create_texture("Scene", RgTextureDesc::d2(size[0], size[1], SCENE_COLOR));
        let depth_tex = graph.create_texture(
            "Depth",
            RgTextureDesc::d2(size[0], size[1], gfx::Format::Depth32Float),
        );
        let vel_tex = graph.create_texture("Vel", RgTextureDesc::d2(size[0], size[1], SCENE_COLOR));
        let shadow_tex = graph.create_texture(
            "Shadow",
            RgTextureDesc::d2(256, 256, gfx::Format::Depth32Float),
        );
        let out_raw = dev
            .texture(gpu::TextureDesc {
                size: [size[0], size[1], 1],
                dimension: gfx::Dimension::D2,
                format: gfx::Format::Rgba8,
                usage: gpu::TextureUsage::RENDER_ATTACHMENT,
                mip_levels: 1,
                samples: 1,
            })
            .unwrap();
        let out_view = dev.view(&out_raw).unwrap();
        let out_tex = graph.import_texture(
            "Output",
            Some(out_raw),
            out_view,
            RgTextureDesc::d2(size[0], size[1], gfx::Format::Rgba8),
            ResourceStateFlags::UNDEFINED,
            ResourceStateFlags::PRESENT,
        );

        // Producer passes
        {
            let mut p = graph.add_raster_pass("Seed");
            p.use_color_target(0, scene_tex, AttachmentAccess::WriteClear([0.; 4]));
            p.use_color_target(1, vel_tex, AttachmentAccess::WriteClear([0.; 4]));
            p.use_depth_stencil(depth_tex, AttachmentAccess::WriteClear(1.0));
            p.execute(|_| Ok(()));
        }
        {
            let mut p = graph.add_raster_pass("SeedShadow");
            p.use_depth_stencil(shadow_tex, AttachmentAccess::WriteClear(1.0));
            p.execute(|_| Ok(()));
        }

        let old_taa = graph
            .import_history(
                &dev,
                "OldTaa",
                taa_slot,
                RgTextureDesc::d2(size[0], size[1], SCENE_COLOR),
                HistoryFallback::Black,
            )
            .unwrap()
            .handle;
        let old_adapt = graph
            .import_history(
                &dev,
                "OldAdapt",
                adapt_slot,
                RgTextureDesc::d2(1, 1, SCENE_COLOR),
                HistoryFallback::White,
            )
            .unwrap()
            .handle;

        let mut map = HashMap::from([
            (PostSlot::Scene, scene_tex),
            (PostSlot::Shadow, shadow_tex),
            (PostSlot::Depth, depth_tex),
            (PostSlot::Velocity, vel_tex),
            (PostSlot::OldTaa, old_taa),
            (PostSlot::OldAdapt, old_adapt),
        ]);
        for step in &plan.steps {
            let dst = if step.target == Target::Output {
                out_tex
            } else {
                graph.create_texture(
                    step.dst.debug_name(),
                    RgTextureDesc::d2(step.size[0], step.size[1], SCENE_COLOR),
                )
            };
            if step.target == Target::TaaHistory {
                graph
                    .extract_history(dst, taa_slot, ResourceStateFlags::SHADER_READ_PS)
                    .unwrap();
            } else if step.target == Target::ExposureHistory {
                graph
                    .extract_history(dst, adapt_slot, ResourceStateFlags::SHADER_READ_PS)
                    .unwrap();
            }
            let mut p = graph.add_raster_pass(step.pass_name);
            for &(_, input) in &step.inputs {
                if let Some(&h) = map.get(&input) {
                    let _ = p.read_texture(h, ResourceStateFlags::SHADER_READ_PS);
                }
            }
            p.use_color_target(0, dst, AttachmentAccess::WriteOverwrite);
            p.execute(|_| Ok(()));
            map.insert(step.dst, dst);
        }

        let mut enc = dev.encoder();
        let outputs = graph.compile_and_execute(&dev, &mut enc, &mut ()).unwrap();
        cache.commit_frame_submission(4);
        if mask == 255 {
            // With every post pass active, automatic RenderGraph pooling must significantly
            // reduce physical memory relative to logical transient sum.
            assert!(
                outputs.physical_memory_bytes() < outputs.logical_memory_bytes(),
                "expected pool aliasing savings: physical={} logical={}",
                outputs.physical_memory_bytes(),
                outputs.logical_memory_bytes()
            );
        }
    }
}

#[test]
fn dust_uses_fog_target_and_skips_disabled_shadow_reads() {
    let mut s = Settings {
        dust_intensity: 0.8,
        ..Settings::default()
    };
    s.exterior_density = 0.03;
    let disabled = Plan::new(&s, [1080, 540]);
    assert!(!disabled.dust && !disabled.exterior);
    s.fog = true;
    let with = Plan::new(&s, [1080, 540]);
    assert!(with.dust && with.exterior);
    let fog = with
        .steps
        .iter()
        .find(|step| step.role == "post_fog")
        .unwrap();
    assert!(fog.inputs.contains(&("sun_depth", PostSlot::Shadow)));
    assert!(fog.inputs.contains(&(DEPTH_NAME, PostSlot::Depth)));
    s.dust_intensity = 0.;
    let without = Plan::new(&s, [1080, 540]);
    assert!(!without.dust);
    assert_eq!(with.steps.len(), without.steps.len());
    assert!(
        !without
            .steps
            .iter()
            .find(|step| step.role == "post_fog")
            .unwrap()
            .inputs
            .contains(&("sun_depth", PostSlot::Shadow))
    );
}

#[test]
fn post_slot_fallbacks_are_strongly_typed() {
    assert_eq!(PostSlot::OldTaa.fallback(), Some(PostFallback::Black));
    assert_eq!(PostSlot::Glow.fallback(), Some(PostFallback::Black));
    assert_eq!(PostSlot::Guided.fallback(), Some(PostFallback::Black));
    assert_eq!(PostSlot::OldAdapt.fallback(), Some(PostFallback::White));
    assert_eq!(PostSlot::Adapt.fallback(), Some(PostFallback::White));
    assert_eq!(PostSlot::Scene.fallback(), None);
    assert_eq!(PostSlot::Depth.fallback(), None);
    assert_eq!(PostSlot::Shadow.fallback(), None);
}

#[test]
fn camera_cut_and_subpixel_sampling() {
    let a = CameraPose::default();
    assert!(continuous(a, a));
    let mut b = a;
    b.eye[0] += 10.;
    assert!(!continuous(a, b));
    for i in 0..16 {
        let j = jitter(i, [1280, 720]);
        assert!(j[0].abs() <= 0.5 / 1280. && j[1].abs() <= 0.5 / 720.);
        assert_eq!(j, jitter(i + 16, [1280, 720]));
    }
}
