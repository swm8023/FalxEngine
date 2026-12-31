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
use std::collections::HashMap;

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
fn post_process_definitions_cover_all_65_volume_fields_and_7_quality_fields() {
    let table = table(&[]);
    let Json::Object(mut defaults) = json!(PostProcessSettings::default()) else {
        unreachable!()
    };
    let Json::Object(quality_defaults) = json!(RenderQualitySettings::default()) else {
        unreachable!()
    };
    assert_eq!(defaults.len(), 72);
    assert_eq!(quality_defaults.len(), 7);
    assert_eq!(PostProcessSlots::ALL_KEYS.len(), 72);

    for (key, value) in &quality_defaults {
        assert_eq!(defaults.remove(key).as_ref(), Some(value), "quality {key}");
    }
    assert_eq!(defaults.len(), 65);

    let expected_counts = [
        (POST_FOG, "engine.post_fog", 10usize),
        (POST_EXPOSURE, "engine.post_exposure", 13),
        (POST_COLOR_GRADING, "engine.post_color_grading", 10),
        (POST_BLOOM, "engine.post_bloom", 5),
        (POST_DOF, "engine.post_dof", 5),
        (POST_LENS, "engine.post_lens", 18),
        (POST_AO, "engine.post_ao", 2),
        (POST_SSR, "engine.post_ssr", 2),
    ];
    let mut total_volume_fields = 0usize;
    for (group_name, type_key, count) in expected_counts {
        assert!(is_post_process_group(group_name));
        let def = table.group_definition(group_name).unwrap();
        assert_eq!(def.key, TypeKey::Native(type_key.into()));
        assert_eq!(def.fields.len(), count, "{group_name}");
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
    assert_eq!(total_volume_fields, 65);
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
    // RenderQualitySettings tolerantly ignores the 65 non-quality keys when deserializing!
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
    overrides.set("shot", 2, 1., post.dof.dof, true).unwrap();
    overrides.set("shot", 2, 1., post.fog.fog, true).unwrap();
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

    for limits in [
        ViewLimits {
            android: true,
            ..normal
        },
        ViewLimits {
            bypass: true,
            ..normal
        },
    ] {
        let out = view(&quality, limits);
        assert_eq!(out.settings, PostProcessSettings::default());
        assert!(out.adjustments[0].fields.contains(&"bloom"));
    }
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
        assert!(!s.taa && !s.ssr && !s.dof && !s.fog && !s.motion_blur);
        assert!(s.bloom);
    }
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
