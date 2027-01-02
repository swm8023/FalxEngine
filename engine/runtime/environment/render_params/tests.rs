use super::*;
use crate::{
    environment::WeatherWeights,
    fileloader::uid::AssetUid,
    foundation::WorldId,
    render::{ExposureMode, PostProcessSettings, RenderQualitySettings, features::post::Plan},
    scene::{GlobalRenderParams, World},
    volume::{
        CompiledTable, Evaluator, FieldSource, Profile, ProfileField, ProfileGroup, Snapshot,
        TrackCache, Value, WeightedSource,
    },
};
use serde_json::{Value as Json, json};
use std::collections::{BTreeSet, HashMap};

const PERSPECTIVE: ViewLimits = ViewLimits {
    android: false,
    bypass: false,
    orthographic: false,
    sampled_depth: true,
};

fn table(profiles: &[Profile]) -> CompiledTable {
    CompiledTable::compile_with_groups(definitions(), profiles, &required_groups()).unwrap()
}

fn weather() -> WeatherWeights {
    WeatherWeights::new("clear", [("clear", 3.), ("rain", 1.)]).unwrap()
}

fn group(name: &str, fields: &[(&str, Value)]) -> ProfileGroup {
    let (_, key, version) = required_groups().into_iter().find(|g| g.0 == name).unwrap();
    ProfileGroup {
        id: name.into(),
        type_key: key.clone(),
        version,
        fields: fields
            .iter()
            .map(|(k, v)| ProfileField {
                key: (*k).into(),
                enabled: true,
                source: FieldSource::Constant(v.clone()),
            })
            .collect(),
    }
}

fn serialized_value(key: &str, json: &Json) -> Value {
    let number = |v: &Json| v.as_f64().unwrap() as f32;
    match json {
        Json::Bool(b) => Value::Bool(*b),
        Json::Number(_) => Value::Float(number(json)),
        Json::String(s) if key == "exposure_mode" => Value::Enum(s.clone()),
        Json::Array(v) if matches!(key, "fog_color" | "exterior_color" | "flare_tint") => {
            assert_eq!(v.len(), 3);
            Value::Color(std::array::from_fn(|i| number(&v[i])))
        }
        Json::Array(v) if v.len() == 4 => Value::Vec4(std::array::from_fn(|i| number(&v[i]))),
        _ => panic!("unmapped serialized field {key}: {json}"),
    }
}

fn eval_all_post(
    eval: &mut Evaluator<'_>,
    table: &CompiledTable,
    sources: &[WeightedSource<'_>],
) -> HashMap<&'static str, Snapshot> {
    POST_GROUPS
        .into_iter()
        .map(|name| {
            let base = table.baseline(name).unwrap();
            let snap = eval.evaluate(&base, sources).unwrap();
            (name, snap)
        })
        .collect()
}

fn snapshots_from<'a>(map: &'a HashMap<&'static str, Snapshot>) -> PostProcessSnapshots<'a> {
    PostProcessSnapshots {
        fog: &map[POST_FOG],
        exposure: &map[POST_EXPOSURE],
        color_grading: &map[POST_COLOR_GRADING],
        bloom: &map[POST_BLOOM],
        dof: &map[POST_DOF],
        lens: &map[POST_LENS],
        ao: &map[POST_AO],
        ssr: &map[POST_SSR],
    }
}

#[test]
fn post_process_definitions_cover_all_74_volume_fields_and_8_quality_fields() {
    let table = table(&[]);
    let Json::Object(mut defaults) = json!(PostProcessSettings::default()) else {
        unreachable!()
    };
    let Json::Object(quality_defaults) = json!(RenderQualitySettings::default()) else {
        unreachable!()
    };
    assert_eq!(defaults.len(), 82);
    assert_eq!(quality_defaults.len(), 8);
    assert_eq!(PostProcessSlots::ALL_KEYS.len(), 82);
    assert_eq!(
        PostProcessSlots::ALL_KEYS.iter().copied().collect::<BTreeSet<_>>(),
        defaults.keys().map(String::as_str).collect()
    );
    assert_eq!(
        quality_defaults.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "taa", "history_weight", "taa_reactivity", "ao", "ao_full_res",
            "ssr", "ssr_full_res", "motion_blur",
        ])
    );

    for (key, value) in &quality_defaults {
        assert_eq!(defaults.remove(key).as_ref(), Some(value), "quality {key}");
    }
    assert_eq!(defaults.len(), 74);

    // Keep the serialized names independent of the slot declarations. A key
    // moved between groups would break existing profiles even at equal counts.
    let groups = [
        ("fog", 19, "fog fog_density fog_color fog_anisotropy fog_sun fog_local fog_distance
            dust_intensity exterior_density exterior_color sky_atmosphere sky_sea_level
            sky_rayleigh sky_mie sky_mie_g sky_ozone sky_ground_albedo sky_multiple_scattering
            sky_aerial_perspective"),
        ("exposure", 13, "exposure_mode exposure_ev low_percent high_percent min_ev max_ev
            speed_up speed_down local_exposure highlight_contrast shadow_contrast local_detail
            local_radius"),
        ("color_grading", 10, "filmic white_balance temperature tint grading saturation
            contrast gamma gain offset"),
        ("bloom", 5, "bloom bloom_intensity bloom_threshold bloom_knee bloom_radius"),
        ("dof", 5, "dof focal_length focus_distance aperture max_blur"),
        ("lens", 18, "shutter max_trail flare flare_threshold flare_intensity flare_size
            flare_tint vignette vignette_strength chromatic chromatic_strength chromatic_start
            grain grain_strength grain_size sharpen sharpen_strength sharpen_limit"),
        ("ao", 2, "ao_strength ao_radius"),
        ("ssr", 2, "ssr_strength ssr_distance"),
    ];
    assert_eq!(POST_GROUPS, groups.map(|(name, _, _)| name));
    let mut total_volume_fields = 0usize;
    for (group_name, count, keys) in groups {
        assert!(is_post_process_group(group_name));
        let def = table.group_definition(group_name).unwrap();
        assert_eq!(def.key, TypeKey::Native(format!("engine.post_{group_name}")));
        assert_eq!(def.fields.len(), count, "{group_name}");
        assert_eq!(
            def.fields.iter().map(|f| f.key.as_str()).collect::<BTreeSet<_>>(),
            keys.split_ascii_whitespace().collect(),
            "{group_name}"
        );
        total_volume_fields += def.fields.len();
        for field in &def.fields {
            let key = &field.key;
            assert!(
                !quality_defaults.contains_key(key),
                "quality field {key} leaked into {group_name}"
            );
            let expected = serialized_value(
                key,
                &defaults
                    .remove(key)
                    .unwrap_or_else(|| panic!("duplicate or unknown field {key} in {group_name}")),
            );
            assert_eq!(field.kind(), expected.kind(), "{key}");
            assert_eq!(field.default, expected, "{key}");
            assert!(!field.semantic.is_empty(), "{key}");
        }
    }
    assert_eq!(total_volume_fields, 74);
    assert!(defaults.is_empty(), "unassigned fields: {defaults:?}");
    assert!(!is_post_process_group(GLOBAL_RENDER_PARAMS));
    assert!(!is_post_process_group("Light"));

    let mode = table.slot::<String>(POST_EXPOSURE, "exposure_mode").unwrap();
    let choices = [
        ExposureMode::Camera,
        ExposureMode::Manual,
        ExposureMode::Auto,
    ];
    assert_eq!(json!(table.field(mode).unwrap().choices), json!(choices));
    assert!(table.slot::<[f32; 3]>(POST_FOG, "fog_color").is_err());
    assert!(
        table
            .field(mode)
            .unwrap()
            .validate_value(&Value::Enum("auto_exposure".into()))
            .is_err()
    );
}

#[test]
fn post_process_numeric_limits_accept_only_the_native_f32_interval() {
    let table = table(&[]);
    for group_name in POST_GROUPS {
        let def = table.group_definition(group_name).unwrap();
        for field in &def.fields {
            let key = &field.key;
            if field.kind().discrete() {
                assert!(field.min.is_none() && field.max.is_none());
                continue;
            }
            let lo = field.min.unwrap() as f32;
            let hi = field.max.unwrap() as f32;
            for (n, valid) in [
                (lo.next_down(), false),
                (lo, true),
                (hi, true),
                (hi.next_up(), false),
            ] {
                let mut json = json!(PostProcessSettings::default());
                match &mut json[key] {
                    Json::Array(v) => *v.last_mut().unwrap() = json!(n),
                    scalar => *scalar = json!(n),
                }
                let value = serialized_value(key, &json[key]);
                assert_eq!(field.validate_value(&value).is_ok(), valid, "{key} = {n}");
                let s: PostProcessSettings = serde_json::from_value(json).unwrap();
                let range_error = s
                    .validate()
                    .err()
                    .is_some_and(|e| e.0.contains("must be in"));
                assert_eq!(range_error, !valid, "{key} = {n}");
            }
        }
    }
    // Quality numeric ranges match PostProcessSettings too.
    for (hw, tr, ok) in [
        (0.0, 0.0, true),
        (0.98, 1.0, true),
        (-0.01, 0.0, false),
        (0.99, 0.0, false),
        (0.9, -0.01, false),
        (0.9, 1.01, false),
        (f32::NAN, 0.0, false),
        (0.9, f32::INFINITY, false),
    ] {
        let q = RenderQualitySettings {
            history_weight: hw,
            taa_reactivity: tr,
            ..Default::default()
        };
        assert_eq!(q.validate().is_ok(), ok, "hw={hw}, tr={tr}");
    }
}

#[test]
fn world_render_fields_match_the_existing_shader_inputs() {
    let table = table(&[]);
    let params = GlobalRenderParams::default();
    let wind = table
        .slot::<[f32; 4]>(GLOBAL_RENDER_PARAMS, "wind")
        .unwrap();
    let blend = table
        .slot::<f32>(GLOBAL_RENDER_PARAMS, "baked_lighting_blend")
        .unwrap();
    assert_eq!(table.field(wind).unwrap().default, Value::Vec4(params.wind));
    let field = table.field(blend).unwrap();
    assert_eq!(field.default, Value::Float(params.baked_lighting_blend));
    assert_eq!((field.min, field.max), (Some(0.), Some(1.)));
}

#[test]
fn post_process_all_fields_round_trip_through_quality_and_modular_profiles() {
    let defaults = PostProcessSettings::default();
    let mut custom = json!(defaults);
    for (key, v) in custom.as_object_mut().unwrap() {
        *v = match v {
            Json::Bool(b) => json!(!*b),
            Json::String(_) => json!("manual"),
            Json::Array(a) if a.len() == 3 => json!([1.75, 0.25, 0.5]),
            Json::Array(_) => json!([0.125, 0.25, 0.5, 0.75]),
            Json::Number(_) => match key.as_str() {
                "temperature" => json!(6830.),
                "focal_length" => json!(72.),
                "high_percent" => json!(95.),
                "min_ev" => json!(-6.),
                _ => json!(0.375),
            },
            _ => unreachable!(),
        };
    }
    let settings: PostProcessSettings = serde_json::from_value(custom.clone()).unwrap();
    settings.validate().unwrap();
    // The 74 Volume fields do not belong to RenderQualitySettings.
    let quality: RenderQualitySettings = serde_json::from_value(custom.clone()).unwrap();
    quality.validate().unwrap();

    let empty_table = table(&[]);
    let mut groups = Vec::new();
    let mut field_group = HashMap::new();
    for group_name in POST_GROUPS {
        let def = empty_table.group_definition(group_name).unwrap();
        let fields: Vec<(&str, Value)> = def
            .fields
            .iter()
            .map(|f| {
                field_group.insert(f.key.clone(), group_name);
                (f.key.as_str(), serialized_value(&f.key, &custom[&f.key]))
            })
            .collect();
        groups.push(group(group_name, &fields));
    }
    let profile = Profile {
        uid: AssetUid([1; 16]),
        version: 1,
        groups,
    };
    let source = WeightedSource {
        key: "global",
        weight: 1.,
        default: Some(profile.uid),
        variants: &[],
    };
    let compiled = table(&[profile]);
    let post = PostProcessSlots::new(&compiled).unwrap();
    let mut tracks = TrackCache::default();
    let w = weather();
    let mut eval = Evaluator::new(&compiled, &mut tracks, 0., &w)
        .unwrap()
        .traced();
    let snaps = eval_all_post(&mut eval, &compiled, &[source]);
    let output = post
        .extract(&quality, snapshots_from(&snaps), PERSPECTIVE)
        .unwrap();
    assert_eq!(output.settings, settings);
    assert!(output.adjustments.is_empty());

    for (key, json_val) in custom.as_object().unwrap() {
        let expected = serialized_value(key, json_val);
        assert_eq!(
            PostProcessSlots::field_value(&output.settings, key).as_ref(),
            Some(&expected),
            "{key}"
        );
        if let Some(&group_name) = field_group.get(key) {
            let slot = compiled.slot::<Value>(group_name, key).unwrap();
            let snap = &snaps[group_name];
            assert!(snap.contributed(slot), "{key}");
            assert_eq!(snap.read(slot).as_ref(), Some(&expected), "{key}");
            assert_eq!(
                snap.trace(slot).unwrap().baseline,
                serialized_value(key, &json!(defaults)[key])
            );
        }
        assert_ne!(json!(defaults)[key], *json_val, "expected non-default {key}");
    }
}

#[test]
fn post_process_invalid_pairs_fall_back_independently_to_module_defaults_and_retain_traces() {
    let defaults = PostProcessSettings::default();
    let globals = GlobalRenderParams {
        wind: [0., 1., 0., 2.],
        baked_lighting_blend: 0.125,
        custom: [[42.; 4]; 8],
    };
    let profile = Profile {
        uid: AssetUid([2; 16]),
        version: 1,
        groups: vec![
            group(POST_FOG, &[("fog_density", Value::Float(0.024))]),
            group(
                POST_EXPOSURE,
                &[
                    ("low_percent", Value::Float(25.)),
                    ("min_ev", Value::Float(1.)),
                    ("exposure_mode", Value::Enum("auto".into())),
                    ("exposure_ev", Value::Float(0.86)),
                ],
            ),
            group(
                POST_DOF,
                &[
                    ("focal_length", Value::Float(100.)),
                    ("aperture", Value::Float(1.4)),
                ],
            ),
            group(
                GLOBAL_RENDER_PARAMS,
                &[
                    ("wind", Value::Vec4([1., 0., -1., 6.])),
                    ("baked_lighting_blend", Value::Float(0.875)),
                ],
            ),
        ],
    };
    let source = WeightedSource {
        key: "sky",
        weight: 1.,
        default: Some(profile.uid),
        variants: &[],
    };
    let compiled = table(&[profile]);
    let post = PostProcessSlots::new(&compiled).unwrap();
    let world = GlobalRenderSlots::new(&compiled).unwrap();
    let quality = RenderQualitySettings::default();
    let mut cache = TrackCache::default();
    let w = weather();
    for invalid in 0..8_u8 {
        let mut overrides = compiled.overrides();
        let bad_percent = invalid & 1 != 0;
        let bad_ev = invalid & 2 != 0;
        let bad_lens = invalid & 4 != 0;
        if bad_percent {
            overrides
                .set("camera", 1, 1., post.exposure.high_percent, 25.)
                .unwrap();
        }
        if bad_ev {
            overrides
                .set("camera", 1, 1., post.exposure.max_ev, -1.)
                .unwrap();
        }
        if bad_lens {
            overrides
                .set("camera", 1, 1., post.dof.focus_distance, 0.1)
                .unwrap();
        }
        let mut eval = Evaluator::new(&compiled, &mut cache, 0., &w)
            .unwrap()
            .with_overrides(&overrides)
            .traced();
        let snaps = eval_all_post(&mut eval, &compiled, &[source]);
        let view = post
            .extract(&quality, snapshots_from(&snaps), PERSPECTIVE)
            .unwrap();
        let s = view.settings;
        s.validate().unwrap();
        assert_eq!(
            (s.low_percent, s.high_percent),
            if bad_percent {
                (defaults.low_percent, defaults.high_percent)
            } else {
                (25., defaults.high_percent)
            }
        );
        assert_eq!(
            (s.min_ev, s.max_ev),
            if bad_ev {
                (defaults.min_ev, defaults.max_ev)
            } else {
                (1., defaults.max_ev)
            }
        );
        assert_eq!(
            (s.focal_length, s.focus_distance),
            if bad_lens {
                (defaults.focal_length, defaults.focus_distance)
            } else {
                (100., defaults.focus_distance)
            }
        );
        assert_eq!(s.aperture, 1.4);
        assert_eq!(s.exposure_mode, ExposureMode::Auto);
        assert_eq!(s.exposure_ev, 0.86);
        assert_eq!(s.fog_density, 0.024);
        assert_eq!(view.adjustments.len(), invalid.count_ones() as usize);
        for adjustment in &view.adjustments {
            let [first, second] = adjustment.fields else {
                panic!("expected a pair")
            };
            assert!(adjustment.reason.contains(first) && adjustment.reason.contains(second));
            let grp = if *first == "focal_length" {
                POST_DOF
            } else {
                POST_EXPOSURE
            };
            let a = compiled.slot::<Value>(grp, first).unwrap();
            let b = compiled.slot::<Value>(grp, second).unwrap();
            let sampled = &snaps[grp];
            assert_eq!(
                sampled.trace(a).unwrap().branches["rain"].steps[0].source,
                "sky"
            );
            assert_eq!(sampled.trace(b).unwrap().overrides[0].source, "camera");
        }
        let sample = eval
            .evaluate(
                &world.baseline(&globals).unwrap(),
                &[WeightedSource {
                    weight: 0.5,
                    ..source
                }],
            )
            .unwrap();
        let out = world.extract(&globals, &sample).unwrap();
        assert_eq!(out.wind, [0.5, 0.5, -0.5, 4.]);
        assert_eq!(out.baked_lighting_blend, 0.5);
        assert_eq!(out.custom, globals.custom);
    }
}

#[test]
fn post_process_limits_and_quality_toggles_gate_final_view_after_overrides() {
    let compiled = table(&[]);
    let post = PostProcessSlots::new(&compiled).unwrap();
    let quality = RenderQualitySettings {
        taa: true,
        ao: true,
        ssr: true,
        motion_blur: true,
        ..Default::default()
    };
    let mut overrides = compiled.overrides();
    overrides.set("shot", 2, 1., post.bloom.bloom, true).unwrap();
    overrides.set("shot", 2, 1., post.lens.vignette, true).unwrap();
    overrides.set("shot", 2, 1., post.dof.dof, true).unwrap();
    overrides.set("shot", 2, 1., post.fog.fog, true).unwrap();
    overrides.set("shot", 2, 1., post.fog.sky_atmosphere, true).unwrap();
    overrides.set("shot", 2, 1., post.fog.sky_mie, 2.5).unwrap();
    overrides
        .set("shot", 2, 1., post.fog.dust_intensity, 1.)
        .unwrap();
    overrides
        .set("shot", 2, 1., post.fog.exterior_density, 0.4)
        .unwrap();
    overrides
        .set("shot", 2, 1., post.ao.ao_strength, 0.9)
        .unwrap();
    overrides
        .set("shot", 2, 1., post.ssr.ssr_strength, 0.8)
        .unwrap();
    overrides
        .set("shot", 2, 1., post.lens.shutter, 1.2)
        .unwrap();

    let mut tracks = TrackCache::default();
    let w = weather();
    let mut eval = Evaluator::new(&compiled, &mut tracks, 0., &w)
        .unwrap()
        .with_overrides(&overrides);
    let snaps = eval_all_post(&mut eval, &compiled, &[]);
    let normal = PERSPECTIVE;
    let view = |q: &RenderQualitySettings, limits| {
        post.extract(q, snapshots_from(&snaps), limits).unwrap()
    };

    for android in [false, true] {
        let out = view(&quality, ViewLimits { android, bypass: true, ..normal });
        assert_eq!(out.settings, PostProcessSettings::default());
        assert_eq!(out.adjustments[0].reason, "Post-processing bypassed");
        assert!(out.adjustments[0].fields.contains(&"bloom"));
        assert!(out.adjustments[0].fields.contains(&"sky_atmosphere"));
    }
    let mobile = view(&quality, ViewLimits { android: true, ..normal });
    let s = mobile.settings;
    assert!(s.vignette);
    assert!(!s.sky_atmosphere);
    assert_eq!(s.sky_mie, 2.5);
    assert!(!s.taa && !s.ssr && !s.ao && !s.fog && !s.motion_blur && !s.dof && !s.bloom);
    assert_eq!(mobile.adjustments[0].reason, "Android compatibility mode");
    assert!(mobile.adjustments[0].fields.contains(&"fog"));
    assert!(mobile.adjustments[0].fields.contains(&"sky_atmosphere"));
    assert!(!mobile.adjustments[0].fields.contains(&"sky_mie"));
    assert!(!mobile.adjustments[0].fields.contains(&"vignette"));
    let mobile_ortho = view(&quality, ViewLimits {
        android: true,
        orthographic: true,
        sampled_depth: false,
        ..normal
    });
    assert!(mobile_ortho.settings.vignette && !mobile_ortho.settings.sky_atmosphere);
    assert_eq!(mobile_ortho.settings.dust_intensity, 0.);
    assert_eq!(mobile_ortho.settings.exterior_density, 0.);
    assert!(mobile_ortho.adjustments.iter().any(|a| a.reason == "Orthographic projection"));
    assert!(mobile_ortho.adjustments.iter().any(|a| a.reason == "Sampled depth unavailable"));
    let ortho = view(
        &quality,
        ViewLimits {
            orthographic: true,
            ..normal
        },
    );
    let no_depth = view(
        &quality,
        ViewLimits {
            sampled_depth: false,
            ..normal
        },
    );
    for s in [ortho.settings, no_depth.settings] {
        assert!(!s.taa && !s.ssr && !s.dof && !s.motion_blur);
        assert!(s.bloom);
    }
    assert!(ortho.settings.fog && !no_depth.settings.fog);
    assert!(!ortho.adjustments.iter().any(|a| a.fields.contains(&"fog")));
    for restriction in [
        ViewLimits { android: true, ..normal },
        ViewLimits { sampled_depth: false, ..normal },
        ViewLimits { bypass: true, ..normal },
    ] {
        let out = view(&quality, ViewLimits { orthographic: true, ..restriction });
        assert!(!out.settings.fog);
        assert!(out.adjustments.iter().any(|a| a.fields.contains(&"fog")));
    }
    assert!(snaps[POST_FOG].read(post.fog.fog).unwrap());
    assert!(ortho.settings.ao && !no_depth.settings.ao);
    assert_eq!(
        (
            ortho.settings.dust_intensity,
            ortho.settings.exterior_density
        ),
        (0., 0.)
    );
    assert_eq!(
        (
            no_depth.settings.dust_intensity,
            no_depth.settings.exterior_density
        ),
        (1., 0.4)
    );
    let full = view(&quality, normal).settings;
    assert!(full.taa && full.ssr && full.dof && full.fog && full.motion_blur && full.ao);
    assert!(full.sky_atmosphere);
    assert_eq!(full.sky_mie, 2.5);
    assert!(snaps[POST_FOG].read(post.fog.sky_atmosphere).unwrap());
    assert_eq!((full.ao_strength, full.ssr_strength, full.shutter), (0.9, 0.8, 1.2));

    // Turning off master quality switches keeps ao/ssr/motion_blur disabled even with Volume overrides.
    let disabled_quality = RenderQualitySettings::default();
    let gated = view(&disabled_quality, normal).settings;
    assert!(!gated.ao && !gated.ssr && !gated.motion_blur && !gated.taa);
    assert!(gated.bloom && gated.dof && gated.fog);
}

#[test]
fn post_process_empty_project_uses_module_defaults_and_rejects_stale_samples() {
    let compiled = table(&[]);
    let post = PostProcessSlots::new(&compiled).unwrap();
    let globals = GlobalRenderSlots::new(&compiled).unwrap();
    let mut world = World::new(WorldId(1));
    let mut cache = TrackCache::default();
    let w = weather();
    let mut eval = Evaluator::new(&compiled, &mut cache, 0., &w).unwrap();
    let snaps = eval_all_post(&mut eval, &compiled, &[]);
    let sky_defaults = [
        ("sky_atmosphere", Value::Bool(false)),
        ("sky_sea_level", Value::Float(0.)),
        ("sky_rayleigh", Value::Float(1.)),
        ("sky_mie", Value::Float(1.)),
        ("sky_mie_g", Value::Float(0.8)),
        ("sky_ozone", Value::Float(1.)),
        ("sky_ground_albedo", Value::Float(0.3)),
        ("sky_multiple_scattering", Value::Float(1.)),
        ("sky_aerial_perspective", Value::Float(1.)),
    ];
    for quality in [
        RenderQualitySettings::default(),
        RenderQualitySettings {
            taa: true,
            history_weight: 0.75,
            ao: true,
            ao_full_res: true,
            ..Default::default()
        },
    ] {
        world.post_process = quality;
        let view = post
            .extract(&world.post_process, snapshots_from(&snaps), PERSPECTIVE)
            .unwrap();
        assert_eq!(view.settings, quality.to_post_process());
        for (key, expected) in &sky_defaults {
            let slot = compiled.slot::<Value>(POST_FOG, key).unwrap();
            assert_eq!(&snaps[POST_FOG].read(slot).unwrap(), expected, "{key}");
            assert_eq!(PostProcessSlots::field_value(&view.settings, key).as_ref(), Some(expected), "{key}");
        }
        assert!(snaps[POST_EXPOSURE].trace(post.exposure.exposure_mode).is_none());
        assert!(globals.extract(&world.global_params, &snaps[POST_FOG]).is_err());
        let replacement = PostProcessSlots::new(&table(&[])).unwrap();
        assert!(
            replacement
                .extract(&quality, snapshots_from(&snaps), PERSPECTIVE)
                .is_err()
        );
    }
    world.global_params.wind = [-2., 1., 0., 7.];
    world.global_params.custom[7] = [42.; 4];
    for (input, expected) in [(0.75, 0.75), (-1., 0.), (2., 1.), (f32::NAN, 0.)] {
        world.global_params.baked_lighting_blend = input;
        let base = globals.baseline(&world.global_params).unwrap();
        let sample = eval.evaluate(&base, &[]).unwrap();
        let out = globals.extract(&world.global_params, &sample).unwrap();
        assert_eq!(
            out,
            GlobalRenderParams {
                baked_lighting_blend: expected,
                ..world.global_params
            }
        );
    }
}

#[test]
fn post_process_exposure_and_history_follow_the_final_render_plan() {
    let original = PostProcessSettings {
        taa: true,
        ao: true,
        exposure_mode: ExposureMode::Auto,
        exposure_ev: 1.,
        ..Default::default()
    };
    for (mode, gain) in [
        (ExposureMode::Camera, 1.5),
        (ExposureMode::Manual, 3.),
        (ExposureMode::Auto, 3.),
    ] {
        let s = PostProcessSettings {
            exposure_mode: mode,
            ..original
        };
        let plan = Plan::new(&s, [1280, 720]);
        assert_eq!(s.exposure_gain(1.5), gain);
        assert_eq!(s.exposure_gain(-1.), 0.);
        let reuse = HistoryCompatibility::between(&original, &s);
        assert!(reuse.temporal);
        assert_eq!(reuse.adaptation, plan.exposure);
    }
    let mut current = PostProcessSettings {
        ao_full_res: true,
        fog_density: 0.024,
        exposure_ev: -2.,
        fog_color: [0.2, 0.4, 2.5],
        ..original
    };
    let reuse = HistoryCompatibility::between(&original, &current);
    assert!(reuse.temporal && reuse.adaptation);
    current.ssr = true;
    let reuse = HistoryCompatibility::between(&original, &current);
    assert!(!reuse.temporal && reuse.adaptation);
    let ssr_only = PostProcessSettings {
        taa: false,
        ..current
    };
    assert!(!HistoryCompatibility::between(&current, &ssr_only).temporal);
    assert!(HistoryCompatibility::between(&ssr_only, &ssr_only).temporal);
}

#[test]
fn volume_target_view_blends_global_params_shader_globals_and_custom_post() {
    use crate::{
        application::Application,
        environment::{ShaderGlobalDefault, ShaderGlobalField, ShaderGlobalType, ShaderGlobalsConfig},
        fileloader::{
            cooked::{CookedAsset, SceneAsset},
            ecs_asset::Record,
            material_v2::{MaterialRenderState, ParamValue, ResolvedMaterialV2},
            uid::{ResourceKind, builtin_uids},
            volume::{VolumeAsset, VolumeRegistry, VolumeSource},
        },
        foundation::{ViewId, WorldId},
        scene::{
            Camera, GameView, Name, Pose,
            components::{
                Hierarchy, PostProcessStack, PostProcessStackEntry, Volume, VolumeFalloff,
                VolumeProfileBinding, VolumeShape, VolumeShapeKind,
            },
        },
        volume::{FieldSource, ProfileField},
    };
    use std::collections::BTreeMap;

    let sg_cfg = ShaderGlobalsConfig {
        fields: vec![
            ShaderGlobalField {
                name: "rain_wetness".into(),
                ty: ShaderGlobalType::F32,
                slot: 0,
                components: Some("x".into()),
                default: Some(ShaderGlobalDefault::Scalar(0.1)),
                min: Some(0.0),
                max: Some(1.0),
                display_name: Some("雨湿".into()),
            },
            ShaderGlobalField {
                name: "snow_tint".into(),
                ty: ShaderGlobalType::Color,
                slot: 1,
                components: Some("xyz".into()),
                default: Some(ShaderGlobalDefault::Array(vec![0.2, 0.3, 0.4])),
                min: None,
                max: None,
                display_name: None,
            },
        ],
    };
    let mut reg = VolumeRegistry::builtins();
    reg.register_shader_globals(&sg_cfg).unwrap();

    let cam_post_mat = AssetUid::deterministic("test.post", "camera_vignette");
    let vol_post_mat = AssetUid::deterministic("test.post", "underwater_fx");
    let local_profile_uid = AssetUid::deterministic("test.vol", "local_rain_cave");
    let sg_def = sg_cfg.to_volume_definition().unwrap();

    let profile = Profile {
        uid: local_profile_uid,
        version: 1,
        groups: vec![
            ProfileGroup {
                id: GLOBAL_RENDER_PARAMS.into(),
                type_key: definitions()[8].key.clone(),
                version: 1,
                fields: vec![
                    ProfileField {
                        key: "wind".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Vec4([4.0, 0.0, 2.0, 1.5])),
                    },
                    ProfileField {
                        key: "baked_lighting_blend".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Float(0.75)),
                    },
                ],
            },
            ProfileGroup {
                id: crate::environment::SHADER_GLOBALS_GROUP.into(),
                type_key: sg_def.key.clone(),
                version: sg_def.version,
                fields: vec![
                    ProfileField {
                        key: "rain_wetness".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Float(0.9)),
                    },
                    ProfileField {
                        key: "snow_tint".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Color([0.8, 0.9, 1.0])),
                    },
                ],
            },
            ProfileGroup {
                id: POST_CUSTOM.into(),
                type_key: definitions()[9].key.clone(),
                version: 1,
                fields: vec![
                    ProfileField {
                        key: "material".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Resource(vol_post_mat)),
                    },
                    ProfileField {
                        key: "weight".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Float(0.8)),
                    },
                    ProfileField {
                        key: "tint_override".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Bool(true)),
                    },
                    ProfileField {
                        key: "tint".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Color([0.1, 0.5, 0.9])),
                    },
                    ProfileField {
                        key: "intensity_override".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Bool(true)),
                    },
                    ProfileField {
                        key: "intensity".into(),
                        enabled: true,
                        source: FieldSource::Constant(Value::Float(1.5)),
                    },
                ],
            },
        ],
    };

    // Build scene with a local box volume centered at origin covering [-5..5]
    let mut vol_rec = Record::new(1);
    vol_rec.put(Name("local_rain_volume".into()));
    vol_rec.put(Hierarchy { parent: None, order: 0 });
    vol_rec.put(Pose::default());
    vol_rec.put(Volume {
        enabled: true,
        layer_mask: u32::MAX,
        priority: 10,
        weight: 1.0,
        blend_distance: 0.0,
        falloff: VolumeFalloff::Linear,
    });
    vol_rec.put(VolumeShape {
        kind: VolumeShapeKind::Box,
        half_extents: [5.0, 5.0, 5.0],
        radius: 5.0,
    });
    vol_rec.put(VolumeProfileBinding {
        default_profile: Some(local_profile_uid),
        ..Default::default()
    });

    let mut app = Application::default();
    app.load_scene_asset(
        &SceneAsset {
            entities: vec![vol_rec],
            ..Default::default()
        },
        320,
        200,
    )
    .unwrap();
    app.install_streamed_asset(
        vol_post_mat,
        CookedAsset::Material(ResolvedMaterialV2 {
            shader_uid: AssetUid::deterministic("test.post", "underwater_shader"),
            parent_uid: None,
            lock_static_switches: false,
            effective_compile_key: [0; 32],
            render_state: MaterialRenderState::default(),
            keywords: BTreeMap::new(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
        }),
    );
    app.install_streamed_asset(
        local_profile_uid,
        CookedAsset::Volume(VolumeAsset {
            source: VolumeSource::Profile(profile),
            dependencies: BTreeMap::from([
                (vol_post_mat, ResourceKind::Material),
                (builtin_uids::default_material(), ResourceKind::Material),
            ]),
        }),
    );

    let (view_in, cam_in, view_out, cam_out) = {
        let world = app.worlds.get_mut(&WorldId(1)).unwrap();
        world.global_params.custom[7] = [9.0, 8.0, 7.0, 6.0];
        world.volume_commands().set_registry(reg).unwrap();

        let view_in = world.views[0].id;
        let cam_in = world.views[0].main_camera;
        if let Some(mut cam) = world.ecs.get_mut::<Camera>(cam_in) {
            cam.pose.eye = [0.0, 0.0, 0.0];
            cam.pose.look_at = [0.0, 0.0, -1.0];
        }
        if let Some(mut pose) = world.ecs.get_mut::<Pose>(cam_in) {
            pose.translation = [0.0, 0.0, 0.0];
        }
        world.ecs.entity_mut(cam_in).insert(PostProcessStack {
            entries: vec![
                PostProcessStackEntry {
                    material: cam_post_mat,
                    weight: 0.6,
                    enabled: true,
                },
                PostProcessStackEntry {
                    material: AssetUid::deterministic("test.post", "disabled_fx"),
                    weight: 0.9,
                    enabled: false,
                },
            ],
        });

        let mut c_out = *world.ecs.get::<Camera>(cam_in).unwrap();
        c_out.pose.eye = [100.0, 0.0, 0.0];
        c_out.pose.look_at = [100.0, 0.0, -1.0];
        let cam_out = world
            .ecs
            .spawn((
                Pose {
                    translation: [100.0, 0.0, 0.0],
                    ..Default::default()
                },
                c_out,
            ))
            .id();
        let view_out = ViewId(view_in.0 + 1);
        let viewport = world.views[0].viewport;
        world.views.push(GameView {
            id: view_out,
            world: WorldId(1),
            viewport,
            main_camera: cam_out,
            cameras: vec![cam_out],
            orthographic_height: None,
        });
        (view_in, cam_in, view_out, cam_out)
    };

    app.simulate(0.0).unwrap();
    let world = &app.worlds[&WorldId(1)];
    assert!(
        world.volumes().diagnostics.is_empty(),
        "unexpected volume diagnostics: {:?}",
        world.volumes().diagnostics
    );

    // Inside local Volume: View-scoped global_render_params & shader_globals apply while custom[7] stays intact
    let gp_in = world.volume_global_params(view_in, cam_in).unwrap();
    assert_eq!(gp_in.wind, [4.0, 0.0, 2.0, 1.5]);
    assert!((gp_in.baked_lighting_blend - 0.75).abs() < 1e-5);
    assert!((gp_in.custom[0][0] - 0.9).abs() < 1e-5);
    assert!((gp_in.custom[1][0] - 0.8).abs() < 1e-5);
    assert!((gp_in.custom[1][1] - 0.9).abs() < 1e-5);
    assert!((gp_in.custom[1][2] - 1.0).abs() < 1e-5);
    assert_eq!(gp_in.custom[7], [9.0, 8.0, 7.0, 6.0]);

    // Outside local Volume: falls back cleanly to World defaults + shader_globals defaults
    let gp_out = world.volume_global_params(view_out, cam_out).unwrap();
    assert_eq!(gp_out.wind, GlobalRenderParams::default().wind);
    assert!((gp_out.custom[0][0] - 0.1).abs() < 1e-5);
    assert!((gp_out.custom[1][0] - 0.2).abs() < 1e-5);
    assert_eq!(gp_out.custom[7], [9.0, 8.0, 7.0, 6.0]);

    // Custom post merges Camera PostProcessStack + Volume custom_post (ignoring disabled entries)
    let cp_in = world.volume_custom_post(view_in, cam_in).unwrap();
    assert_eq!(cp_in.len(), 2);
    assert_eq!(cp_in[0].material, cam_post_mat);
    assert!((cp_in[0].weight - 0.6).abs() < 1e-5);
    assert_eq!(cp_in[1].material, vol_post_mat);
    assert!((cp_in[1].weight - 0.8).abs() < 1e-5);
    assert!(cp_in[1]
        .param_overrides
        .iter()
        .any(|(k, v)| k == "tint" && *v == ParamValue::Vec4([0.1, 0.5, 0.9, 1.0])));
    assert!(cp_in[1]
        .param_overrides
        .iter()
        .any(|(k, v)| k == "intensity" && *v == ParamValue::F32(1.5)));

    let cp_out = world.volume_custom_post(view_out, cam_out).unwrap();
    assert!(cp_out.is_empty());
}

#[test]
fn post_process_stack_document_and_v8_column_roundtrip() {
    use crate::{
        fileloader::{
            cooked::CellId,
            ecs_asset::{Document, Record},
            world_format::{
                column_install::PreparedCell,
                columns::{Batch, CellColumns},
            },
        },
        scene::{
            Name,
            components::{
                Hierarchy, Pose, PostProcessStack, PostProcessStackEntry, columns,
            },
        },
    };
    let mat = AssetUid::deterministic("test.post", "stack_mat");
    let stack = PostProcessStack {
        entries: vec![PostProcessStackEntry {
            material: mat,
            weight: 0.75,
            enabled: true,
        }],
    };
    let mut rec = Record::new(1);
    rec.put(Name("post_stack_camera".into()));
    rec.put(Hierarchy { parent: None, order: 0 });
    rec.put(Pose::default());
    rec.put(stack.clone());

    let mut doc = Document {
        format: "falx.ecs".into(),
        kind: "scene".into(),
        version: 2,
        uid: AssetUid::deterministic("test.scene", "post_stack_scene"),
        name: "PostStackScene".into(),
        next_id: 2,
        default_font: None,
        world_partition: None,
        entities: vec![rec],
    };
    doc.normalize().unwrap();
    let roundtrip: PostProcessStack = doc.entities[0].read().unwrap().unwrap();
    assert_eq!(roundtrip, stack);

    // Full v8 Cell binary encode -> PreparedCell::decode -> EcsWorld install roundtrip
    let direct = columns::direct_registry().unwrap();
    let mut col_rec = Record::new(1);
    col_rec.put(Pose::default());
    col_rec.put(stack.clone());
    let batch = Batch::from_records(&direct, &[&col_rec]).unwrap();
    let cell = CellColumns {
        owner: AssetUid::deterministic("world", "post_stack"),
        uid: AssetUid::deterministic("cell", "post_stack"),
        cell_id: CellId::PERSISTENT,
        local_offset: Default::default(),
        name: "post_stack_cell".into(),
        dependencies: Vec::new(),
        shared: Vec::new(),
        batches: vec![batch],
    };
    let raw = cell.encode(&direct).unwrap();
    let prepared = PreparedCell::decode("post_stack_cell", &raw, &direct).unwrap();
    let mut ecs = crate::ecs::EcsWorld::new();
    let _installed = prepared.install(&mut ecs).unwrap();
    let installed: Vec<&PostProcessStack> = ecs.query::<&PostProcessStack>().iter(&ecs).collect();
    assert_eq!(installed, vec![&stack]);

    // Negative / NaN weights must fail validation
    assert!(
        PostProcessStack {
            entries: vec![PostProcessStackEntry {
                material: mat,
                weight: -0.1,
                enabled: true,
            }],
        }
        .validate()
        .is_err()
    );
}

#[test]
fn render_custom_data_document_and_v8_fixed_32b_column_roundtrip() {
    use crate::{
        fileloader::{
            cooked::CellId,
            ecs_asset::{Document, Record},
            world_format::{
                column_install::PreparedCell,
                columns::{Batch, CellColumns},
            },
        },
        scene::{
            Name, RenderCustomData,
            components::{Hierarchy, Pose, RenderCustomDataSpec, columns},
        },
    };
    let custom = RenderCustomData([[0.25, 0.5, 0.75, 1.0], [0.9, 0.1, 0.0, 2.0]]);
    let mut rec_with = Record::new(1);
    rec_with.put(Name("tinted_tree".into()));
    rec_with.put(Hierarchy { parent: None, order: 0 });
    rec_with.put(Pose::default());
    rec_with.put(custom);

    let mut rec_without = Record::new(2);
    rec_without.put(Name("plain_rock".into()));
    rec_without.put(Hierarchy { parent: None, order: 1 });
    rec_without.put(Pose::default());

    let mut doc = Document {
        format: "falx.ecs".into(),
        kind: "scene".into(),
        version: 2,
        uid: AssetUid::deterministic("test.scene", "custom_data_scene"),
        name: "CustomDataScene".into(),
        next_id: 3,
        default_font: None,
        world_partition: None,
        entities: vec![rec_with, rec_without],
    };
    doc.normalize().unwrap();
    let rt: RenderCustomData = doc.entities[0].read().unwrap().unwrap();
    assert_eq!(rt, custom);
    assert!(doc.entities[1].read::<RenderCustomData>().unwrap().is_none());

    // Sparse v8 fixed 32-byte column: entity without component carries 0 column bytes!
    let direct = columns::direct_registry().unwrap();
    let mut col_with = Record::new(1);
    col_with.put(Pose::default());
    col_with.put(custom);
    let mut col_without = Record::new(2);
    col_without.put(Pose::default());
    let batch_with = Batch::from_records(&direct, &[&col_with]).unwrap();
    let batch_without = Batch::from_records(&direct, &[&col_without]).unwrap();
    let cd_col = batch_with
        .columns
        .iter()
        .find(|c| c.key == RenderCustomDataSpec::KEY)
        .expect("missing falx.render_custom_data column");
    assert_eq!(cd_col.data.len(), 32);
    assert!(
        !batch_without
            .columns
            .iter()
            .any(|c| c.key == RenderCustomDataSpec::KEY),
        "entities without RenderCustomData must carry 0 bytes in v8 Cell"
    );

    let cell = CellColumns {
        owner: AssetUid::deterministic("world", "custom_data"),
        uid: AssetUid::deterministic("cell", "custom_data"),
        cell_id: CellId::PERSISTENT,
        local_offset: Default::default(),
        name: "custom_data_cell".into(),
        dependencies: Vec::new(),
        shared: Vec::new(),
        batches: vec![batch_with, batch_without],
    };
    let raw = cell.encode(&direct).unwrap();
    let prepared = PreparedCell::decode("custom_data_cell", &raw, &direct).unwrap();
    let mut ecs = crate::ecs::EcsWorld::new();
    let _installed = prepared.install(&mut ecs).unwrap();
    let installed: Vec<&RenderCustomData> = ecs.query::<&RenderCustomData>().iter(&ecs).collect();
    assert_eq!(installed, vec![&custom]);

    // Non-finite values must be rejected by validation.
    assert!(
        RenderCustomDataSpec {
            slot0: [f32::NAN, 0.0, 0.0, 0.0],
            slot1: [0.0; 4],
        }
        .validate()
        .is_err()
    );
}
