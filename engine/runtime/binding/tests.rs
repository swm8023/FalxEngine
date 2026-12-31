use super::*;
use crate::{
    ecs::{Component, DetectChanges, EcsWorld, Entity},
    environment::WeatherWeights,
    fileloader::{
        cooked::LightData,
        ecs_asset::{FalxComponent, PersistentId, Record, Registry},
        uid::AssetUid,
    },
    foundation::Result,
    scene::{
        Environment, Light, Pose,
        components::{LightProfile, registry, volume_bindings::{definitions, groups}},
    },
    volume::*,
};
use glam::{EulerRot, Quat};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

fn table(profile: LightProfile) -> CompiledTable {
    CompiledTable::compile(
        &definitions(),
        &[Profile {
            uid: AssetUid([1; 16]),
            version: 1,
            groups: vec![profile.group("Street"), profile.group("Sun")],
        }],
    )
    .unwrap()
}

fn target(field: &str) -> TargetKey {
    TargetKey::new(Light::KEY, field)
}

fn declaration(op: Operation) -> BindingDeclaration {
    let source = if op == Operation::Multiply {
        "intensity_scale"
    } else {
        "intensity"
    };
    BindingDeclaration {
        group: "Street".into(),
        accepted: vec![target("intensity")],
        rules: vec![BindingRule {
            source: source.into(),
            target: target("intensity"),
            operation: op,
            weight: 0.25,
        }],
        ..Default::default()
    }
}

fn install<C: BindingTarget>(
    cache: &mut ProgramCache<C>,
    ecs: &mut EcsWorld,
    entity: Entity,
    table: &CompiledTable,
    entries: &[(Entity, &BindingDeclaration)],
) -> Result<bool> {
    let resolved = resolve(
        table,
        registry(),
        entries.iter().map(|&(owner, declaration)| ActiveBinding {
            owner: BindingOwner {
                entity: owner,
                index: 0,
            },
            sample: SampleId(7),
            declaration,
        }),
    )?;
    cache.install(ecs, entity, table, &resolved)
}

struct TestSampler<'a> {
    table: &'a CompiledTable,
    cache: TrackCache,
    weather: WeatherWeights,
    weight: f32,
    source_default: Option<AssetUid>,
    variants: &'a [(&'a str, AssetUid)],
    slot_calls: usize,
    affine_calls: usize,
}

impl<'a> TestSampler<'a> {
    fn new(table: &'a CompiledTable, weight: f32) -> Self {
        Self {
            table,
            cache: TrackCache::default(),
            weather: WeatherWeights::new("sun", [("sun", 1.)]).unwrap(),
            weight,
            source_default: Some(AssetUid([1; 16])),
            variants: &[],
            slot_calls: 0,
            affine_calls: 0,
        }
    }
}

impl BindingSampler for TestSampler<'_> {
    fn sample_slot(&mut self, req: SlotSampleRequest<'_>, base: &Value) -> Result<SlotSnapshot> {
        assert_eq!(req.sample, SampleId(7));
        self.slot_calls += 1;
        let mut evaluator =
            Evaluator::new(self.table, &mut self.cache, 12., &self.weather)?;
        evaluator.evaluate_slot(
            req.slot,
            base,
            &[WeightedSource {
                key: "global",
                weight: self.weight,
                default: self.source_default,
                variants: self.variants,
            }],
        )
    }

    fn sample_affine(&mut self, req: SlotSampleRequest<'_>) -> Result<AffineSample> {
        assert_eq!(req.sample, SampleId(7));
        self.affine_calls += 1;
        let mut evaluator =
            Evaluator::new(self.table, &mut self.cache, 12., &self.weather)?;
        evaluator.evaluate_slot_affine(
            req.slot,
            &[WeightedSource {
                key: "global",
                weight: self.weight,
                default: self.source_default,
                variants: self.variants,
            }],
        )
    }
}

fn execute_frame<C: BindingTarget>(
    ecs: &mut EcsWorld,
    table: &CompiledTable,
    weight: f32,
) -> Execution {
    let mut sampler = TestSampler::new(table, weight);
    execute::<C>(ecs, &mut sampler)
}

fn lamp(intensity: f32) -> Light {
    Light(LightData {
        intensity,
        ..LightData::default()
    })
}

fn intensity(ecs: &EcsWorld, entity: Entity) -> f32 {
    ecs.get::<Resolved<Light>>(entity).unwrap().0.0.intensity
}

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 1e-5, "{actual} != {expected}");
}

#[test]
fn street_lamps_share_one_program_never_accumulate_and_save_only_the_base() {
    let profile = LightProfile {
        intensity_scale: 0.6,
        ..Default::default()
    };
    let table = table(profile);
    let mut ecs = EcsWorld::new();
    let a = ecs.spawn((PersistentId(1), lamp(100.))).id();
    let b = ecs.spawn((PersistentId(2), lamp(200.))).id();
    let before = Record::capture(&ecs, a).unwrap();
    let mut cache = ProgramCache::<Light>::default();
    let decl = declaration(Operation::Multiply);
    for entity in [a, b] {
        assert!(install(&mut cache, &mut ecs, entity, &table, &[(entity, &decl)]).unwrap());
        assert!(!install(&mut cache, &mut ecs, entity, &table, &[(entity, &decl)]).unwrap());
    }
    assert_eq!(cache.len(), 1);
    let frame = execute_frame::<Light>(&mut ecs, &table, 1.);
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(frame.writes, 2);
    close(intensity(&ecs, a), 60.);
    close(intensity(&ecs, b), 120.);
    ecs.clear_trackers();
    let frame = execute_frame::<Light>(&mut ecs, &table, 1.);
    assert_eq!((frame.writes, frame.removed), (0, 0));
    assert!(
        !ecs.entity(a)
            .get_ref::<Resolved<Light>>()
            .unwrap()
            .is_changed()
    );
    close(intensity(&ecs, a), 60.);
    close(intensity(&ecs, b), 120.);
    assert_eq!(Record::capture(&ecs, a).unwrap(), before);
    assert_eq!(ecs.get::<Light>(b), Some(&lamp(200.)));
    ecs.get_mut::<Light>(a).unwrap().0.intensity = 50.;
    assert_eq!(execute_frame::<Light>(&mut ecs, &table, 1.).writes, 1);
    close(intensity(&ecs, a), 30.);
    let frame = execute_frame::<Light>(&mut ecs, &table, 0.);
    assert_eq!((frame.writes, frame.removed), (0, 2));
    assert!(ecs.get::<Resolved<Light>>(a).is_none());
    assert!(ecs.get::<Resolved<Light>>(b).is_none());
    assert_eq!(ecs.get::<Light>(a), Some(&lamp(50.)));
}

#[test]
fn all_operations_use_their_own_weather_baseline_and_only_one_spatial_weight() {
    let table = table(LightProfile {
        intensity: 40.,
        intensity_scale: 0.6,
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let e = ecs.spawn(lamp(100.)).id();
    let mut cache = ProgramCache::<Light>::default();
    for (op, middle, full) in [
        (Operation::Override, 70., 40.),
        (Operation::Multiply, 80., 60.),
        (Operation::Add, 120., 140.),
        (Operation::Lerp, 92.5, 85.),
    ] {
        install(&mut cache, &mut ecs, e, &table, &[(e, &declaration(op))]).unwrap();
        for (weight, expected) in [(0.5, middle), (1., full)] {
            let frame = execute_frame::<Light>(&mut ecs, &table, weight);
            assert!(frame.errors.is_empty(), "{:?}", frame.errors);
            close(intensity(&ecs, e), expected);
        }
        let frame = execute_frame::<Light>(&mut ecs, &table, 0.);
        assert_eq!((frame.writes, frame.removed), (0, 1));
        assert!(ecs.get::<Resolved<Light>>(e).is_none());
        assert_eq!(ecs.get::<Light>(e), Some(&lamp(100.)));
    }
    let mut lerp = declaration(Operation::Lerp);
    lerp.rules[0].weight = 2.;
    install(&mut cache, &mut ecs, e, &table, &[(e, &lerp)]).unwrap();
    assert_eq!(execute_frame::<Light>(&mut ecs, &table, 0.5).writes, 1);
    close(intensity(&ecs, e), 70.);
    lerp.rules[0].weight = -1.;
    install(&mut cache, &mut ecs, e, &table, &[(e, &lerp)]).unwrap();
    assert_eq!(execute_frame::<Light>(&mut ecs, &table, 1.).removed, 1);
    lerp.rules[0].weight = f32::NAN;
    assert!(install(&mut cache, &mut ecs, e, &table, &[(e, &lerp)]).is_err());
}

#[test]
fn native_and_dynamic_sources_use_identical_slots_and_authorized_members() {
    let profile = LightProfile {
        intensity: 11.,
        color: LinearColor([2., 3., 4.]),
        ..Default::default()
    };
    let metadata = registry().get(Light::KEY).unwrap();
    assert_eq!(metadata.targets.len(), 2);
    assert_eq!(metadata.targets, Light::TARGETS);
    assert_eq!(
        registry().target(Light::KEY, "intensity").unwrap().min,
        Some(0.)
    );
    assert!(registry().target(Light::KEY, "range").is_err());
    let src: SourceField<LightProfile, f32> = LightProfile::INTENSITY;
    let dst: TargetField<Light, f32> = Light::INTENSITY;
    let rule = LightProfile::INTENSITY_SCALE
        .bind(Light::INTENSITY, Operation::Multiply, 0.25)
        .unwrap();
    assert_eq!(rule, declaration(Operation::Multiply).rules[0]);
    assert!(
        LightProfile::INTENSITY_SCALE
            .bind(Light::INTENSITY, Operation::Add, 1.)
            .is_err()
    );
    let mut light = lamp(33.);
    (dst.write)(&mut light, (src.read)(&profile));
    assert_eq!(light.0.intensity, 11.);
    assert_eq!((dst.read)(&light), 11.);

    let table = table(profile);
    let typed = src.slot(&table, "Street").unwrap();
    assert_eq!(
        typed.untyped(),
        table.slot::<Value>("Street", "intensity").unwrap()
    );
    let mut definition = definitions().pop().unwrap();
    definition.key = TypeKey::Dynamic(AssetUid([2; 16]));
    definition.fields.reverse();
    let mut group = profile.group("Street");
    group.type_key = definition.key.clone();
    let dynamic = CompiledTable::compile(
        &[definition],
        &[Profile {
            uid: AssetUid([1; 16]),
            version: 1,
            groups: vec![group],
        }],
    )
    .unwrap();
    assert!(src.slot(&dynamic, "Street").is_err());
    let mut ecs = EcsWorld::new();
    let e = ecs.spawn(lamp(100.)).id();
    let mut cache = ProgramCache::<Light>::default();
    let decl = BindingDeclaration {
        group: "Street".into(),
        accepted: vec![target("color"), target("intensity")],
        ..Default::default()
    };
    for (i, layout) in [&table, &dynamic].into_iter().enumerate() {
        assert!(install(&mut cache, &mut ecs, e, layout, &[(e, &decl)]).unwrap());
        assert_eq!(cache.len(), 1);
        let stats = execute_frame::<Light>(&mut ecs, layout, 1.);
        assert_eq!(stats.writes, usize::from(i == 0));
        let out = ecs.get::<Resolved<Light>>(e).unwrap();
        assert_eq!(out.0.0.intensity, 11.);
        assert_eq!(out.0.0.color, profile.color.0);
    }
    let stale = execute_frame::<Light>(&mut ecs, &table, 1.);
    assert_eq!(stale.errors.len(), 1);
    assert!(ecs.get::<Resolved<Light>>(e).is_none());
}

#[test]
fn preview_acceptance_disabled_fields_and_manual_rules_survive_compaction() {
    let mut definition = definitions().pop().unwrap();
    let color = definition.fields.remove(
        definition
            .fields
            .iter()
            .position(|f| f.key == "color")
            .unwrap(),
    );
    let mut decl = BindingDeclaration {
        group: "Street".into(),
        ..Default::default()
    };
    assert_eq!(
        decl.preview(&definition, registry(), Light::KEY).unwrap(),
        [target("intensity")]
    );
    decl.accept(&definition, registry(), target("intensity"))
        .unwrap();
    assert!(
        decl.accept(&definition, registry(), target("range"))
            .is_err()
    );
    definition.fields.push(color);
    definition.fields.reverse();
    definition.version += 1;
    definition.display_name = "renamed".into();
    let table = CompiledTable::compile_with_groups(
        &[definition.clone()],
        &[],
        &[("Street", &definition.key, definition.version)],
    )
    .unwrap();
    let active = |decl: &BindingDeclaration| {
        resolve(
            &table,
            registry(),
            [ActiveBinding {
                owner: 99,
                sample: 0,
                declaration: decl,
            }],
        )
        .unwrap()
    };
    assert_eq!(
        decl.preview(&definition, registry(), Light::KEY).unwrap(),
        [target("color")]
    );
    assert_eq!(active(&decl).fields.len(), 1);
    decl.accept(&definition, registry(), target("color"))
        .unwrap();
    assert_eq!(active(&decl).fields.len(), 2);
    decl.disabled.push(target("color"));
    decl.rules = declaration(Operation::Multiply).rules;
    let effective = active(&decl);
    assert_eq!(effective.fields.len(), 1);
    assert_eq!(effective.fields[0].mapping.rule.source, "intensity_scale");
    assert!(effective.fields[0].mapping.explicit);
    let binding = VolumeBinding {
        declarations: vec![decl],
    };
    let mut row = Record::new(1);
    row.put(binding.clone());
    let data = row.components.get_mut(VolumeBinding::KEY).unwrap();
    *data = (registry().get(VolumeBinding::KEY).unwrap().compact)(data).unwrap();
    assert_eq!(row.require::<VolumeBinding>().unwrap(), binding);
    let mut ecs = EcsWorld::new();
    let entity = ecs.spawn_empty().id();
    row.install(&mut ecs, entity).unwrap();
    assert_eq!(
        Record::capture(&ecs, entity)
            .unwrap()
            .require::<VolumeBinding>()
            .unwrap(),
        binding
    );
}

#[test]
fn validation_rejects_wrong_type_semantics_units_authority_and_operations() {
    let table = table(LightProfile::default());
    for (src, dst, op, reason) in [
        (
            "intensity",
            target("color"),
            Operation::Override,
            "value types",
        ),
        (
            "intensity",
            target("range"),
            Operation::Override,
            "unauthorized",
        ),
        (
            "intensity_scale",
            target("intensity"),
            Operation::Add,
            "operation",
        ),
        (
            "rotation",
            TargetKey::new(Pose::KEY, "rotation"),
            Operation::Add,
            "operation",
        ),
    ] {
        let mut decl = declaration(op);
        decl.rules[0].source = src.into();
        decl.rules[0].target = dst;
        let err = resolve(
            &table,
            registry(),
            [ActiveBinding {
                owner: "Owner",
                sample: (),
                declaration: &decl,
            }],
        )
        .unwrap_err();
        assert!(
            err.0.contains(reason)
                && err.0.contains("Owner")
                && err.0.contains(&decl.rules[0].target.field),
            "{err}"
        );
    }
    let mut field = LightProfile::ROTATION.definition(&LightProfile::default());
    field.unit = "deg".into();
    assert!(
        Pose::ROTATION
            .meta
            .check(&field, Operation::Override)
            .is_err()
    );
    let mut direction = FieldDefinition::new("color", Value::Vec3([1., 0., 0.]));
    direction.semantic = "linear_rgb".into();
    assert!(
        Light::COLOR
            .meta
            .check(&direction, Operation::Override)
            .is_err()
    );
    let mut definition = definitions().pop().unwrap();
    definition
        .fields
        .iter_mut()
        .find(|f| f.key == "intensity")
        .unwrap()
        .semantic = "distance".into();
    let candidates = BindingDeclaration::default()
        .preview(&definition, registry(), Light::KEY)
        .unwrap();
    assert_eq!(candidates, [target("color")]);
}

#[test]
fn equal_owners_share_a_write_and_ambiguity_recovers_per_field() {
    let table = table(LightProfile {
        intensity: 7.,
        intensity_scale: 0.6,
        color: LinearColor([3.; 3]),
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let e = ecs.spawn(lamp(100.)).id();
    let other = ecs.spawn_empty().id();
    let a = declaration(Operation::Multiply);
    let b = declaration(Operation::Add);
    let automatic = BindingDeclaration {
        group: "Street".into(),
        accepted: vec![target("color"), target("intensity")],
        ..Default::default()
    };
    let active = |owner, sample, declaration| ActiveBinding {
        owner,
        sample,
        declaration,
    };
    for input in [
        [active("local", 1, &a), active("global", 1, &b)],
        [active("global", 1, &b), active("local", 1, &a)],
        [active("local", 1, &a), active("global", 2, &a)],
    ] {
        let resolved = resolve(&table, registry(), input).unwrap();
        assert!(resolved.fields.is_empty());
        let error = resolved.check_conflicts().unwrap_err();
        for context in ["intensity", "local", "global"] {
            assert!(error.0.contains(context), "{error}");
        }
    }

    let mut cache = ProgramCache::<Light>::default();
    install(&mut cache, &mut ecs, e, &table, &[(e, &a), (other, &a)]).unwrap();
    assert!(!install(&mut cache, &mut ecs, e, &table, &[(other, &a), (e, &a)]).unwrap());
    assert_eq!(
        ecs.get::<Bound<Light>>(e).unwrap().routes()[0].owners.len(),
        2
    );
    let run = |ecs: &mut EcsWorld| execute_frame::<Light>(ecs, &table, 1.);
    assert_eq!(run(&mut ecs).writes, 1);
    close(intensity(&ecs, e), 60.);
    install(&mut cache, &mut ecs, e, &table, &[(other, &a)]).unwrap();
    assert_eq!(run(&mut ecs).writes, 0);
    close(intensity(&ecs, e), 60.);

    install(
        &mut cache,
        &mut ecs,
        e,
        &table,
        &[(e, &automatic), (other, &a), (e, &b)],
    )
    .unwrap();
    assert_eq!(run(&mut ecs).writes, 1);
    close(intensity(&ecs, e), 100.);
    assert_eq!(ecs.get::<Resolved<Light>>(e).unwrap().0.0.color, [3.; 3]);
    install(
        &mut cache,
        &mut ecs,
        e,
        &table,
        &[(other, &a), (e, &automatic)],
    )
    .unwrap();
    assert_eq!(run(&mut ecs).writes, 1);
    close(intensity(&ecs, e), 60.);
    install(&mut cache, &mut ecs, e, &table, &[]).unwrap();
    assert_eq!(run(&mut ecs).removed, 1);
    assert!(ecs.get::<Resolved<Light>>(e).is_none() && ecs.get::<Bound<Light>>(e).is_none());

    install(&mut cache, &mut ecs, e, &table, &[(e, &automatic)]).unwrap();
    assert_eq!(run(&mut ecs).writes, 1);
    ecs.entity_mut(e).remove::<Light>();
    assert_eq!(run(&mut ecs).removed, 1);
    assert!(ecs.get::<Resolved<Light>>(e).is_none() && ecs.get::<Bound<Light>>(e).is_none());
}

#[test]
fn cross_component_rules_use_independent_bases_and_fixed_axis_rotation() {
    let rotation = Quat::from_euler(EulerRot::XYZEx, 0.5, -0.6, 1.);
    let table = table(LightProfile {
        intensity: 12.,
        rotation,
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let base = Pose {
        rotation: [-0.2, 0.3, 0.4],
        ..Default::default()
    };
    let env = Environment {
        skybox_intensity: 2.,
        ambient_intensity: 6.,
        ..Default::default()
    };
    let e = ecs.spawn((env, base)).id();
    let mut decl = BindingDeclaration {
        group: "Sun".into(),
        ..Default::default()
    };
    for field in ["skybox_intensity", "ambient_intensity"] {
        decl.rules.push(BindingRule {
            source: "intensity".into(),
            target: TargetKey::new(Environment::KEY, field),
            operation: Operation::Override,
            weight: 1.,
        });
    }
    decl.accept(
        table.group_definition("Sun").unwrap(),
        registry(),
        TargetKey::new(Pose::KEY, "rotation"),
    )
    .unwrap();
    install(
        &mut ProgramCache::<Pose>::default(),
        &mut ecs,
        e,
        &table,
        &[(e, &decl)],
    )
    .unwrap();
    install(
        &mut ProgramCache::<Environment>::default(),
        &mut ecs,
        e,
        &table,
        &[(e, &decl)],
    )
    .unwrap();
    assert_eq!(
        execute_frame::<Environment>(&mut ecs, &table, 0.5).writes,
        1
    );
    let output = &ecs.get::<Resolved<Environment>>(e).unwrap().0;
    close(output.skybox_intensity, 7.);
    close(output.ambient_intensity, 9.);
    assert_eq!(ecs.get::<Environment>(e), Some(&env));
    assert_eq!(execute_frame::<Pose>(&mut ecs, &table, 0.5).writes, 1);
    let output = &ecs.get::<Resolved<Pose>>(e).unwrap().0;
    let expected = Quat::from_euler(EulerRot::XYZEx, -0.2, 0.3, 0.4).slerp(rotation, 0.5);
    let point = glam::Vec3::new(0.1, 2., -1.);
    assert!((expected * point).abs_diff_eq(output.rotate(point.to_array()).into(), 1e-5));
    assert_eq!(ecs.get::<Pose>(e), Some(&base));
}

#[test]
fn invalid_result_revokes_whole_component_and_preserves_other_entities() {
    let table = table(LightProfile {
        intensity_scale: 0.6,
        color: LinearColor([4.; 3]),
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let mut cache = ProgramCache::<Light>::default();
    let mut decl = declaration(Operation::Multiply);
    decl.accepted.push(target("color"));
    let a = ecs.spawn(lamp(100.)).id();
    let b = ecs.spawn(lamp(200.)).id();
    for e in [a, b] {
        install(&mut cache, &mut ecs, e, &table, &[(e, &decl)]).unwrap();
    }
    assert_eq!(execute_frame::<Light>(&mut ecs, &table, 1.).writes, 2);
    ecs.get_mut::<Light>(a).unwrap().0.intensity = -1.;
    let stats = execute_frame::<Light>(&mut ecs, &table, 1.);
    assert_eq!(stats.errors.len(), 1);
    assert_eq!(stats.errors[0].0, a);
    assert!(stats.errors[0].1.0.contains("intensity"));
    assert_eq!(stats.removed, 1);
    assert!(ecs.get::<Resolved<Light>>(a).is_none());
    close(intensity(&ecs, b), 120.);
    ecs.get_mut::<Light>(a).unwrap().0.intensity = 100.;
    ecs.get_mut::<Light>(a).unwrap().0.inner_cone = 1.2;
    let stats = execute_frame::<Light>(&mut ecs, &table, 1.);
    assert_eq!(stats.errors.len(), 1);
    assert_eq!(stats.writes, 0);
}

#[test]
fn same_mapping_keeps_both_manual_and_automatic_owners_in_either_order() {
    let table = table(LightProfile::default());
    let mut automatic = declaration(Operation::Override);
    automatic.rules.clear();
    let mut manual = declaration(Operation::Override);
    manual.accepted.clear();
    for (first, second) in [(&automatic, &manual), (&manual, &automatic)] {
        let result = resolve(
            &table,
            registry(),
            [
                ActiveBinding {
                    owner: 1,
                    sample: 0,
                    declaration: first,
                },
                ActiveBinding {
                    owner: 2,
                    sample: 0,
                    declaration: second,
                },
            ],
        )
        .unwrap();
        assert_eq!(result.fields.len(), 1);
        assert_eq!(result.fields[0].owners, [1, 2]);
        assert!(result.fields[0].mapping.explicit);
    }
}

#[test]
fn sparse_weather_uses_each_control_baseline_before_the_final_operation() {
    let table = table(LightProfile {
        intensity: 40.,
        intensity_scale: 0.6,
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let e = ecs.spawn(lamp(100.)).id();
    let mut cache = ProgramCache::<Light>::default();
    let weather = WeatherWeights::new("sun", [("sun", 3.), ("rain", 1.)]).unwrap();
    let mut tracks = TrackCache::default();
    let mut evaluator = Evaluator::new(&table, &mut tracks, 12., &weather)
        .unwrap()
        .traced();
    for (op, expected) in [
        (Operation::Override, 85.),
        (Operation::Multiply, 90.),
        (Operation::Add, 110.),
        (Operation::Lerp, 96.25),
    ] {
        install(&mut cache, &mut ecs, e, &table, &[(e, &declaration(op))]).unwrap();
        let mut sampler = TestSampler {
            table: &table,
            cache: TrackCache::default(),
            weather: weather.clone(),
            weight: 1.,
            source_default: None,
            variants: &[("rain", AssetUid([1; 16]))],
            slot_calls: 0,
            affine_calls: 0,
        };
        let stats = execute::<Light>(&mut ecs, &mut sampler);
        assert!(stats.errors.is_empty(), "{:?}", stats.errors);
        close(intensity(&ecs, e), expected);
        // Also verify cold-path inspect still reports the exact per-op baseline.
        let expected_initial = match op {
            Operation::Multiply => 1.,
            Operation::Add => 0.,
            _ => 100.,
        };
        let base = ecs.get::<Light>(e).unwrap();
        ecs.get::<Bound<Light>>(e)
            .unwrap()
            .inspect(e, base, |req| {
                let result = evaluator.evaluate(
                    req.baseline,
                    &[WeightedSource {
                        key: "local",
                        weight: 1.,
                        default: None,
                        variants: &[("rain", AssetUid([1; 16]))],
                    }],
                )?;
                let trace = result.trace(req.slot).unwrap();
                assert_eq!(trace.baseline, Value::Float(expected_initial));
                assert_eq!(trace.branches["sun"].value, trace.baseline);
                Ok(std::sync::Arc::new(result))
            })
            .unwrap();
    }
}

#[test]
fn built_in_group_hints_validate_and_linear_color_multiply_is_component_wise() {
    let definitions = definitions();
    let defaults = CompiledTable::compile_with_groups(&definitions, &[], &groups()).unwrap();
    let light = defaults.group_definition("Light").unwrap();
    assert_eq!(light.key, LightProfile::type_key());
    for field in &light.fields {
        let hint = field.targets.first().unwrap();
        let meta = registry().target(&hint.component, &hint.field).unwrap();
        meta.check(field, hint.operation.unwrap()).unwrap();
    }
    let table = table(LightProfile {
        color: LinearColor([0., 0.5, 2.]),
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let mut base = lamp(3.);
    base.0.color = [2., 8., 4.];
    let entity = ecs.spawn(base).id();
    let decl = BindingDeclaration {
        group: "Street".into(),
        rules: vec![
            LightProfile::COLOR
                .bind(Light::COLOR, Operation::Multiply, 1.)
                .unwrap(),
        ],
        ..Default::default()
    };
    install(
        &mut ProgramCache::<Light>::default(),
        &mut ecs,
        entity,
        &table,
        &[(entity, &decl)],
    )
    .unwrap();
    let stats = execute_frame::<Light>(&mut ecs, &table, 0.5);
    assert_eq!(stats.writes, 1);
    assert_eq!(
        ecs.get::<Resolved<Light>>(entity).unwrap().0.0.color,
        [1., 6., 6.]
    );
    assert_eq!(ecs.get::<Light>(entity), Some(&base));
}

/// Custom BindingTarget registered dynamically into TargetRegistry without editing binding/ or volume/.
#[derive(Component, FalxComponent, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[component(summary_tick)]
#[falx(key = "test.custom_glow")]
struct CustomGlow {
    #[falx(target, semantic = "intensity", operations = NUMERIC)]
    strength: f32,
}

#[test]
fn custom_binding_target_registers_and_executes_with_dirty_skip_and_in_place_updates() {
    let mut comp_reg = Registry::default();
    comp_reg.register::<CustomGlow>().unwrap();

    let table = table(LightProfile {
        intensity: 40.,
        ..Default::default()
    });
    let mut ecs = EcsWorld::new();
    let e1 = ecs.spawn(CustomGlow { strength: 10. }).id();
    let e2 = ecs.spawn(CustomGlow { strength: 80. }).id();

    let decl = BindingDeclaration {
        group: "Street".into(),
        rules: vec![BindingRule {
            source: "intensity".into(),
            target: TargetKey::new(CustomGlow::KEY, "strength"),
            operation: Operation::Override,
            weight: 1.,
        }],
        ..Default::default()
    };

    let mut targets = TargetRegistry::default();
    targets.register::<CustomGlow>();
    assert_ne!(targets.bit(CustomGlow::KEY), 0);
    assert_eq!(targets.available_mask(&ecs, e1), targets.bit(CustomGlow::KEY));

    for e in [e1, e2] {
        let resolution = resolve(
            &table,
            &comp_reg,
            [ActiveBinding {
                owner: BindingOwner {
                    entity: e,
                    index: 0,
                },
                sample: SampleId(7),
                declaration: &decl,
            }],
        )
        .unwrap();
        let mut installed = 0usize;
        targets.install_mask(
            &mut ecs,
            e,
            &table,
            &resolution,
            targets.bit(CustomGlow::KEY),
            |res| {
                if res.unwrap() {
                    installed += 1;
                }
            },
        );
        assert_eq!(installed, 1);
    }

    // Frame 1: initial run uses affine evaluation for both distinct bases.
    ecs.increment_change_tick();
    let inv_dirty = FrameInvalidation {
        full: true,
        ..Default::default()
    };
    let empty_pts = HashSet::new();
    let mut sampler = TestSampler::new(&table, 0.5);
    let mut writes = 0;
    targets.execute_all(
        &mut ecs,
        &ExecutionContext {
            invalidation: &inv_dirty,
            points_changed: &empty_pts,
        },
        &mut sampler,
        |key, exec| {
            assert_eq!(key, CustomGlow::KEY);
            assert!(exec.errors.is_empty(), "{:?}", exec.errors);
            writes += exec.writes;
        },
    );
    assert_eq!(writes, 2);
    assert_eq!(sampler.affine_calls, 2);
    assert_eq!(sampler.slot_calls, 0);
    close(ecs.get::<Resolved<CustomGlow>>(e1).unwrap().0.strength, 25.);
    close(ecs.get::<Resolved<CustomGlow>>(e2).unwrap().0.strength, 60.);

    // Frame 2: clean static frame skips entire table (0 sampler calls, 0 writes)!
    ecs.increment_change_tick();
    let no_flags = vec![false; table.group_count()];
    let inv_clean = FrameInvalidation {
        full: false,
        animated: &no_flags,
        weather_variants: &no_flags,
        ..Default::default()
    };
    let mut sampler2 = TestSampler::new(&table, 0.5);
    let mut writes2 = 0;
    targets.execute_all(
        &mut ecs,
        &ExecutionContext {
            invalidation: &inv_clean,
            points_changed: &empty_pts,
        },
        &mut sampler2,
        |_, exec| writes2 += exec.writes,
    );
    assert_eq!(writes2, 0);
    assert_eq!(sampler2.affine_calls, 0);

    // Frame 3: editing base CustomGlow on e1 recomputes ONLY e1 in-place on the same frame!
    ecs.increment_change_tick();
    ecs.get_mut::<CustomGlow>(e1).unwrap().strength = 100.;
    let mut sampler3 = TestSampler::new(&table, 0.5);
    let mut writes3 = 0;
    targets.execute_all(
        &mut ecs,
        &ExecutionContext {
            invalidation: &inv_clean,
            points_changed: &empty_pts,
        },
        &mut sampler3,
        |_, exec| writes3 += exec.writes,
    );
    assert_eq!(writes3, 1);
    assert_eq!(sampler3.affine_calls, 1);
    close(ecs.get::<Resolved<CustomGlow>>(e1).unwrap().0.strength, 70.);
    close(ecs.get::<Resolved<CustomGlow>>(e2).unwrap().0.strength, 60.);
}
