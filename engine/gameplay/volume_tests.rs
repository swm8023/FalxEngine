use falx_runtime::{
    binding::NativeProfile,
    environment::WeatherWeights,
    fileloader::{ecs_asset::FalxComponent, uid::AssetUid, volume::VolumeSource},
    gameplay::volume::{VolumeExport, VolumeManifest},
    scene::{
        Light,
        components::{LightProfile, volume_bindings},
    },
    volume::*,
};

#[derive(FalxComponent)]
#[falx(profile, key = "game.street", version = 2)]
struct Street {
    #[falx(source, semantic = "scale", min = 0., operations = MULTIPLY)]
    intensity_scale: f32,
}

const MULTIPLY: &[Operation] = &[Operation::Multiply];

impl Default for Street {
    fn default() -> Self {
        Self {
            intensity_scale: 1.,
        }
    }
}

const MANIFEST: &[u8] = br#"{"format":1,"registry":{
    "definitions":[{"key":{"native":"game.street"},"version":2,"fields":[
        {"key":"intensity_scale","default":{"float":1.0},"semantic":"scale","min":0,"operations":["multiply"]}
    ]}],
    "groups":[["Street",{"native":"game.street"},2]]
}}"#;

#[test]
fn volume_rust_gameplay_native_and_dynamic_share_evaluation_and_type_checks() {
    let mut export = VolumeExport::new(MANIFEST);
    export.register::<Street>();
    let mut registry = export.validate().unwrap();
    let mut dynamic = Street::definition();
    dynamic.key = TypeKey::Dynamic(AssetUid([3; 16]));
    let mut group = Street {
        intensity_scale: 0.6,
    }
    .group("Dynamic");
    group.type_key = dynamic.key.clone();
    registry
        .definitions
        .extend(volume_bindings::definitions());
    let uid = AssetUid([4; 16]);
    let sources = [
        VolumeSource::Definition(dynamic),
        VolumeSource::Profile(Profile {
            uid,
            version: 1,
            groups: vec![
                LightProfile {
                    intensity_scale: 0.6,
                    ..Default::default()
                }
                .group("Engine"),
                Street {
                    intensity_scale: 0.6,
                }
                .group("Street"),
                group,
            ],
        }),
    ];
    let table = registry.compile(&sources).unwrap();
    let weather = WeatherWeights::new("sun", [("sun", 1.)]).unwrap();
    let mut cache = TrackCache::default();
    let mut eval = Evaluator::new(&table, &mut cache, 12., &weather).unwrap();
    for (name, slot) in [
        (
            "Engine",
            LightProfile::INTENSITY_SCALE
                .slot(&table, "Engine")
                .unwrap(),
        ),
        (
            "Street",
            Street::INTENSITY_SCALE.slot(&table, "Street").unwrap(),
        ),
        (
            "Dynamic",
            table.slot::<f32>("Dynamic", "intensity_scale").unwrap(),
        ),
    ] {
        let result = eval
            .evaluate(
                &table.baseline(name).unwrap(),
                &[WeightedSource {
                    key: "global",
                    default: Some(uid),
                    weight: 0.5,
                    variants: &[],
                }],
            )
            .unwrap();
        assert_eq!(result.read(slot), Some(0.8));
        assert_eq!(result.read(slot.untyped()), Some(Value::Float(0.8)));
        assert!(
            table
                .slot::<bool>(name, "intensity_scale")
                .unwrap_err()
                .0
                .contains("expected Bool, found Float")
        );
        assert!(
            table
                .field(slot)
                .unwrap()
                .validate_value(&Value::Float(-1.))
                .is_err()
        );
    }
    let rule = Street::INTENSITY_SCALE
        .bind(Light::INTENSITY, Operation::Multiply, 1.)
        .unwrap();
    assert_eq!(rule.source, "intensity_scale");
    assert!(Street::INTENSITY_SCALE.slot(&table, "Engine").is_err());
}

#[test]
fn volume_manifest_rejects_version_type_and_field_drift() {
    assert!(
        VolumeManifest::decode(br#"{"format":99,"registry":{"definitions":[],"groups":[]}}"#)
            .is_err()
    );
    for (before, after, detail) in [
        ("game.street", "game.other", "type"),
        ("2", "3", "version"),
        ("intensity_scale", "brightness", "brightness"),
        ("\"float\":1.0", "\"int\":1", "intensity_scale"),
    ] {
        let bytes = std::str::from_utf8(MANIFEST)
            .unwrap()
            .replace(before, after)
            .into_bytes();
        let mut module = VolumeExport::new(bytes.leak());
        module.register::<Street>();
        let reason = module.validate().unwrap_err();
        assert!(reason.0.contains(detail), "{reason}");
    }
}
