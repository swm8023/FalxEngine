use super::*;
use crate::{
    ecs::{DetectChanges, EcsWorld, Entity},
    environment::WeatherWeights,
    fileloader::{
        cooked::LightData,
        ecs_asset::{FalxComponent, PersistentId, Record},
        uid::AssetUid,
    },
    foundation::{Result, Transform},
    scene::{Environment, Light, LocalTransform, components::registry},
    volume::*,
};
use glam::{EulerRot, Quat};
use std::sync::Arc;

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

fn execute_frame<C: BindingTarget>(
    ecs: &mut EcsWorld,
    table: &CompiledTable,
    weight: f32,
    modulate: impl FnMut(Entity, &mut C) -> Result<bool>,
) -> Execution {
    let mut cache = TrackCache::default();
    let weather = WeatherWeights::new("sun", [("sun", 1.)]).unwrap();
    let mut evaluator = Evaluator::new(table, &mut cache, 12., &weather).unwrap();
    execute(
        ecs,
        |req| {
            assert_eq!(req.sample, SampleId(7));
            evaluator
                .evaluate(
                    req.baseline,
                    &[WeightedSource {
                        key: "global",
                        weight,
                        default: Some(AssetUid([1; 16])),
                        variants: &[],
                    }],
                )
                .map(Arc::new)
        },
        modulate,
    )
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
    let switch = |entity, light: &mut Light| {
        if entity == a {
            light.0.intensity *= 0.5;
        }
        Ok(entity == a)
    };
    let frame = execute_frame(&mut ecs, &table, 1., switch);
    assert!(frame.errors.is_empty(), "{:?}", frame.errors);
    assert_eq!(frame.writes, 2);
    close(intensity(&ecs, a), 30.);
    close(intensity(&ecs, b), 120.);
    ecs.clear_trackers();
    let frame = execute_frame(&mut ecs, &table, 1., switch);
    assert_eq!((frame.writes, frame.removed), (0, 0));
    assert!(
        !ecs.entity(a)
            .get_ref::<Resolved<Light>>()
            .unwrap()
            .is_changed()
    );
    close(intensity(&ecs, a), 30.);
    close(intensity(&ecs, b), 120.);
    assert_eq!(Record::capture(&ecs, a).unwrap(), before);
    assert_eq!(ecs.get::<Light>(b), Some(&lamp(200.)));
    ecs.get_mut::<Light>(a).unwrap().0.intensity = 50.;
    assert_eq!(execute_frame(&mut ecs, &table, 1., switch).writes, 1);
    close(intensity(&ecs, a), 15.);
    let frame = execute_frame(&mut ecs, &table, 0., switch);
    assert_eq!((frame.writes, frame.removed), (1, 1));
    close(intensity(&ecs, a), 25.);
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
            let frame = execute_frame::<Light>(&mut ecs, &table, weight, |_, _| Ok(false));
            assert!(frame.errors.is_empty(), "{:?}", frame.errors);
            close(intensity(&ecs, e), expected);
        }
        let frame = execute_frame::<Light>(&mut ecs, &table, 0., |_, _| Ok(false));
        assert_eq!((frame.writes, frame.removed), (0, 1));
        assert!(ecs.get::<Resolved<Light>>(e).is_none());
        assert_eq!(ecs.get::<Light>(e), Some(&lamp(100.)));
    }
    let mut lerp = declaration(Operation::Lerp);
    lerp.rules[0].weight = 2.;
    install(&mut cache, &mut ecs, e, &table, &[(e, &lerp)]).unwrap();
    assert_eq!(
        execute_frame::<Light>(&mut ecs, &table, 0.5, |_, _| Ok(false)).writes,
        1
    );
    close(intensity(&ecs, e), 70.);
    lerp.rules[0].weight = -1.;
    install(&mut cache, &mut ecs, e, &table, &[(e, &lerp)]).unwrap();
    assert_eq!(
        execute_frame::<Light>(&mut ecs, &table, 1., |_, _| Ok(false)).removed,
        1
    );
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
        let stats = execute_frame::<Light>(&mut ecs, layout, 1., |_, _| Ok(false));
        assert_eq!(stats.writes, usize::from(i == 0));
        let out = ecs.get::<Resolved<Light>>(e).unwrap();
        assert_eq!(out.0.0.intensity, 11.);
        assert_eq!(out.0.0.color, profile.color.0);
    }
    let stale = execute_frame::<Light>(&mut ecs, &table, 1., |_, _| Ok(false));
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
            TargetKey::new(LocalTransform::KEY, "rotation"),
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
        LocalTransform::ROTATION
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
    let run = |ecs: &mut EcsWorld| execute_frame::<Light>(ecs, &table, 1., |_, _| Ok(false));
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
    let base = LocalTransform(Transform {
        rotation: [-0.2, 0.3, 0.4],
        ..Default::default()
    });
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
        TargetKey::new(LocalTransform::KEY, "rotation"),
    )
    .unwrap();
    install(
        &mut ProgramCache::<LocalTransform>::default(),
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
        execute_frame::<Environment>(&mut ecs, &table, 0.5, |_, _| Ok(false)).writes,
        1
    );
    let output = &ecs.get::<Resolved<Environment>>(e).unwrap().0;
    close(output.skybox_intensity, 7.);
    close(output.ambient_intensity, 9.);
    assert_eq!(ecs.get::<Environment>(e), Some(&env));
    assert_eq!(
        execute_frame::<LocalTransform>(&mut ecs, &table, 0.5, |_, _| Ok(false)).writes,
        1
    );
    let output = &ecs.get::<Resolved<LocalTransform>>(e).unwrap().0;
    let expected = Quat::from_euler(EulerRot::XYZEx, -0.2, 0.3, 0.4).slerp(rotation, 0.5);
    let point = glam::Vec3::new(0.1, 2., -1.);
    assert!((expected * point).abs_diff_eq(output.0.rotate(point.to_array()).into(), 1e-5));
    assert_eq!(ecs.get::<LocalTransform>(e), Some(&base));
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
    assert_eq!(
        execute_frame::<Light>(&mut ecs, &table, 1., |_, _| Ok(false)).writes,
        2
    );
    let stats = execute_frame::<Light>(&mut ecs, &table, 1., |e, light| {
        if e == a {
            light.0.intensity = -1.;
        }
        Ok(e == a)
    });
    assert_eq!(stats.errors.len(), 1);
    assert_eq!(stats.errors[0].0, a);
    assert!(stats.errors[0].1.0.contains("intensity"));
    assert_eq!(stats.removed, 1);
    assert!(ecs.get::<Resolved<Light>>(a).is_none());
    assert_eq!(ecs.get::<Light>(a), Some(&lamp(100.)));
    close(intensity(&ecs, b), 120.);
    ecs.get_mut::<Light>(a).unwrap().0.inner_cone = 1.2;
    let stats = execute_frame::<Light>(&mut ecs, &table, 1., |_, _| Ok(false));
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
    for (op, initial, expected) in [
        (Operation::Override, 100., 85.),
        (Operation::Multiply, 1., 90.),
        (Operation::Add, 0., 110.),
        (Operation::Lerp, 100., 96.25),
    ] {
        install(&mut cache, &mut ecs, e, &table, &[(e, &declaration(op))]).unwrap();
        let stats = execute::<Light>(
            &mut ecs,
            |req| {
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
                assert_eq!(trace.baseline, Value::Float(initial));
                assert_eq!(trace.branches["sun"].value, trace.baseline);
                Ok(Arc::new(result))
            },
            |_, _| Ok(false),
        );
        assert!(stats.errors.is_empty(), "{:?}", stats.errors);
        close(intensity(&ecs, e), expected);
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
    let stats = execute_frame::<Light>(&mut ecs, &table, 0.5, |_, _| Ok(false));
    assert_eq!(stats.writes, 1);
    assert_eq!(
        ecs.get::<Resolved<Light>>(entity).unwrap().0.0.color,
        [1., 6., 6.]
    );
    assert_eq!(ecs.get::<Light>(entity), Some(&base));
}
