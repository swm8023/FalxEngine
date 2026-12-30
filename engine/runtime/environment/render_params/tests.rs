use super::*;
use crate::{
    environment::WeatherWeights,
    fileloader::uid::AssetUid,
    foundation::WorldId,
    render::{ExposureMode, PostProcessSettings, features::post::Plan},
    scene::{GlobalRenderParams, World},
    volume::{
        CompiledTable, Evaluator, FieldSource, Profile, ProfileField, ProfileGroup, TrackCache,
        Value, WeightedSource,
    },
};
use serde_json::{Value as Json, json};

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

#[test]
fn post_process_definition_matches_every_serialized_default() {
    let table = table(&[]);
    let post = table.group_definition(POST_PROCESS).unwrap();
    assert_eq!(post.key, TypeKey::Native("engine.post_process".into()));
    let Json::Object(mut defaults) = json!(PostProcessSettings::default()) else {
        unreachable!()
    };
    assert_eq!(defaults.len(), 72);
    assert_eq!(post.fields.len(), defaults.len());
    for field in &post.fields {
        let key = &field.key;
        let expected = serialized_value(key, &defaults.remove(key).unwrap());
        assert_eq!(field.kind(), expected.kind(), "{key}");
        assert_eq!(field.default, expected, "{key}");
        assert!(!field.semantic.is_empty(), "{key}");
    }
    assert!(defaults.is_empty());
    let mode = table.slot::<String>(POST_PROCESS, "exposure_mode").unwrap();
    let choices = [
        ExposureMode::Camera,
        ExposureMode::Manual,
        ExposureMode::Auto,
    ];
    assert_eq!(json!(table.field(mode).unwrap().choices), json!(choices));
    assert!(table.slot::<[f32; 3]>(POST_PROCESS, "fog_color").is_err());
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
    let post = table.group_definition(POST_PROCESS).unwrap();
    for field in &post.fields {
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
            // Percentile, EV and lens endpoints may independently violate
            // a relationship. The per-field error always takes priority.
            let range_error = s
                .validate()
                .err()
                .is_some_and(|e| e.0.contains("must be in"));
            assert_eq!(range_error, !valid, "{key} = {n}");
        }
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
fn post_process_all_fields_round_trip_through_baseline_and_profile() {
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
    let fields: Vec<_> = custom
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.as_str(), serialized_value(k, v)))
        .collect();
    let profile = Profile {
        uid: AssetUid([1; 16]),
        version: 1,
        groups: vec![group(POST_PROCESS, &fields)],
    };
    let source = WeightedSource {
        key: "global",
        weight: 1.,
        default: Some(profile.uid),
        variants: &[],
    };
    for profiles in [&[][..], &[profile][..]] {
        let from_profile = !profiles.is_empty();
        let table = table(profiles);
        let post = PostProcessSlots::new(&table).unwrap();
        let input = if from_profile { defaults } else { settings };
        let baseline = post.baseline(&input).unwrap();
        let sources = if from_profile {
            std::slice::from_ref(&source)
        } else {
            &[]
        };
        let result = Evaluator::new(&table, &mut TrackCache::default(), 0., &weather())
            .unwrap()
            .traced()
            .evaluate(&baseline, sources)
            .unwrap();
        let output = post.extract(&input, &result, PERSPECTIVE).unwrap();
        assert_eq!(output.settings, settings);
        assert!(output.adjustments.is_empty());
        for (key, value) in &fields {
            let slot = table.slot::<Value>(POST_PROCESS, key).unwrap();
            assert_eq!(result.contributed(slot), from_profile, "{key}");
            assert_eq!(result.read(slot).as_ref(), Some(value), "{key}");
            assert_eq!(
                PostProcessSlots::field_value(&output.settings, key).as_ref(),
                Some(value)
            );
            assert_eq!(
                result.trace(slot).unwrap().baseline,
                serialized_value(key, &json!(input)[key])
            );
            assert_ne!(
                json!(defaults)[key],
                custom[key],
                "expected non-default {key}"
            );
        }
    }
}

#[test]
fn post_process_invalid_pairs_fall_back_independently_and_retain_traces() {
    let base: PostProcessSettings = serde_json::from_value(json!({
        "exposure_mode": "manual", "exposure_ev": 0.86,
        "low_percent": 18., "high_percent": 83., "min_ev": -6., "max_ev": 7.,
        "focal_length": 32., "focus_distance": 0.2, "fog_density": 0.0058
    }))
    .unwrap();
    let globals = GlobalRenderParams {
        wind: [0., 1., 0., 2.],
        baked_lighting_blend: 0.125,
        custom: [[42.; 4]; 8],
    };
    let profile = Profile {
        uid: AssetUid([2; 16]),
        version: 1,
        groups: vec![
            group(
                POST_PROCESS,
                &[
                    ("low_percent", Value::Float(25.)),
                    ("min_ev", Value::Float(1.)),
                    ("focal_length", Value::Float(100.)),
                    ("aperture", Value::Float(1.4)),
                    ("fog_density", Value::Float(0.024)),
                    ("exposure_mode", Value::Enum("auto".into())),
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
    let table = table(&[profile]);
    let post = PostProcessSlots::new(&table).unwrap();
    let world = GlobalRenderSlots::new(&table).unwrap();
    let baseline = post.baseline(&base).unwrap();
    let mut cache = TrackCache::default();
    let weather = weather();
    for invalid in 0..8_u8 {
        let mut overrides = table.overrides();
        let bad_percent = invalid & 1 != 0;
        let bad_ev = invalid & 2 != 0;
        let bad_lens = invalid & 4 != 0;
        if bad_percent {
            overrides
                .set("camera", 1, 1., post.high_percent, 25.)
                .unwrap();
        }
        if bad_ev {
            overrides.set("camera", 1, 1., post.max_ev, -1.).unwrap();
        }
        if bad_lens {
            overrides
                .set("camera", 1, 1., post.focus_distance, 0.1)
                .unwrap();
        }
        let mut eval = Evaluator::new(&table, &mut cache, 0., &weather)
            .unwrap()
            .with_overrides(&overrides)
            .traced();
        let sampled = eval.evaluate(&baseline, &[source]).unwrap();
        let view = post.extract(&base, &sampled, PERSPECTIVE).unwrap();
        let s = view.settings;
        s.validate().unwrap();
        assert_eq!(
            (s.low_percent, s.high_percent),
            if bad_percent { (18., 83.) } else { (25., 83.) }
        );
        assert_eq!(
            (s.min_ev, s.max_ev),
            if bad_ev { (-6., 7.) } else { (1., 7.) }
        );
        assert_eq!(
            (s.focal_length, s.focus_distance),
            if bad_lens { (32., 0.2) } else { (100., 0.2) }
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
            let a = table.slot::<Value>(POST_PROCESS, first).unwrap();
            let b = table.slot::<Value>(POST_PROCESS, second).unwrap();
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
fn post_process_limits_apply_to_each_final_view_after_overrides() {
    let table = table(&[]);
    let post = PostProcessSlots::new(&table).unwrap();
    let base = PostProcessSettings {
        bloom: true,
        ..Default::default()
    };
    let mut overrides = table.overrides();
    for slot in [
        post.taa,
        post.ssr,
        post.dof,
        post.ao,
        post.fog,
        post.motion_blur,
    ] {
        overrides.set("shot", 2, 1., slot, true).unwrap();
    }
    overrides
        .set("shot", 2, 1., post.dust_intensity, 1.)
        .unwrap();
    overrides
        .set("shot", 2, 1., post.exterior_density, 0.4)
        .unwrap();
    let snapshot = Evaluator::new(&table, &mut TrackCache::default(), 0., &weather())
        .unwrap()
        .with_overrides(&overrides)
        .evaluate(&post.baseline(&base).unwrap(), &[])
        .unwrap();
    let normal = PERSPECTIVE;
    let view = |limits| post.extract(&base, &snapshot, limits).unwrap();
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
        let out = view(limits);
        assert_eq!(out.settings, PostProcessSettings::default());
        assert!(out.adjustments[0].fields.contains(&"bloom"));
    }
    let ortho = view(ViewLimits {
        orthographic: true,
        ..normal
    });
    let no_depth = view(ViewLimits {
        sampled_depth: false,
        ..normal
    });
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
    let full = view(normal).settings;
    assert!(full.taa && full.ssr && full.dof && full.fog && full.motion_blur && full.ao);
    assert!(!base.taa);
}

#[test]
fn post_process_an_empty_project_tracks_current_world_values_and_rejects_stale_samples() {
    let compiled = table(&[]);
    let post = PostProcessSlots::new(&compiled).unwrap();
    let globals = GlobalRenderSlots::new(&compiled).unwrap();
    let mut world = World::new(WorldId(1));
    let mut cache = TrackCache::default();
    let weather = weather();
    let mut eval = Evaluator::new(&compiled, &mut cache, 0., &weather).unwrap();
    let legacy: PostProcessSettings = serde_json::from_value(json!({
        "taa": true, "exposure_mode": "manual", "exposure_ev": 0.86,
        "fog": true, "fog_color": [0.052, 0.096, 0.16], "fog_density": 0.0058
    }))
    .unwrap();
    for settings in [
        world.post_process,
        legacy,
        PostProcessSettings {
            focus_distance: 6.,
            ..legacy
        },
    ] {
        world.post_process = settings;
        let base = post.baseline(&world.post_process).unwrap();
        let sample = eval.evaluate(&base, &[]).unwrap();
        let view = post
            .extract(&world.post_process, &sample, PERSPECTIVE)
            .unwrap();
        assert_eq!(view.settings, settings);
        assert_eq!(world.post_process, settings);
        assert!(sample.trace(post.exposure_mode).is_none());
        assert!(globals.extract(&world.global_params, &sample).is_err());
        let replacement = PostProcessSlots::new(&table(&[])).unwrap();
        assert!(
            replacement
                .extract(&settings, &sample, PERSPECTIVE)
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
