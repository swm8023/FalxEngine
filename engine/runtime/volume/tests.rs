use super::*;
use crate::{environment::WeatherWeights, fileloader::uid::AssetUid};

fn uid(n: u8) -> AssetUid {
    AssetUid([n; 16])
}

fn fog() -> Definition {
    Definition::new(
        TypeKey::Native("engine.fog".into()),
        1,
        vec![FieldDefinition::new("density", Value::Float(0.01))],
    )
}

fn profile(n: u8, source: FieldSource) -> Profile {
    Profile {
        uid: uid(n),
        version: 1,
        groups: vec![ProfileGroup {
            id: "mist".into(),
            type_key: fog().key,
            version: 1,
            fields: vec![ProfileField {
                key: "density".into(),
                enabled: true,
                source,
            }],
        }],
    }
}

fn close(actual: f32, expected: f32) {
    assert!(
        (actual - expected).abs() <= 1e-6,
        "got {actual}, expected {expected}"
    );
}

#[test]
fn forest_and_cave_inherit_each_weather_before_composition() {
    let profiles = [0.004, 0.012, 0.024, 0.002]
        .into_iter()
        .enumerate()
        .map(|(i, x)| profile(i as u8 + 1, FieldSource::Constant(Value::Float(x))))
        .collect::<Vec<_>>();
    let table = CompiledTable::compile(&[fog()], &profiles).unwrap();
    let baseline = table.baseline("mist").unwrap();
    let slot = table.slot::<f32>("mist", "density").unwrap();
    let weather = WeatherWeights::new("sun", [("sun", 3.), ("rain", 1.)]).unwrap();
    let mut cache = TrackCache::default();
    let mut eval = Evaluator::new(&table, &mut cache, 12., &weather)
        .unwrap()
        .traced();
    let global = WeightedSource {
        key: "global",
        weight: 1.,
        default: Some(uid(1)),
        variants: &[("rain", uid(2))],
    };
    let prefix = eval.global_prefix(&baseline, &[global]).unwrap();
    for (forest, cave, expected) in [
        (0., 0., 0.006),
        (0.5, 0., 0.0075),
        (1., 0., 0.009),
        (1., 0.5, 0.0055),
        (1., 1., 0.002),
    ] {
        let local = [
            WeightedSource {
                key: "forest",
                weight: forest,
                default: None,
                variants: &[("rain", uid(3))],
            },
            WeightedSource {
                key: "cave",
                weight: cave,
                default: Some(uid(4)),
                variants: &[],
            },
        ];
        let result = eval.evaluate_from(&prefix, &local).unwrap();
        close(result.read(slot).unwrap(), expected);
        assert!(result.contributed(slot));
        if forest == 0.5 {
            let trace = result.trace(slot).unwrap();
            assert_eq!(trace.branches["sun"].value, Value::Float(0.004));
            assert_eq!(trace.branches["rain"].value, Value::Float(0.018));
        }
    }
    assert_eq!(cache.samples(), 0);
}

#[test]
fn midnight_wraps_and_reuses_the_same_track() {
    let track = Track {
        interpolation: Interpolation::Linear,
        keys: vec![
            Keyframe {
                hour: 1.,
                value: Value::Float(6.),
            },
            Keyframe {
                hour: 23.,
                value: Value::Float(2.),
            },
        ],
    };
    let table = CompiledTable::compile(&[fog()], &[profile(1, FieldSource::Track(track))]).unwrap();
    let baseline = table.baseline("mist").unwrap();
    let slot = table.slot::<f32>("mist", "density").unwrap();
    let weather = WeatherWeights::new("sun", [("sun", 1.), ("rain", 1.)]).unwrap();
    let sources = [WeightedSource {
        key: "global",
        weight: 1.,
        default: Some(uid(1)),
        variants: &[],
    }];
    let mut cache = TrackCache::default();
    for hour in [0., -24., 24.] {
        let result = Evaluator::new(&table, &mut cache, hour, &weather)
            .unwrap()
            .evaluate(&baseline, &sources)
            .unwrap();
        close(result.read(slot).unwrap(), 4.);
        assert!(result.trace(slot).is_none());
    }
    assert_eq!(cache.samples(), 1);
}

fn clear() -> WeatherWeights {
    WeatherWeights::new("sun", [("sun", 1.)]).unwrap()
}

fn source(n: u8, weight: f32) -> WeightedSource<'static> {
    WeightedSource {
        key: "sky",
        weight,
        default: Some(uid(n)),
        variants: &[],
    }
}

fn constant(key: &str, value: Value) -> ProfileField {
    ProfileField {
        key: key.into(),
        enabled: true,
        source: FieldSource::Constant(value),
    }
}

#[test]
fn stable_keys_preserve_sparse_values_and_disabled_edits_for_all_providers() {
    for key in [
        fog().key,
        TypeKey::Native("gameplay::Fog".into()),
        TypeKey::Dynamic(uid(9)),
    ] {
        let mut def = fog();
        def.key = key.clone();
        def.fields.extend([
            FieldDefinition::new("visible", Value::Bool(true)),
            FieldDefinition::new("gain", Value::Float(1.)),
            FieldDefinition::new("extra", Value::Float(2.)),
            FieldDefinition::new("missing", Value::Float(3.)),
        ]);
        def.fields[0].display_name = "Renamed".into();
        def.fields.reverse();
        let mut p = profile(1, FieldSource::Constant(Value::Float(0.)));
        p.groups[0].type_key = key;
        let mut disabled = constant("extra", Value::Float(99.));
        disabled.enabled = false;
        p.groups[0].fields.extend([
            constant("visible", Value::Bool(false)),
            constant("gain", Value::Float(1.)),
            disabled,
        ]);
        let bytes = serde_json::to_vec(&(&def, &p)).unwrap();
        let decoded: (Definition, Profile) = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(decoded, (def, p));
        let (def, p) = decoded;
        let table = CompiledTable::compile(&[def], &[p]).unwrap();
        let density = table.slot::<f32>("mist", "density").unwrap();
        let visible = table.slot::<bool>("mist", "visible").unwrap();
        let extra = table.slot::<f32>("mist", "extra").unwrap();
        let gain = table.slot::<f32>("mist", "gain").unwrap();
        let missing = table.slot::<f32>("mist", "missing").unwrap();
        assert_eq!(table.field_enabled(uid(1), missing).unwrap(), None);
        assert_eq!(table.field_enabled(uid(1), extra).unwrap(), Some(false));
        assert_eq!(table.field_enabled(uid(1), gain).unwrap(), Some(true));
        assert!(table.slot::<i32>("mist", "density").is_err());
        let mut base = table.baseline("mist").unwrap();
        base.set(extra, 10.).unwrap();
        let mut cache = TrackCache::default();
        let weather = clear();
        let mut eval = Evaluator::new(&table, &mut cache, 0., &weather)
            .unwrap()
            .traced();
        let result = eval.evaluate(&base, &[source(1, 1.)]).unwrap();
        assert_eq!(result.read(density), Some(0.));
        assert_eq!(result.read(visible), Some(false));
        assert_eq!(result.read(extra), Some(10.));
        assert!(!result.contributed(extra));
        assert_eq!(
            result.trace(extra).unwrap().branches["sun"].steps[0].outcome,
            Outcome::Disabled
        );
        assert_eq!(
            result.trace(missing).unwrap().branches["sun"].steps[0].outcome,
            Outcome::Inherited
        );
        assert!(result.contributed(gain));
        assert_eq!(result.read(gain.untyped()), Some(Value::Float(1.)));
        let empty = eval.evaluate(&base, &[source(1, 0.)]).unwrap();
        assert!(!empty.contributed(density));
        assert!(!empty.contributed(visible));
    }
}

#[test]
fn group_identity_version_and_generation_guard_slot_access() {
    let p = profile(1, FieldSource::Constant(Value::Float(1.)));
    let mut q = p.clone();
    q.uid = uid(2);
    let mut other = fog();
    other.key = TypeKey::Dynamic(uid(9));
    q.groups[0].type_key = other.key.clone();
    let error = CompiledTable::compile(&[fog(), other], &[p.clone(), q.clone()])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("mist") && error.contains(&uid(2).to_string()),
        "{error}"
    );
    q.groups[0].type_key = fog().key;
    q.groups[0].version = 2;
    let error = CompiledTable::compile(&[fog()], &[q.clone()])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("mist") && error.contains("version"),
        "{error}"
    );
    q.groups[0].version = 1;
    q.groups[0].id = "valley".into();
    let profiles = [p, q];
    let old = CompiledTable::compile(&[fog()], &profiles).unwrap();
    let new = CompiledTable::compile(&[fog()], &profiles).unwrap();
    let old_slot = old.slot::<f32>("mist", "density").unwrap();
    let valley = new.slot::<f32>("valley", "density").unwrap();
    let mut base = new.baseline("mist").unwrap();
    assert!(base.set(old_slot, 1.).is_err());
    assert!(base.set(valley, 1.).is_err());
    let mut cache = TrackCache::default();
    let weather = clear();
    let mut eval = Evaluator::new(&new, &mut cache, 0., &weather).unwrap();
    assert!(eval.evaluate(&old.baseline("mist").unwrap(), &[]).is_err());
    let snap = eval.evaluate(&base, &[source(2, 1.)]).unwrap();
    assert_eq!(snap.read(old_slot), None);
    assert_eq!(snap.read(valley), None);
    assert_eq!(
        snap.read(new.slot::<f32>("mist", "density").unwrap()),
        Some(0.01)
    );
}

fn track(keys: Vec<(f64, Value)>) -> FieldSource {
    FieldSource::Track(Track {
        interpolation: Interpolation::Linear,
        keys: keys
            .into_iter()
            .map(|(hour, value)| Keyframe { hour, value })
            .collect(),
    })
}

#[test]
fn invalid_tracks_locate_asset_group_and_field() {
    for input in [
        track(vec![]),
        track(vec![(0., Value::Float(0.)), (24., Value::Float(1.))]),
        track(vec![(f64::NAN, Value::Float(1.))]),
        track(vec![(1., Value::Float(f32::INFINITY))]),
        track(vec![(1., Value::Bool(false))]),
    ] {
        let error = CompiledTable::compile(&[fog()], &[profile(1, input)])
            .unwrap_err()
            .to_string();
        for part in [uid(1).to_string(), "mist".into(), "density".into()] {
            assert!(error.contains(&part), "{error}");
        }
    }
    let mut disabled = profile(1, track(vec![]));
    disabled.groups[0].fields[0].enabled = false;
    CompiledTable::compile(&[fog()], &[disabled]).unwrap();
}

#[test]
fn integer_is_rounded_once_after_time_space_weather_and_overrides() {
    let mut def = fog();
    def.fields[0] = FieldDefinition::new("density", Value::Int(0));
    let p = profile(1, track(vec![(0., Value::Int(0)), (2., Value::Int(1))]));
    let table = CompiledTable::compile(&[def], &[p]).unwrap();
    let slot = table.slot::<i32>("mist", "density").unwrap();
    let base = table.baseline("mist").unwrap();
    let weather = WeatherWeights::new("sun", [("sun", 1.), ("rain", 1.)]).unwrap();
    let mut cache = TrackCache::default();
    let mut eval = Evaluator::new(&table, &mut cache, 1., &weather).unwrap();
    let result = eval.evaluate(&base, &[source(1, 0.5)]).unwrap();
    assert_eq!(result.read(slot), Some(0));
    let mut layer = table.overrides();
    layer.set("player", 0, 0.4, slot, 1).unwrap();
    let result = eval
        .with_overrides(&layer)
        .evaluate(&base, &[source(1, 0.5)])
        .unwrap();
    assert_eq!(result.read(slot), Some(1)); // 0.25 * 0.6 + 0.4
}

#[test]
fn short_arc_normalized_rotation_hdr_vectors_and_configured_curve() {
    use glam::Quat;
    let turn = 10_f32.to_radians();
    let q = Quat::from_rotation_y(turn);
    for (a, b, expected) in [
        (
            Value::Angle(350_f32.to_radians()),
            Value::Angle(turn),
            Value::Angle(0.),
        ),
        (
            Value::Quaternion((q.inverse() * 2.).to_array()),
            Value::Quaternion((-q).to_array()),
            Value::Quaternion(Quat::IDENTITY.to_array()),
        ),
        (
            Value::Color([2., 4., 6.]),
            Value::Color([4., 6., 10.]),
            Value::Color([3., 5., 8.]),
        ),
        (
            Value::Vec2([1., 2.]),
            Value::Vec2([3., 4.]),
            Value::Vec2([2., 3.]),
        ),
        (
            Value::Vec3([2.; 3]),
            Value::Vec3([4.; 3]),
            Value::Vec3([3.; 3]),
        ),
        (
            Value::Vec4([2.; 4]),
            Value::Vec4([4.; 4]),
            Value::Vec4([3.; 4]),
        ),
    ] {
        let value = a.blend(&b, 0.5).unwrap();
        match value {
            Value::Angle(x) => close(x, 0.),
            Value::Quaternion(x) => close(Quat::from_array(x).dot(Quat::IDENTITY).abs(), 1.),
            _ => assert_eq!(value, expected),
        }
    }
    let mut curve = Track {
        interpolation: Interpolation::Smoothstep,
        keys: vec![Keyframe {
            hour: 0.,
            value: Value::Float(2.),
        }],
    };
    let field = &fog().fields[0];
    assert_eq!(
        curve.compile(field).unwrap().sample(9.).unwrap(),
        Value::Float(2.)
    );
    curve.keys.push(Keyframe {
        hour: 4.,
        value: Value::Float(10.),
    });
    assert_eq!(
        curve.compile(field).unwrap().sample(1.).unwrap(),
        Value::Float(3.25)
    );
}

#[test]
fn discrete_threshold_time_hold_weather_tie_and_resource_readiness() {
    let mut def = fog();
    let mut mode = FieldDefinition::new("mode", Value::Enum("off".into()));
    mode.choices = vec!["off".into(), "a".into(), "b".into()];
    def.fields.extend([
        mode,
        FieldDefinition::new("texture", Value::Resource(uid(5))),
    ]);
    let mut p = profile(1, FieldSource::Constant(Value::Float(1.)));
    p.groups[0].fields.extend([
        ProfileField {
            key: "mode".into(),
            enabled: true,
            source: track(vec![
                (1., Value::Enum("a".into())),
                (23., Value::Enum("b".into())),
            ]),
        },
        constant("texture", Value::Resource(uid(6))),
    ]);
    let table = CompiledTable::compile(&[def], &[p]).unwrap();
    let base = table.baseline("mist").unwrap();
    let mode = table.slot::<String>("mist", "mode").unwrap();
    let tex = table.slot::<AssetUid>("mist", "texture").unwrap();
    let weather = WeatherWeights::new("sun", [("sun", 1.), ("rain", 1.)]).unwrap();
    let mut cache = TrackCache::default();
    let src = WeightedSource {
        key: "rainy",
        weight: 0.5,
        default: None,
        variants: &[("rain", uid(1))],
    };
    let mut eval = Evaluator::new(&table, &mut cache, 0., &weather).unwrap();
    let result = eval.evaluate(&base, &[source(1, 0.49)]).unwrap();
    assert_eq!(result.read(mode).as_deref(), Some("off"));
    assert!(!result.contributed(mode));
    let result = eval.evaluate(&base, &[src]).unwrap();
    assert_eq!(result.read(mode).as_deref(), Some("b"));
    assert_eq!(result.read(tex), Some(uid(5)));
    assert!(!result.contributed(tex));
    let ready = eval
        .with_resources(1, &|id| id == uid(6))
        .evaluate(&base, &[src])
        .unwrap();
    assert_eq!(ready.read(tex), Some(uid(6)));
    assert!(ready.contributed(tex));
}

#[test]
fn overrides_are_ordered_releasable_and_follow_the_live_environment() {
    let table = CompiledTable::compile(
        &[fog()],
        &[profile(
            1,
            track(vec![(0., Value::Float(2.)), (12., Value::Float(6.))]),
        )],
    )
    .unwrap();
    let base = table.baseline("mist").unwrap();
    let slot = table.slot::<f32>("mist", "density").unwrap();
    let mut layers = table.overrides();
    layers.set("view", 10, 1., slot, 8.).unwrap();
    layers.set("zoom", 0, 1., slot, 7.).unwrap();
    layers.set("actor", 0, 1., slot, 3.).unwrap();
    let mut cache = TrackCache::default();
    let mut read = |hour, layers: &Overrides| {
        Evaluator::new(&table, &mut cache, hour, &clear())
            .unwrap()
            .with_overrides(layers)
            .evaluate(&base, &[source(1, 1.)])
            .unwrap()
            .read(slot)
            .unwrap()
    };
    assert_eq!(read(0., &layers), 8.);
    assert!(layers.release("view"));
    assert_eq!(read(12., &layers), 7.);
    layers.set_weight("zoom", 0.).unwrap();
    assert_eq!(read(12., &layers), 3.);
    assert!(layers.release("actor"));
    assert_eq!(read(12., &layers), 6.);
    assert_eq!(cache.samples(), 2);
}

#[test]
fn per_field_variant_selection_applies_weight_once_and_reports_missing_sources() {
    let mut def = fog();
    def.fields
        .push(FieldDefinition::new("far", Value::Float(0.)));
    let mut default = profile(1, FieldSource::Constant(Value::Float(2.)));
    default.groups[0]
        .fields
        .push(constant("far", Value::Float(8.)));
    let mut rain = profile(2, FieldSource::Constant(Value::Float(6.)));
    let mut off = constant("far", Value::Float(100.));
    off.enabled = false;
    rain.groups[0].fields.push(off);
    let table = CompiledTable::compile(&[def], &[default, rain]).unwrap();
    let x = table.slot::<f32>("mist", "density").unwrap();
    let far = table.slot::<f32>("mist", "far").unwrap();
    assert_eq!(table.field_enabled(uid(2), far).unwrap(), Some(false));
    let mut base = table.baseline("mist").unwrap();
    base.set(x, 0.).unwrap();
    let weather = WeatherWeights::new("rain", [("rain", 1.)]).unwrap();
    let mut cache = TrackCache::default();
    let mut eval = Evaluator::new(&table, &mut cache, 3., &weather)
        .unwrap()
        .traced();
    let mixed = WeightedSource {
        variants: &[("rain", uid(2))],
        ..source(1, 0.5)
    };
    let result = eval.evaluate(&base, &[mixed, source(9, 1.)]).unwrap();
    assert_eq!(result.read(x), Some(3.));
    assert_eq!(result.read(far), Some(4.));
    let trace = &result.trace(x).unwrap().branches["rain"].steps;
    assert_eq!(trace[0].origin, Origin::Variant);
    assert_eq!(trace[0].profile, Some(uid(2)));
    assert_eq!(trace[1].outcome, Outcome::ProfileUnavailable);
    assert_eq!(
        result.trace(far).unwrap().branches["rain"].steps[0].origin,
        Origin::Default
    );
    assert!(eval.evaluate(&base, &[source(1, f32::NAN)]).is_err());
}

#[test]
fn angular_weather_uses_sorted_incremental_weights_and_linear_hdr_sums() {
    use glam::Quat;
    let mut def = fog();
    def.fields = vec![
        FieldDefinition::new("heading", Value::Angle(0.)),
        FieldDefinition::new("rotation", Value::Quaternion(Quat::IDENTITY.to_array())),
        FieldDefinition::new("tint", Value::Color([0.; 3])),
    ];
    let a = Quat::from_rotation_x(1.);
    let b = Quat::from_rotation_y(-1.);
    let c = Quat::from_rotation_z(2.);
    let profiles =
        [(1, 170_f32, a, 1.), (2, -170., b, 4.), (3, 120., c, 8.)].map(|(n, deg, q, lum)| {
            let mut p = profile(n, FieldSource::Constant(Value::Float(0.)));
            p.groups[0].fields = vec![
                constant("heading", Value::Angle(deg.to_radians())),
                constant("rotation", Value::Quaternion(q.to_array())),
                constant("tint", Value::Color([lum; 3])),
            ];
            p
        });
    let table = CompiledTable::compile(&[def], &profiles).unwrap();
    let base = table.baseline("mist").unwrap();
    let weather = WeatherWeights::new("a", [("c", 2.), ("b", 1.), ("a", 1.)]).unwrap();
    let sources = [WeightedSource {
        variants: &[("c", uid(3)), ("b", uid(2)), ("a", uid(1))],
        ..source(1, 1.)
    }];
    let mut cache = TrackCache::default();
    let result = Evaluator::new(&table, &mut cache, 0., &weather)
        .unwrap()
        .evaluate(&base, &sources)
        .unwrap();
    let heading = result
        .read(table.slot::<Angle>("mist", "heading").unwrap())
        .unwrap();
    close(heading.0, 150_f32.to_radians());
    let q = result
        .read(table.slot::<Quat>("mist", "rotation").unwrap())
        .unwrap();
    close(q.length(), 1.);
    close(q.dot(a.slerp(b, 0.5).slerp(c, 0.5)).abs(), 1.);
    let color = result
        .read(table.slot::<LinearColor>("mist", "tint").unwrap())
        .unwrap();
    assert_eq!(color.0, [5.25; 3]);
    assert!(table.slot::<[f32; 3]>("mist", "tint").is_err());
    assert!(table.slot::<f32>("mist", "heading").is_err());
}

#[test]
fn stale_prefix_track_and_overrides_cannot_cross_generations() {
    let build = |x| {
        let p = profile(
            1,
            track(vec![(0., Value::Float(x)), (12., Value::Float(0.))]),
        );
        CompiledTable::compile(&[fog()], &[p]).unwrap()
    };
    let old = build(1.);
    let new = build(2.);
    let weather = clear();
    let mut cache = TrackCache::default();
    let sources = [source(1, 1.)];
    let prefix = Evaluator::new(&old, &mut cache, 0., &weather)
        .unwrap()
        .global_prefix(&old.baseline("mist").unwrap(), &sources)
        .unwrap();
    assert!(
        Evaluator::new(&old, &mut cache, 1., &weather)
            .unwrap()
            .evaluate_from(&prefix, &[])
            .is_err()
    );
    assert!(
        Evaluator::new(&old, &mut cache, 0., &weather)
            .unwrap()
            .with_resources(1, &|_| true)
            .evaluate_from(&prefix, &[])
            .is_err()
    );
    let rain = WeatherWeights::new("rain", [("rain", 1.)]).unwrap();
    assert!(
        Evaluator::new(&old, &mut cache, 0., &rain)
            .unwrap()
            .evaluate_from(&prefix, &[])
            .is_err()
    );
    let mut eval = Evaluator::new(&new, &mut cache, 0., &weather).unwrap();
    assert!(eval.evaluate_from(&prefix, &[]).is_err());
    let base = new.baseline("mist").unwrap();
    let snap = eval.evaluate(&base, &sources).unwrap();
    assert_eq!(
        snap.read(new.slot::<f32>("mist", "density").unwrap()),
        Some(2.)
    );
    assert!(
        eval.with_overrides(&old.overrides())
            .evaluate(&base, &[])
            .is_err()
    );
    assert_eq!(cache.samples(), 2);
}

#[test]
fn declared_groups_without_profiles_keep_the_exact_consumer_baseline() {
    let mut def = fog();
    def.fields = vec![FieldDefinition::new("heading", Value::Angle(0.))];
    let table = CompiledTable::compile_with_groups(&[def], &[], &[("sky", &fog().key, 1)]).unwrap();
    let mut base = table.baseline("sky").unwrap();
    let slot = table.slot::<Angle>("sky", "heading").unwrap();
    let initial = Angle(350_f32.to_radians());
    base.set(slot, initial).unwrap();
    let weather = WeatherWeights::new("a", [("a", 1.), ("b", 2.)]).unwrap();
    let mut cache = TrackCache::default();
    let result = Evaluator::new(&table, &mut cache, 0., &weather)
        .unwrap()
        .evaluate(&base, &[])
        .unwrap();
    assert!(!result.contributed(slot));
    assert_eq!(result.read(slot), Some(initial));
}

#[test]
fn schema_checks_identity_duplicates_constraints_and_dynamic_writes() {
    for key in [
        TypeKey::Native("Fog".into()),
        TypeKey::Dynamic(AssetUid::NIL),
    ] {
        assert!(Definition::new(key, 1, fog().fields).validate().is_err());
    }
    let mut def = fog();
    def.fields.push(def.fields[0].clone());
    assert!(def.validate().is_err());
    let mut count = FieldDefinition::new("density", Value::Int(2));
    count.min = Some(0.);
    count.max = Some(5.);
    let def = Definition::new(fog().key, 1, vec![count]);
    let mut p = profile(1, FieldSource::Constant(Value::Int(6)));
    assert!(CompiledTable::compile(std::slice::from_ref(&def), std::slice::from_ref(&p)).is_err());
    p.groups[0].fields = vec![constant("density", Value::Int(0)); 2];
    assert!(CompiledTable::compile(std::slice::from_ref(&def), std::slice::from_ref(&p)).is_err());
    p.groups[0].fields.pop();
    let table = CompiledTable::compile(&[def], &[p]).unwrap();
    let slot = table.slot::<Value>("mist", "density").unwrap();
    let mut base = table.baseline("mist").unwrap();
    assert!(base.set(slot, Value::Bool(false)).is_err());
    let mut overrides = table.overrides();
    assert!(overrides.set("a", 0, 1., slot, Value::Int(-1)).is_err());
    assert!(
        overrides
            .set("b", 0, f32::INFINITY, slot, Value::Int(1))
            .is_err()
    );
    assert!(Value::Resource(AssetUid::NIL).validate().is_err());
    assert!(Value::Quaternion([0.; 4]).validate().is_err());
}

#[test]
fn sample_is_copy_and_slot_and_affine_evaluation_match_full_evaluator() {
    fn assert_copy<T: Copy>() {}
    assert_copy::<super::value::Sample>();
    assert_copy::<AffineSample>();

    let mut def = fog();
    let mut density = FieldDefinition::new("density", Value::Float(0.01));
    density.min = Some(0.);
    density.max = Some(200.);
    let mut tint = FieldDefinition::new("tint", Value::Color([1., 1., 1.]));
    tint.min = Some(0.);
    let mut count = FieldDefinition::new("count", Value::Int(0));
    count.min = Some(0.);
    count.max = Some(100.);
    let mut mode = FieldDefinition::new("mode", Value::Enum("off".into()));
    mode.choices = vec!["off".into(), "low".into(), "high".into()];
    def.fields = vec![density, tint, count, mode];

    let mut p1 = profile(
        1,
        track(vec![(0., Value::Float(10.)), (12., Value::Float(30.))]),
    );
    p1.groups[0].fields.extend([
        constant("tint", Value::Color([0.2, 0.4, 0.8])),
        constant("count", Value::Int(7)),
        ProfileField {
            key: "mode".into(),
            enabled: true,
            source: track(vec![
                (0., Value::Enum("low".into())),
                (12., Value::Enum("high".into())),
            ]),
        },
    ]);
    let mut p2 = profile(2, FieldSource::Constant(Value::Float(80.)));
    p2.groups[0].fields.push(constant("count", Value::Int(20)));
    let mut p3 = profile(3, FieldSource::Constant(Value::Float(50.)));
    p3.groups[0]
        .fields
        .push(constant("tint", Value::Color([1.5, 0.5, 0.25])));

    let table = CompiledTable::compile(&[def], &[p1, p2, p3]).unwrap();
    let density_slot = table.slot::<f32>("mist", "density").unwrap();
    let tint_slot = table.slot::<LinearColor>("mist", "tint").unwrap();
    let count_slot = table.slot::<i32>("mist", "count").unwrap();
    let mode_slot = table.slot::<String>("mist", "mode").unwrap();
    assert!(table.group_has_tracks(density_slot.group()));

    let weather = WeatherWeights::new("sun", [("sun", 0.7), ("rain", 0.3)]).unwrap();
    let globals = [WeightedSource {
        key: "global",
        weight: 0.6,
        default: Some(uid(1)),
        variants: &[("rain", uid(2))],
    }];
    let locals = [WeightedSource {
        key: "local",
        weight: 0.35,
        default: None,
        variants: &[("rain", uid(3))],
    }];
    let mut overrides = table.overrides();
    overrides.set("fx", 1, 0.25, density_slot, 120.).unwrap();
    overrides.set("fx", 1, 0.4, count_slot, 33).unwrap();

    let mut cache_full = TrackCache::default();
    let mut cache_fast = TrackCache::default();

    let affine_density = {
        let mut eval = Evaluator::new(&table, &mut cache_fast, 6., &weather)
            .unwrap()
            .with_overrides(&overrides);
        let prefix = eval
            .affine_global_prefix(density_slot.untyped(), &globals)
            .unwrap();
        eval.evaluate_slot_affine_from(&prefix, &locals).unwrap()
    };
    let affine_tint = Evaluator::new(&table, &mut cache_fast, 6., &weather)
        .unwrap()
        .with_overrides(&overrides)
        .evaluate_slot_affine(tint_slot.untyped(), &[globals[0], locals[0]])
        .unwrap();
    let affine_count = Evaluator::new(&table, &mut cache_fast, 6., &weather)
        .unwrap()
        .with_overrides(&overrides)
        .evaluate_slot_affine(count_slot.untyped(), &[globals[0], locals[0]])
        .unwrap();

    for (base_d, base_t, base_c) in [
        (0.5_f32, [0.1_f32, 0.2, 0.3], 1_i32),
        (45.0, [2.0, 1.5, 0.5], 50),
        (199.0, [0.0, 0.0, 0.0], 99),
    ] {
        let mut base = table.baseline("mist").unwrap();
        base.set(density_slot, base_d).unwrap();
        base.set(tint_slot, LinearColor(base_t)).unwrap();
        base.set(count_slot, base_c).unwrap();
        let expected = Evaluator::new(&table, &mut cache_full, 6., &weather)
            .unwrap()
            .with_overrides(&overrides)
            .evaluate(&base, &[globals[0], locals[0]])
            .unwrap();

        let d_val = affine_density
            .apply_to(table.field(density_slot).unwrap(), &Value::Float(base_d))
            .unwrap()
            .unwrap();
        let Value::Float(actual_d) = d_val else {
            panic!("expected float");
        };
        assert!((actual_d - expected.read(density_slot).unwrap()).abs() <= 1e-5);

        let t_val = affine_tint
            .apply_to(table.field(tint_slot).unwrap(), &Value::Color(base_t))
            .unwrap()
            .unwrap();
        let Value::Color(actual_t) = t_val else {
            panic!("expected color");
        };
        let exp_t = expected.read(tint_slot).unwrap().0;
        for j in 0..3 {
            assert!((actual_t[j] - exp_t[j]).abs() <= 1e-5);
        }

        let c_val = affine_count
            .apply_to(table.field(count_slot).unwrap(), &Value::Int(base_c))
            .unwrap()
            .unwrap();
        assert_eq!(c_val, Value::Int(expected.read(count_slot).unwrap()));

        let slot_mode = {
            let mut eval = Evaluator::new(&table, &mut cache_fast, 6., &weather)
                .unwrap()
                .with_overrides(&overrides);
            let pfx = eval
                .slot_global_prefix(mode_slot.untyped(), &Value::Enum("off".into()), &globals)
                .unwrap();
            eval.evaluate_slot_from(&pfx, &locals).unwrap()
        };
        assert_eq!(
            slot_mode.read::<String>(),
            expected.read(mode_slot)
        );
        assert_eq!(slot_mode.contributed, expected.contributed(mode_slot));
    }

    // Out-of-range base value is still rejected by AffineSample::apply_to.
    assert!(
        affine_density
            .apply_to(table.field(density_slot).unwrap(), &Value::Float(-5.))
            .is_err()
    );
    // Non-linear slot rejects affine evaluation.
    assert!(
        Evaluator::new(&table, &mut cache_fast, 6., &weather)
            .unwrap()
            .evaluate_slot_affine(mode_slot.untyped(), &globals)
            .is_err()
    );
}

#[test]
fn traced_slot_filters_traces_to_requested_field_while_preserving_all_values() {
    let mut def = fog();
    def.fields.push(FieldDefinition::new("far", Value::Float(10.)));
    let mut p = profile(1, FieldSource::Constant(Value::Float(2.)));
    p.groups[0].fields.push(constant("far", Value::Float(40.)));
    let table = CompiledTable::compile(&[def], &[p]).unwrap();
    let density = table.slot::<f32>("mist", "density").unwrap();
    let far = table.slot::<f32>("mist", "far").unwrap();
    let base = table.baseline("mist").unwrap();
    let weather = clear();
    let mut overrides = table.overrides();
    overrides.set("ov", 0, 0.5, far, 60.).unwrap();
    let mut cache = TrackCache::default();
    let full = Evaluator::new(&table, &mut cache, 0., &weather)
        .unwrap()
        .traced()
        .with_overrides(&overrides)
        .evaluate(&base, &[source(1, 0.5)])
        .unwrap();
    let filtered = Evaluator::new(&table, &mut cache, 0., &weather)
        .unwrap()
        .traced_slot(Some(far.index))
        .with_overrides(&overrides)
        .evaluate(&base, &[source(1, 0.5)])
        .unwrap();
    assert_eq!(filtered.read(density), full.read(density));
    assert_eq!(filtered.read(far), full.read(far));
    assert!(filtered.trace(density).is_none());
    let trace_far = filtered.trace(far).unwrap();
    let full_far = full.trace(far).unwrap();
    assert_eq!(trace_far.baseline, full_far.baseline);
    assert_eq!(trace_far.branches["sun"].value, full_far.branches["sun"].value);
    assert_eq!(trace_far.branches["sun"].steps.len(), full_far.branches["sun"].steps.len());
    assert_eq!(trace_far.overrides.len(), full_far.overrides.len());
}

#[test]
fn compile_with_previous_preserves_layout_generation_on_profile_only_reload() {
    let mut bloom_def = Definition::new(
        TypeKey::Native("engine.bloom".into()),
        1,
        vec![FieldDefinition::new("intensity", Value::Float(0.2))],
    );
    let defs = [fog(), bloom_def.clone()];
    let required = [("mist", &defs[0].key, 1), ("bloom", &defs[1].key, 1)];
    let p1 = profile(1, FieldSource::Constant(Value::Float(0.5)));
    let p2 = profile(2, FieldSource::Constant(Value::Float(0.9)));

    let t1 = CompiledTable::compile_with_previous(&defs, &[p1.clone()], &required, None).unwrap();
    let slot_mist = t1.slot::<f32>("mist", "density").unwrap();
    let slot_bloom = t1.slot::<f32>("bloom", "intensity").unwrap();
    let base_mist = t1.baseline("mist").unwrap();

    // Adding/swapping a profile that only touches existing groups keeps layout_generation!
    let t2 = CompiledTable::compile_with_previous(
        &defs,
        &[p1.clone(), p2.clone()],
        &required,
        Some(&t1),
    )
    .unwrap();
    assert_eq!(t1.layout_generation(), t2.layout_generation());
    assert_ne!(t1.data_revision(), t2.data_revision());
    assert!(t2.field(slot_mist).is_ok());

    let weather = clear();
    let mut cache = TrackCache::default();
    // GlobalPrefix built on t1 must be rejected on t2 due to data_revision mismatch.
    let prefix = Evaluator::new(&t1, &mut cache, 0., &weather)
        .unwrap()
        .global_prefix(&base_mist, &[source(1, 1.)])
        .unwrap();
    assert!(
        Evaluator::new(&t2, &mut cache, 0., &weather)
            .unwrap()
            .evaluate_from(&prefix, &[])
            .is_err()
    );
    // Existing slot & baseline continue working seamlessly on t2.
    let snap = Evaluator::new(&t2, &mut cache, 0., &weather)
        .unwrap()
        .evaluate(&base_mist, &[source(2, 1.)])
        .unwrap();
    close(snap.read(slot_mist).unwrap(), 0.9);

    // group_weather_variants reports true only for groups touched by variant profiles.
    let variants = t2.group_weather_variants([(Some(uid(1)), [uid(2)])]);
    assert!(variants[slot_mist.group().index]);
    assert!(!variants[slot_bloom.group().index]);

    // Modifying a Definition bumps layout_generation.
    bloom_def.fields[0].default = Value::Float(0.5);
    let t3 = CompiledTable::compile_with_previous(
        &[fog(), bloom_def],
        &[p1, p2],
        &required,
        Some(&t2),
    )
    .unwrap();
    assert_ne!(t2.layout_generation(), t3.layout_generation());
    assert!(t3.field(slot_mist).is_err());
}
