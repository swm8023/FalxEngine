use super::*;
use crate::render::graph::GpuUniform;

#[test]
fn post_plan_dependencies_and_uniform_sizes() {
    let size = [17, 9];
    let mut s = Settings::default();
    let baseline = Plan::new(&s, size);
    assert!(baseline.geometry.is_none() && !baseline.enabled);

    s.bloom = true;
    let bloom = Plan::new(&s, size);
    assert!(bloom.enabled && bloom.bloom && !bloom.flare);
    assert!(bloom.geometry.is_none());
    assert!(!bloom.exposure && !bloom.ao);
    assert_eq!(half(size), [9, 5]);
    assert_eq!(half(half(half(size))), [3, 2]);

    s.bloom = false;
    s.ao = true;
    assert_eq!(Plan::new(&s, size).geometry, Some("pre_depth"));

    s.motion_blur = true;
    let blur = Plan::new(&s, size);
    assert_eq!(blur.geometry, Some("velocity"));
    assert!(!blur.temporal);

    s.taa = true;
    s.flare = true;
    s.dof = true;
    s.fog = true;
    s.exposure_mode = ExposureMode::Auto;
    s.local_exposure = true;
    let full = Plan::new(&s, [1, 1]);
    assert!(
        full.enabled
            && full.ao
            && full.fog
            && full.temporal
            && full.exposure
            && full.dof
            && full.motion_blur
            && full.bloom
            && full.flare
            && full.local_exposure
    );
    assert_eq!(half([1, 1]), [1, 1]);

    // Verify exact WGSL uniform struct byte sizes (16-byte aligned, zero padding).
    assert_eq!(GeometryViewGpu::LAYOUT.size, 144);
    assert_eq!(AoParamsGpu::LAYOUT.size, 128);
    assert_eq!(AtmosphereParamsGpu::LAYOUT.size, 352);
    assert_eq!(TaaParamsGpu::LAYOUT.size, 192);
    assert_eq!(ExposureParamsGpu::LAYOUT.size, 48);
    assert_eq!(DofParamsGpu::LAYOUT.size, 96);
    assert_eq!(MotionBlurParamsGpu::LAYOUT.size, 192);
    assert_eq!(BloomParamsGpu::LAYOUT.size, 64);
    assert_eq!(LocalExposureParamsGpu::LAYOUT.size, 48);
    assert_eq!(ColorParamsGpu::LAYOUT.size, 160);
    assert_eq!(FinalParamsGpu::LAYOUT.size, 48);
}

#[test]
fn highlight_response_requires_accumulated_taa_history() {
    let mut settings = Settings::default();
    assert_eq!(settings.taa_reactivity, 0.0);
    settings.taa_reactivity = 0.75;
    assert!(!Plan::new(&settings, [17, 9]).enabled);
    for (taa, ssr, weight, expected) in [
        (false, true, 0.9, 0.0),
        (true, true, 0.0, 0.0),
        (true, false, 0.9, 0.75),
        (true, true, 0.9, 0.75),
    ] {
        settings.taa = taa;
        settings.ssr = ssr;
        settings.history_weight = weight;
        let plan = Plan::new(&settings, [17, 9]);
        assert!(plan.temporal);
        assert_eq!(plan.taa_reactive, expected > 0.0);
        assert_eq!(taa_reactivity(&settings), expected);
    }
}

#[test]
fn dust_and_exterior_require_fog_and_active_intensities() {
    let mut s = Settings {
        dust_intensity: 0.8,
        exterior_density: 0.03,
        ..Settings::default()
    };
    let disabled = Plan::new(&s, [1080, 540]);
    assert!(!disabled.dust && !disabled.exterior);

    s.fog = true;
    let with = Plan::new(&s, [1080, 540]);
    assert!(with.dust && with.exterior);

    s.dust_intensity = 0.0;
    let without = Plan::new(&s, [1080, 540]);
    assert!(!without.dust && without.exterior);
}

#[test]
fn sparse_post_flags_route_ssr_and_flare_cleanly() {
    for mask in 0..128_u8 {
        let settings = Settings {
            fog: mask & 1 != 0,
            ssr: mask & 2 != 0,
            dof: mask & 4 != 0,
            motion_blur: mask & 8 != 0,
            exposure_mode: if mask & 16 != 0 {
                ExposureMode::Auto
            } else {
                ExposureMode::Camera
            },
            flare: mask & 32 != 0,
            local_exposure: mask & 64 != 0,
            filmic: true,
            ..Default::default()
        };
        let plan = Plan::new(&settings, [15, 7]);
        assert!(plan.enabled);
        assert_eq!(plan.fog, settings.fog);
        assert_eq!(plan.temporal, settings.ssr);
        assert_eq!(plan.dof, settings.dof);
        assert_eq!(plan.motion_blur, settings.motion_blur);
        assert_eq!(plan.exposure, settings.exposure_mode == ExposureMode::Auto);
        assert_eq!(plan.bloom, settings.flare);
        assert_eq!(plan.flare, settings.flare);
        assert_eq!(plan.local_exposure, settings.local_exposure);
        assert!(plan.filmic);
    }
}

#[test]
fn camera_cut_and_subpixel_sampling() {
    let a = CameraPose::default();
    assert!(continuous(a, a));
    let mut b = a;
    b.eye[0] += 10.0;
    assert!(!continuous(a, b));
    for i in 0..16 {
        let j = jitter(i, [1280, 720]);
        assert!(j[0].abs() <= 0.5 / 1280.0 && j[1].abs() <= 0.5 / 720.0);
        assert_eq!(j, jitter(i + 16, [1280, 720]));
    }
}

#[test]
fn post_contracts_cover_all_modular_roles_uniquely() {
    // A count alone cannot catch one role being replaced by another.
    let expected: [&str; 30] = [
        "sky_transmittance",
        "sky_multiscatter",
        "sky_view",
        "sky_background",
        "sky_aerial",
        "post_ao",
        "post_denoise",
        "post_ssr_trace",
        "post_ssr_denoise",
        "post_debug_velocity",
        "post_exterior",
        "post_scatter",
        "post_fog",
        "post_local_scatter",
        "post_fog_local",
        "post_dust",
        "post_taa",
        "post_histogram",
        "post_adapt",
        "post_lens",
        "post_bokeh",
        "post_dof",
        "post_motion",
        "post_bright",
        "post_down",
        "post_up",
        "post_moments",
        "post_guided",
        "post_color",
        "post_final",
    ];
    assert_eq!(POST_CONTRACTS.len(), expected.len());
    let mut roles = HashSet::new();
    for contract in POST_CONTRACTS {
        assert!(
            roles.insert(contract.role),
            "duplicate role {}",
            contract.role
        );
    }
    assert_eq!(roles, HashSet::from(expected));
}

#[test]
fn fog_local_is_opt_in_even_in_legacy_fog_scenes() {
    let mut s: Settings = serde_json::from_str(r#"{"fog":true,"fog_sun":0.0}"#).unwrap();
    assert_eq!(s.fog_local, 0.);
    s.fog = false;
    s.fog_local = 2.5;
    assert!(!s.enabled());
    assert!(!Plan::new(&s, [1920, 1080]).enabled);
    let saved = serde_json::to_vec(&s).unwrap();
    assert_eq!(serde_json::from_slice::<Settings>(&saved).unwrap(), s);
    for gain in [-0.1, 10.1, f32::NAN, f32::INFINITY] {
        s.fog_local = gain;
        assert!(s.validate().unwrap_err().to_string().contains("fog_local"));
    }
    s.fog_local = 10.;
    s.validate().unwrap();
}
