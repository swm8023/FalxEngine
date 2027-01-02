//! Built-in scene & UI component registry and `Document` / `Record` normalization & compaction.

pub mod columns;
pub mod core;
pub mod mesh_definition;
mod persistence;
pub mod streaming;
pub mod volume;
pub mod volume_bindings;

pub use crate::binding::VolumeBinding;
pub use crate::scene::{Camera, Environment, Light, MeshRenderer, Name, RenderCustomData, Visibility};
pub use core::*;
pub use mesh_definition::*;
pub use streaming::*;
pub use volume::*;
pub use volume_bindings::LightProfile;

use crate::ecs::{EcsWorld, Entity};
use crate::environment::EnvironmentSettings;
use crate::fileloader::ecs_asset::{
    Document, FalxComponent, Record, Registry, decode, prune_serde_defaults,
};
use crate::foundation::{Error, Result, ensure};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Returns the global read-only registry of all built-in persistent scene & UI components.
pub fn registry() -> &'static Registry {
    static DATA: OnceLock<Registry> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut reg = Registry::default();
        register_builtin_components(&mut reg).expect("invalid component registration");
        reg
    })
}

fn register_builtin_components(r: &mut Registry) -> Result<()> {
    r.register::<Name>()?;
    r.register::<Hierarchy>()?;
    r.register::<Pose>()?;
    r.register::<Visibility>()?;
    r.register::<EditorOnly>()?;
    r.register::<UiDocument>()?;
    r.register::<Behaviors>()?;
    r.register::<Layout>()?;
    r.register::<Widget>()?;
    r.register::<Text>()?;
    r.register::<Border>()?;
    r.register::<Outline>()?;
    r.register::<Background>()?;
    r.register::<Image>()?;
    r.register::<Stacking>()?;
    r.register::<HitTest>()?;
    r.register::<MeshRenderer>()?;
    r.register::<RenderCustomData>()?;
    r.register::<Lightmap>()?;
    r.register::<PlanarReflection>()?;
    r.register::<Light>()?;
    r.register::<Environment>()?;
    r.register::<BakedLightOccluder>()?;
    r.register::<Volume>()?;
    r.register::<VolumeShape>()?;
    r.register::<VolumeProfileBinding>()?;
    r.register::<VolumeListener>()?;
    r.register::<VolumeBinding>()?;
    r.register::<EnvironmentSettings>()?;
    r.register::<TransformAnimator>()?;
    r.register::<crate::physics::RigidBody>()?;
    r.register::<crate::physics::Collider>()?;
    r.register::<crate::physics::CharacterMotor>()?;
    r.register::<crate::physics::CollisionSource>()?;
    r.register::<crate::physics::PhysicsMaterial>()?;
    r.register::<crate::physics::PhysicsMaterialRef>()?;
    r.register::<crate::physics::Joint>()?;
    r.register::<crate::animation::CharacterAnimator>()?;
    r.register::<crate::animation::SkinPart>()?;
    r.register::<crate::animation::SocketBinding>()?;
    r.register::<Camera>()?;
    r.register::<PostProcessStack>()?;
    r.register::<LodSpec>()?;
    r.register::<CellBox>()?;
    r.register::<Level>()?;
    r.register::<DataLayers>()?;
    r.register::<crate::residency::AssetLoadMode>()?;
    Ok(())
}

impl Record {
    /// Installs this record's registered components onto `entity` in `world`.
    pub fn install(&self, world: &mut EcsWorld, e: Entity) -> Result<()> {
        self.install_with(registry(), world, e)
    }

    /// Captures all registered persistent components on `entity` from `world`.
    pub fn capture(world: &EcsWorld, entity: Entity) -> Result<Self> {
        Self::capture_with(registry(), world, entity)
    }
}

/// Shared hierarchy checks for authoring normalization and read-only runtime
/// validation. Runtime never has to clone or reorder the source records.
#[derive(Default)]
pub(crate) struct HierarchyOrder {
    records: BTreeSet<u32>,
    siblings: BTreeMap<Option<u32>, BTreeMap<u32, u32>>,
}

impl HierarchyOrder {
    pub(crate) fn add(&mut self, id: u32, next_id: u32, h: &Hierarchy) -> Result<()> {
        if id == 0 || id >= next_id || !self.records.insert(id) {
            return Err(Error(format!("invalid or duplicate entity {id}")));
        }
        if self
            .siblings
            .entry(h.parent)
            .or_default()
            .insert(h.order, id)
            .is_some()
        {
            return Err(Error(format!(
                "duplicate sibling order {} for {:?}",
                h.order, h.parent
            )));
        }
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Vec<u32>> {
        let Self {
            mut records,
            mut siblings,
        } = self;
        for id in siblings.keys().flatten() {
            ensure(records.contains(id), &format!("missing parent {id}"))?;
        }
        let mut pending: Vec<_> = siblings
            .remove(&None)
            .unwrap_or_default()
            .into_values()
            .rev()
            .collect();
        let mut ordered = Vec::with_capacity(records.len());
        while let Some(id) = pending.pop() {
            records.remove(&id);
            ordered.push(id);
            if let Some(children) = siblings.remove(&Some(id)) {
                pending.extend(children.into_values().rev());
            }
        }
        if let Some(id) = records.first() {
            return Err(Error(format!("hierarchy cycle at {id}")));
        }
        Ok(ordered)
    }
}

impl Record {
    /// Validate the source keys before serde defaults can discard an empty array.
    pub(crate) fn validate_model_fields(&self) -> Result<()> {
        if let Some(data) = self.components.get(MeshRendererSpec::KEY) {
            MeshRendererSpec::validate_source(data)
                .map_err(|e| Error(format!("entity {}: {e}", self.id)))?;
        }
        Ok(())
    }

    pub(crate) fn validate_values(
        &self,
        ui: bool,
        renderer: Option<&MeshRendererSpec>,
        lod: Option<&LodSpec>,
    ) -> Result<()> {
        ensure(
            self.components.contains_key(Pose::KEY) != ui
                && self.components.contains_key(Layout::KEY) == ui,
            &format!("invalid transform for entity {}", self.id),
        )?;
        if let Some(actor) = self.read::<crate::animation::CharacterAnimator>()? {
            ensure(
                !ui && !actor.graph.is_nil()
                    && actor.stride > 0
                    && self.read::<AnimatorSpec>()?.is_none(),
                &format!(
                    "entity {} needs a valid character graph, positive stride and a single animator",
                    self.id
                ),
            )?;
        }
        if let Some(behaviors) = self.read::<Behaviors>()? {
            let mut keys = BTreeSet::new();
            for b in behaviors.bindings {
                ensure(
                    !b.behavior.is_nil() && b.key != 0 && keys.insert(b.key),
                    &format!("invalid behavior binding on {}", self.id),
                )?;
            }
        }
        if let Some(renderer) = renderer {
            renderer.validate().map_err(|err| {
                Error(format!(
                    "entity {} {}: {err}",
                    self.id,
                    MeshRendererSpec::KEY
                ))
            })?;
        }
        if let Some(map) = self.read::<Lightmap>()? {
            map.validate()
                .map_err(|err| Error(format!("entity {} {}: {err}", self.id, Lightmap::KEY)))?;
        }
        if let Some(mirror) = self.read::<PlanarReflection>()? {
            mirror.validate().map_err(|err| {
                Error(format!(
                    "entity {} {}: {err}",
                    self.id,
                    PlanarReflection::KEY
                ))
            })?;
        }
        if let Some(region) = self.read::<BakedLightOccluder>()? {
            ensure(
                !ui && region.valid_shape(),
                &format!(
                    "entity {} falx.baked_light_occluder requires a scene transform, positive half extents and nonnegative feather distances",
                    self.id
                ),
            )?;
        }
        self.validate_physics_components(ui)?;
        self.validate_volume_components(ui)?;
        if let Some(stack) = self.read::<PostProcessStack>()? {
            stack.validate().map_err(|err| {
                Error(format!(
                    "entity {} {}: {err}",
                    self.id,
                    PostProcessStack::KEY
                ))
            })?;
        }
        if let Some(custom) = self.read::<RenderCustomData>()? {
            RenderCustomDataSpec::from(custom).validate().map_err(|err| {
                Error(format!(
                    "entity {} {}: {err}",
                    self.id,
                    RenderCustomDataSpec::KEY
                ))
            })?;
        }
        if let Some(lod) = lod {
            lod.validate()
                .map_err(|err| Error(format!("entity {} {}: {err}", self.id, LodSpec::KEY)))?;
            ensure(
                lod.levels.is_empty() || renderer.is_some_and(|r| !r.mesh.is_nil()),
                &format!("entity {} has LOD thresholds without a model", self.id),
            )?;
        }
        if let Some(sb) = self.read::<CellBox>()? {
            sb.validate()
                .map_err(|err| Error(format!("entity {} {}: {err}", self.id, CellBox::KEY)))?;
        }
        if let Some(level) = self.read::<LevelRefSpec>()? {
            level
                .validate()
                .map_err(|err| Error(format!("entity {} {}: {err}", self.id, LevelRefSpec::KEY)))?;
        }
        Ok(())
    }
}

impl Document {
    pub fn normalize(&mut self) -> Result<()> {
        ensure(
            self.format == "falx.ecs"
                && !self.uid.is_nil()
                && matches!(
                    (self.kind.as_str(), self.version),
                    ("scene", Self::SCENE_VERSION) | ("ui", Self::UI_VERSION)
                ),
            "invalid ECS document header or unsupported format",
        )?;
        if let Some(wp) = &self.world_partition {
            wp.validate()?;
        }
        let reg = registry();
        let mut order = HierarchyOrder::default();
        let mut initial_environment = None;
        ensure(self.next_id > 0, "invalid next_id")?;
        for e in &mut self.entities {
            if self.kind == "scene" {
                e.validate_model_fields()?;
            }
            for (k, v) in &mut e.components {
                *v = reg
                    .get(k)
                    .and_then(|d| (d.canonicalize)(v))
                    .map_err(|err| Error(format!("entity {} {k}: {err}", e.id)))?;
            }
            if !e.components.contains_key(Visibility::KEY) {
                e.put(Visibility(true));
            }
            order.add(e.id, self.next_id, &e.require::<Hierarchy>()?)?;
            e.require::<Name>()?;
            e.validate_values(
                self.kind == "ui",
                e.read::<MeshRendererSpec>()?.as_ref(),
                e.read::<LodSpec>()?.as_ref(),
            )?;
            if e.components.contains_key(EnvironmentSettings::KEY)
                && let Some(previous) = initial_environment.replace(e.id)
            {
                return Err(Error(format!(
                    "{} has duplicate {} on entities {previous} and {}",
                    self.name,
                    EnvironmentSettings::KEY,
                    e.id
                )));
            }
        }
        let ordered = order.finish()?;
        let mut records: BTreeMap<_, _> =
            self.entities.drain(..).map(|row| (row.id, row)).collect();
        self.entities
            .extend(ordered.into_iter().map(|id| records.remove(&id).unwrap()));
        Ok(())
    }

    /// Produces a compact JSON document representation for TOML persistence:
    /// prunes all serde-default component and `world_partition` fields, omits component
    /// `version = 1`, and omits default `falx.visibility = true`.
    pub fn to_compact_value(&self) -> Result<Value> {
        let mut d = self.clone();
        d.normalize()?;
        let mut root = Map::new();
        root.insert("format".into(), json!(d.format));
        root.insert("version".into(), json!(d.version));
        root.insert("kind".into(), json!(d.kind));
        root.insert("uid".into(), json!(d.uid));
        root.insert("name".into(), json!(d.name));
        root.insert("next_id".into(), json!(d.next_id));
        if let Some(font) = d.default_font {
            root.insert("default_font".into(), json!(font));
        }
        if let Some(wp) = &d.world_partition {
            root.insert("world_partition".into(), prune_serde_defaults(wp, &[])?);
        }
        let reg = registry();
        let mut entities = Vec::with_capacity(d.entities.len());
        for rec in &d.entities {
            let mut comps = Map::new();
            for (k, v) in &rec.components {
                if k == Visibility::KEY && decode::<Visibility>(v)?.0 {
                    continue;
                }
                let compacted = (reg.get(k)?.compact)(v)?;
                comps.insert(k.clone(), compacted);
            }
            entities.push(json!({
                "id": rec.id,
                "components": Value::Object(comps),
            }));
        }
        if !entities.is_empty() {
            root.insert("entities".into(), Value::Array(entities));
        }
        Ok(Value::Object(root))
    }

    pub fn for_play(&self) -> Result<Self> {
        let mut out = self.clone();
        out.normalize()?;
        let mut omit = BTreeSet::new();
        let mut order = BTreeMap::new();
        for e in &mut out.entities {
            let mut h = e.require::<Hierarchy>()?;
            if e.components.contains_key(EditorOnly::KEY)
                || h.parent.is_some_and(|p| omit.contains(&p))
            {
                omit.insert(e.id);
            } else {
                let n = order.entry(h.parent).or_insert(0);
                h.order = *n;
                *n += 1;
                e.put(h);
            }
        }
        out.entities.retain(|e| !omit.contains(&e.id));
        out.check_refs()?;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecs::Component;
    use crate::fileloader::{
        cooked::{LightKind, UiRectDef, UiStyleDef, UiVal, UiWidgetDef},
        uid::AssetUid,
    };
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    fn fixture() -> Document {
        serde_json::from_value(json!({
            "format":"falx.ecs","version":2,"uid":"e8784d57-17c9-5250-b7a8-fceb614b8e20",
            "kind":"scene","name":"test","next_id":19,
            "entities":[node(7,Some(9),0),node(3,None,1),node(9,None,0)]
        }))
        .unwrap()
    }

    fn node(id: u32, parent: Option<u32>, order: u32) -> Value {
        json!({"id":id,"components":{
            "falx.name":{"version":1,"value":"Lamp"},
            "falx.hierarchy":{"version":1,"order":order,"parent":parent},
            "falx.transform":{"version":1}
        }})
    }

    #[test]
    fn independent_render_attachments_roundtrip_and_collect_only_used_textures() {
        use crate::fileloader::uid::ResourceKind;
        let texture = AssetUid::deterministic("tex", "chart");
        let mesh = AssetUid::deterministic("mesh", "receiver");
        for mask in 0..4 {
            let mut doc = fixture();
            let row = &mut doc.entities[0];
            row.put(MeshRendererSpec::new(mesh));
            if mask & 1 != 0 {
                row.components.insert(
                    "falx.lightmap".into(),
                    json!({
                        "version":1, "texture":texture, "uv_transform":[0.5,0.25,0.125,0.0],
                        "scale":3.125, "dual_state": mask == 3
                    }),
                );
            }
            if mask & 2 != 0 {
                row.components.insert(
                    "falx.planar_reflection".into(),
                    json!({
                        "version":1, "plane":[0.0,1.0,0.0,-0.375]
                    }),
                );
            }
            doc.normalize().unwrap();
            let mut reopened: Document =
                serde_json::from_value(doc.to_compact_value().unwrap()).unwrap();
            reopened.normalize().unwrap();
            assert_eq!(reopened, doc);
            let row = &mut reopened.entities[1];
            assert_eq!(row.dependencies().contains(&texture), mask & 1 != 0);
            assert_eq!(
                row.initial_stream_dependencies()
                    .contains(&(texture, ResourceKind::Texture)),
                mask & 1 != 0
            );
            let mut ecs = EcsWorld::new();
            let e = ecs.spawn_empty().id();
            row.install(&mut ecs, e).unwrap();
            (registry().get(MeshRendererSpec::KEY).unwrap().remove)(&mut ecs, e);
            row.components.remove(MeshRendererSpec::KEY);
            assert!(row.initial_stream_dependencies().is_empty());
            assert_eq!(row.dependencies().contains(&texture), mask & 1 != 0);
            for key in ["falx.lightmap", "falx.planar_reflection"] {
                let desc = registry().get(key).unwrap();
                assert_eq!(desc.version, 1);
                assert_eq!(
                    (desc.read)(&ecs, e).unwrap().as_ref(),
                    row.components.get(key)
                );
                (desc.remove)(&mut ecs, e);
                assert!((desc.read)(&ecs, e).unwrap().is_none());
            }
        }
    }

    #[test]
    fn volume_initial_environment_survives_play_and_has_one_source_per_scene() {
        let mut doc = fixture();
        let key = "falx.environment_settings";
        let settings = json!({
            "hour": 23.5, "speed": -360., "paused": true,
            "default_weather": "sun", "weights": {"sun": 3., "rain": 1.}
        });
        doc.entities[2]
            .components
            .insert(key.into(), settings.clone());
        let reopened: Document = serde_json::from_value(doc.to_compact_value().unwrap()).unwrap();
        let play = reopened.for_play().unwrap();
        let row = play.entities.iter().find(|row| row.id == 9).unwrap();
        let saved = row.require::<EnvironmentSettings>().unwrap();
        let (mut clock, weather) = saved.build().unwrap();
        assert_eq!(clock.hour(), 23.5);
        assert_eq!(clock.speed(), -360.);
        assert!(clock.paused());
        assert_eq!(weather.weights().get("rain"), 0.25);
        clock.seek(4.).unwrap();
        assert_eq!(row.components[key]["hour"], 23.5);
        doc.entities[1].components.insert(key.into(), settings);
        assert!(doc.normalize().unwrap_err().0.contains(key));
    }

    #[test]
    fn volume_components_survive_compaction_play_and_ecs_capture() {
        use crate::fileloader::cooked::SceneAsset;
        use crate::foundation::{TargetId, ViewId, WorldId};
        use crate::scene::{AssetStore, World};

        let mut doc = fixture();
        let base = AssetUid::deterministic("profile", "forest");
        let rain = AssetUid::deterministic("profile", "rain");
        let components = [
            (
                "falx.volume",
                json!({"enabled":false, "layer_mask":5, "priority":-4,
                "weight":0.25, "blend_distance":2.5, "falloff":"quadratic"}),
            ),
            (
                "falx.volume_shape",
                json!({"kind":"box", "half_extents":[1.,2.,3.]}),
            ),
            (
                "falx.volume_profile_binding",
                json!({"default_profile":base, "weather":{"rain":rain}}),
            ),
            (
                "falx.volume_listener",
                json!({"mode":"anchor", "layer_mask":3,
                "anchor":{"kind":"instance_path", "root":doc.uid, "path":[9,17,7]}}),
            ),
        ];
        for (key, value) in &components {
            doc.entities[0]
                .components
                .insert((*key).into(), value.clone());
        }
        let reopened: Document = serde_json::from_value(doc.to_compact_value().unwrap()).unwrap();
        assert_eq!(
            reopened.all_package_dependencies(),
            BTreeSet::from([base, rain]).into_iter().collect::<Vec<_>>()
        );
        let scene = SceneAsset {
            name: doc.name,
            entities: reopened.for_play().unwrap().entities,
            ..Default::default()
        };
        let loaded = SceneAsset::decode(&scene.encode().unwrap()).unwrap();
        let world = World::from_scene_asset(
            WorldId(1),
            &loaded,
            &AssetStore::default(),
            640,
            480,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        let row = Record::capture(&world.ecs, world.source_id_to_entity[&7]).unwrap();
        let legacy = Record::capture(&world.ecs, world.source_id_to_entity[&3]).unwrap();
        for (key, value) in components {
            assert_eq!(
                row.components[key],
                (registry().get(key).unwrap().canonicalize)(&value).unwrap()
            );
            assert!(!legacy.components.contains_key(key));
        }
    }

    #[test]
    fn pose_source_roundtrip_preserves_defaults_and_fixed_axis_radians() {
        use crate::ecs::Tick;
        use crate::scene::{WorldTransform, hierarchy::propagate_transforms};
        use glam::{Mat4, Vec3};

        let mut doc = fixture();
        let pose = Pose {
            translation: [7., -2., 4.],
            rotation: [0.25, -0.75, 1.5],
            scale: [-2., 3., 0.5],
        };
        doc.entities[0].put(pose);
        let compact = doc.to_compact_value().unwrap();
        assert_eq!(
            compact["entities"][0]["components"]["falx.transform"],
            json!({})
        );
        assert_eq!(
            compact["entities"][1]["components"]["falx.transform"],
            json!(pose)
        );
        let mut reopened: Document = serde_json::from_value(compact).unwrap();
        reopened.normalize().unwrap();
        let identity = reopened.entities[0].require::<Pose>().unwrap();
        assert_eq!(identity, Pose::default());
        assert_eq!(identity.translation, [0.; 3]);
        assert_eq!(identity.rotation, [0.; 3]);
        assert_eq!(identity.scale, [1.; 3]);

        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn_empty().id();
        reopened.entities[1].install(&mut ecs, entity).unwrap();
        propagate_transforms(&mut ecs, Tick::new(0));
        let expected = Mat4::from_translation(Vec3::from_array(pose.translation))
            * Mat4::from_rotation_z(1.5)
            * Mat4::from_rotation_y(-0.75)
            * Mat4::from_rotation_x(0.25)
            * Mat4::from_scale(Vec3::from_array(pose.scale));
        let actual = ecs.get::<WorldTransform>(entity).unwrap().matrix();
        assert!(actual.abs_diff_eq(expected, 1e-5));
        let captured = Record::capture(&ecs, entity).unwrap();
        assert_eq!(captured.require::<Pose>().unwrap(), pose);
    }

    #[test]
    fn pose_is_the_registered_36_byte_component() {
        let descriptor = registry().get("falx.transform").unwrap();
        assert_eq!(descriptor.version, 1);
        assert_eq!(std::mem::size_of::<Pose>(), 36);
        assert_eq!(descriptor.component_type, std::any::TypeId::of::<Pose>());
        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn(Pose::default()).id();
        assert_eq!(
            ecs.component_id::<Pose>(),
            ecs.component_id::<crate::foundation::Transform>()
        );
        ecs.get_mut::<Pose>(entity).unwrap().translation[0] = 5.;
        let value = (descriptor.read)(&ecs, entity).unwrap().unwrap();
        assert_eq!(value["translation"], json!([5., 0., 0.]));
        (descriptor.remove)(&mut ecs, entity);
        assert!(ecs.get::<Pose>(entity).is_none());
    }

    #[test]
    fn volume_rejects_invalid_declarations_without_requiring_mounted_targets() {
        let root = fixture().uid;
        for (key, bad) in [
            ("falx.environment_settings", json!({"weights":{"rain":-1.}})),
            ("falx.volume", json!({"blend_distance":-0.25})),
            (
                "falx.volume_shape",
                json!({"kind":"box", "half_extents":[1.,0.,2.]}),
            ),
            ("falx.volume_shape", json!({"kind":"sphere", "radius":-1.})),
            ("falx.volume_profile_binding", json!({"weather":{" ":root}})),
            (
                "falx.volume_profile_binding",
                json!({"default_profile":AssetUid::NIL}),
            ),
            (
                "falx.volume_profile_binding",
                json!({"weather":{"rain":AssetUid::NIL}}),
            ),
            (
                "falx.volume_listener",
                json!({"anchor":{"kind":"local","source_id":0}}),
            ),
            (
                "falx.volume_listener",
                json!({"anchor":{"kind":"instance_path","root":root,"path":[]}}),
            ),
            (
                "falx.volume_listener",
                json!({"anchor":{"kind":"instance_path","root":root,"path":[3,0]}}),
            ),
            (
                "falx.volume_listener",
                json!({"anchor":{"kind":"instance_path","root":AssetUid::NIL,"path":[1]}}),
            ),
        ] {
            let mut doc = fixture();
            doc.entities[0].components.insert(key.into(), bad);
            let error = doc.normalize().unwrap_err();
            assert!(
                error.0.contains("entity 7") && error.0.contains(key),
                "{error}"
            );
        }
    }

    #[test]
    fn baked_light_occluder_survives_compaction_cook_and_play() {
        use crate::fileloader::cooked::{CellId, SceneAsset};
        use crate::foundation::{TargetId, ViewId, WorldId};
        use crate::scene::{AssetStore, World};

        let mut doc = fixture();
        let region = BakedLightOccluder {
            half_extents: [1., 2., 3.],
            feather_min: [0., 0.1, 0.2],
            feather_max: [1.2, 0.5, 0.],
            weight: 0.35,
            lightmap_strength: 0.9,
            irradiance_strength: 0.4,
            priority: -2,
        };
        doc.entities[0].put(region);
        doc.entities[1].put(BakedLightOccluder::default());
        let compact = doc.to_compact_value().unwrap();
        assert_eq!(
            compact["entities"][2]["components"][BakedLightOccluder::KEY],
            json!({})
        );
        let parsed: Document = serde_json::from_value(compact).unwrap();
        let scene = SceneAsset {
            models: Default::default(),
            name: "Soft box".into(),
            entities: parsed.for_play().unwrap().entities,
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
        };
        let loaded = SceneAsset::decode(&scene.encode().unwrap()).unwrap();
        let world = World::from_scene_asset(
            WorldId(1),
            &loaded,
            &AssetStore::default(),
            640,
            480,
            TargetId(1),
            ViewId(1),
        )
        .unwrap();
        for (id, expected) in [(7, region), (3, BakedLightOccluder::default())] {
            let e = world.entity_for_source_id(CellId::PERSISTENT, id).unwrap();
            assert_eq!(world.ecs.get::<BakedLightOccluder>(e), Some(&expected));
        }
        for invalid in [
            json!({"half_extents":[1,0,1]}),
            json!({"feather_min":[0,-1,0]}),
            json!({"irradiance_strength":1.1}),
        ] {
            let mut bad = fixture();
            bad.entities[0]
                .components
                .insert(BakedLightOccluder::KEY.into(), invalid);
            assert!(bad.normalize().is_err());
        }
    }

    #[test]
    fn scene_v2_rejects_old_headers_and_empty_renderer_arrays() {
        let mut doc = fixture();
        let mut ui = Document::new("ui", doc.uid, "Hud".into());
        assert_eq!(ui.version, 1);
        ui.normalize().unwrap();
        ui.version = 2;
        assert!(ui.normalize().is_err());
        doc.version = 1;
        assert!(doc.normalize().is_err());
        doc.version = 2;
        for field in ["materials", "lod_meshes", "lightmap", "reflection_plane"] {
            let mut data = json!({"mesh": doc.uid});
            data[field] = json!([]);
            doc.entities[0]
                .components
                .insert(MeshRendererSpec::KEY.into(), data);
            assert!(doc.clone().normalize().unwrap_err().0.contains(field));
            assert!(doc.to_compact_value().is_err());
        }
    }

    #[test]
    fn document_orders_and_filters() {
        let mut d = fixture();
        d.normalize().unwrap();
        assert_eq!(
            d.entities.iter().map(|e| e.id).collect::<Vec<_>>(),
            vec![9, 7, 3]
        );
        d.entities[0]
            .components
            .insert("falx.editor_only".into(), json!({"version":1}));
        assert_eq!(d.for_play().unwrap().entities.len(), 1);
        d.entities[2].components.insert(
            "falx.behaviors".into(),
            json!({"version":1,"bindings":[{"key":1,"behavior":d.uid,"overrides":{"lamp":{"entity":7}}}]}),
        );
        assert!(d.for_play().unwrap_err().0.contains("missing entity 7"));
    }

    #[test]
    fn document_rejects_invalid_geometry() {
        for invalid in [
            node(9, None, 1),
            node(2, Some(10), 0),
            node(2, None, 0),
            node(2, Some(2), 0),
        ] {
            let mut d = fixture();
            d.entities[1] = serde_json::from_value(invalid).unwrap();
            assert!(d.normalize().is_err());
        }
        let mut d = fixture();
        d.entities[2] = serde_json::from_value(node(9, Some(7), 0)).unwrap();
        assert!(d.normalize().is_err());
    }

    #[test]
    fn authoring_and_runtime_use_the_same_component_values() {
        use crate::scene::{Name, TransformAnimator, Visibility};
        fn check<C: FalxComponent>() {
            let descriptor = registry().get(C::KEY).unwrap();
            assert_eq!(descriptor.component_type, std::any::TypeId::of::<C>());
        }
        check::<Name>();
        check::<Pose>();
        check::<Visibility>();
        check::<TransformAnimator>();
        check::<Light>();
        check::<Environment>();
        check::<Camera>();
        check::<MeshRenderer>();
        check::<Lightmap>();
        check::<PlanarReflection>();
        check::<Level>();
        check::<LodSpec>();
        check::<CellBox>();
        check::<crate::residency::AssetLoadMode>();
        let mut row = Record::new(1);
        row.put(DisplayName {
            value: "Pilot".into(),
        });
        row.put(Pose {
            translation: [5., 0., 0.],
            rotation: [0.; 3],
            scale: [1.; 3],
        });
        row.put(Visible { value: true });
        row.put(AnimatorSpec {
            clip: AssetUid::deterministic("test", "walk"),
            speed: 1.,
            looping: false,
            playing: true,
        });
        let mut ecs = EcsWorld::new();
        let e = ecs.spawn_empty().id();
        row.install(&mut ecs, e).unwrap();
        assert_eq!(ecs.get::<Name>(e).map(|v| v.0.as_str()), Some("Pilot"));
        ecs.get_mut::<Pose>(e).unwrap().translation[0] = 8.;
        ecs.get_mut::<Visibility>(e).unwrap().0 = false;
        ecs.get_mut::<TransformAnimator>(e).unwrap().speed = 1.5;
        ecs.get_mut::<TransformAnimator>(e).unwrap().time = 2.3;
        let saved = Record::capture(&ecs, e).unwrap();
        assert_eq!(saved.require::<Pose>().unwrap().translation[0], 8.);
        assert!(!saved.require::<Visible>().unwrap().value);
        assert_eq!(saved.require::<AnimatorSpec>().unwrap().speed, 1.5);
        assert!(saved.components["falx.animator"].get("time").is_none());
        let animation = registry().get(TransformAnimator::KEY).unwrap();
        assert!(animation.fields.iter().all(|(field, _)| *field != "time"));
        assert!(animation.hints.iter().all(|hint| hint.field != "time"));
        let mut invalid = saved.components[TransformAnimator::KEY].clone();
        invalid["time"] = json!(2.3);
        assert!((animation.validate)(&invalid).is_err());
        let next = ecs.spawn_empty().id();
        saved.install(&mut ecs, next).unwrap();
        assert_eq!(ecs.get::<TransformAnimator>(next).unwrap().time, 0.);
    }

    #[test]
    fn mesh_slots_and_overrides_follow_the_live_renderer() {
        let uid = |name| AssetUid::deterministic("mesh-registry", name);
        let mut renderer: MeshRendererSpec = serde_json::from_value(json!({
            "mesh": uid("near"),
            "material_overrides": [
                {"slot":"wall","material":uid("paint")},
                {"slot":"wall","material":uid("matte"),"lod":1}
            ]
        }))
        .unwrap();
        let mut row = Record::new(7);
        row.put(renderer.clone());
        let mut ecs = EcsWorld::new();
        let entity = ecs.spawn_empty().id();
        row.install(&mut ecs, entity).unwrap();
        assert_eq!(Record::capture(&ecs, entity).unwrap(), row);
        let table = ecs.resource::<crate::scene::MeshDescriptors>();
        let overrides = table
            .list(ecs.get::<MeshRenderer>(entity).unwrap())
            .unwrap();
        assert_eq!(
            MaterialOverride::resolve(overrides, "wall", 0),
            Some(uid("paint"))
        );
        assert_eq!(
            MaterialOverride::resolve(overrides, "wall", 1),
            Some(uid("matte"))
        );
        assert_eq!(
            Record::capture(&ecs, entity)
                .unwrap()
                .require::<MeshRendererSpec>()
                .unwrap(),
            renderer
        );
        renderer.material_overrides.clear();
        row.put(renderer);
        row.install(&mut ecs, entity).unwrap();
        assert_eq!(
            ecs.resource::<crate::scene::MeshDescriptors>()
                .override_count(),
            0
        );
        assert_eq!(Record::capture(&ecs, entity).unwrap(), row);
    }

    #[test]
    fn unified_streaming_components_roundtrip_and_validate() {
        let sub_scene = AssetUid::deterministic("test", "outpost_east");
        let lod0_mesh = AssetUid::deterministic("test", "bldg_lod0");
        let lod2_mesh = AssetUid::deterministic("test", "bldg_lod2");
        let mut doc = Document::new(
            "scene",
            AssetUid::deterministic("test", "world_root"),
            "WorldRoot".into(),
        );
        doc.next_id = 10;

        let mut r1 = Record::new(1);
        r1.put(DisplayName {
            value: "Persistent".into(),
        });
        r1.put(Hierarchy {
            parent: None,
            order: 0,
        });
        r1.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r1.put(Visible { value: true });
        r1.put(CellBox {
            mode: CellBoxMode::Persistent,
            always_loaded: false,
            data_layers: vec![],
            bounds_override: None,
            load_range: None,
            unload_range: None,
        });

        let mut r2 = Record::new(2);
        r2.put(DisplayName {
            value: "OutpostRef".into(),
        });
        r2.put(Hierarchy {
            parent: None,
            order: 1,
        });
        r2.put(Pose {
            translation: [100.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r2.put(Visible { value: true });
        r2.put(LevelRefSpec {
            scene: sub_scene,
            data_layers: vec!["base".into()],
        });

        let mut r3 = Record::new(3);
        r3.put(DisplayName {
            value: "HlodCluster".into(),
        });
        r3.put(Hierarchy {
            parent: None,
            order: 2,
        });
        r3.put(Pose {
            translation: [100.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        r3.put(Visible { value: true });
        r3.put(LodSpec {
            lod_range: Some(500.0),
            distance_scale: 1.,
            metric: LodMetric::Distance,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![
                LodLevelSpec { threshold: 100.0 },
                LodLevelSpec { threshold: 500.0 },
            ],
            entry_lod: 1,
            represents_group: Some(10),
            parent_group: Some(20),
            split_threshold: Some(200.0),
            bounds_override: Some(([100.0, 0.0, 0.0], 30.0)),
        });
        r3.put(DataLayersSpec {
            layers: vec!["base".into()],
        });
        r3.put(LoadModeSpec {
            mode: crate::residency::AssetLoadMode::Auto,
        });

        r3.put(serde_json::from_value::<MeshRendererSpec>(json!({"mesh": lod0_mesh})).unwrap());
        doc.entities = vec![r1, r2, r3];
        let mut invalid = doc.clone();
        invalid.entities[2]
            .components
            .get_mut(LodSpec::KEY)
            .unwrap()["levels"][0]["mesh"] = json!(lod2_mesh);
        assert!(
            invalid.normalize().is_err(),
            "inline tier geometry must be rejected"
        );
        doc.normalize().unwrap();
        let compact = doc.to_compact_value().unwrap();
        let mesh_data = &compact["entities"][2]["components"][MeshRendererSpec::KEY];
        assert_eq!(mesh_data["mesh"], json!(lod0_mesh));
        assert!(mesh_data.get("lod_meshes").is_none());
        assert!(mesh_data.get("materials").is_none());
        let mut parsed: Document = serde_json::from_value(compact.clone()).unwrap();
        parsed.normalize().unwrap();
        assert_eq!(parsed.to_compact_value().unwrap(), compact);

        let mut ecs = EcsWorld::new();
        for rec in &doc.entities {
            let e = ecs.spawn_empty().id();
            rec.install(&mut ecs, e).unwrap();
            assert_eq!(Record::capture(&ecs, e).unwrap(), *rec);
        }

        // Reject self-referencing represents_group == parent_group
        let mut bad_lod = doc.clone();
        bad_lod.entities[2].put(LodSpec {
            represents_group: Some(10),
            parent_group: Some(10),
            ..LodSpec::default()
        });
        assert!(bad_lod.normalize().is_err());

        // Reject inverted CellBox load/unload ranges
        let mut bad_sb = doc.clone();
        bad_sb.entities[0].put(CellBox {
            mode: CellBoxMode::Manual,
            always_loaded: false,
            data_layers: vec![],
            bounds_override: None,
            load_range: Some(120.0),
            unload_range: Some(80.0),
        });
        assert!(bad_sb.normalize().is_err());

        // Reject nil LevelRef scene
        let mut bad_ref = doc.clone();
        bad_ref.entities[1].put(LevelRefSpec {
            scene: AssetUid::NIL,
            data_layers: vec![],
        });
        assert!(bad_ref.normalize().is_err());
    }

    #[test]
    fn compact_document_prunes_defaults_and_preserves_full_encode() {
        let uid = AssetUid::deterministic("test", "compact_scene");
        let mesh = AssetUid::deterministic("test", "mesh");
        let beh = AssetUid::deterministic("test", "beh");
        let mut doc = Document::new("scene", uid, "Compact".into());
        doc.next_id = 4;
        doc.world_partition = Some(WorldPartitionSettings {
            enabled: false,
            spatial_axes: SpatialAxes::Xz,
            default_entity_range: 128.0,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![DataLayerDef {
                id: 1,
                name: "Interior".into(),
                default_active: true,
            }],
        });

        let mut e1 = Record::new(1);
        e1.put(DisplayName {
            value: "Hero".into(),
        });
        e1.put(Hierarchy {
            parent: None,
            order: 0,
        });
        e1.put(Pose {
            translation: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        e1.put(Visible { value: true });
        e1.put(MeshRendererSpec {
            material_overrides: vec![],
            mesh,
            cast_shadow: true,
            receive_shadow: true,
            render_layer_mask: 1,
        });
        e1.put(LightSpec {
            kind: LightKind::Directional,
            color: [1.0, 0.96, 0.9],
            intensity: 3.0,
            range: 20.0,
            inner_cone: 0.4,
            outer_cone: 0.6,
            cast_shadow: true,
            shadow_bias: 0.002,
            source_radius: 0.0,
            rect_size: [1.0, 1.0],
            baked_diffuse: 0.0,
            flicker: 0.0,
        });
        e1.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: beh,
                enabled: true,
                overrides: BTreeMap::new(),
            }],
        });

        let mut e2 = Record::new(2);
        e2.put(DisplayName {
            value: "Hidden".into(),
        });
        e2.put(Hierarchy {
            parent: Some(1),
            order: 0,
        });
        e2.put(Pose {
            translation: [1.0, 2.0, 3.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        e2.put(Visible { value: false });

        doc.entities = vec![e1, e2];
        assert_eq!(
            doc.entities[0].components[Pose::KEY]["scale"],
            json!([1.0, 1.0, 1.0])
        );
        assert_eq!(doc.entities[0].components[Pose::KEY]["version"], json!(1));
        assert_eq!(
            doc.entities[0].components[LightSpec::KEY]["cast_shadow"],
            json!(true)
        );

        let compact = doc.to_compact_value().unwrap();
        let wp = &compact["world_partition"];
        assert_eq!(wp["enabled"], json!(false));
        assert!(wp.get("spatial_axes").is_none());
        assert!(wp.get("default_entity_range").is_none());
        assert!(wp.get("buckets").is_none());
        assert!(wp["data_layers"][0].get("default_active").is_none());

        let c1 = &compact["entities"][0]["components"];
        assert!(c1.get(Visible::KEY).is_none());
        assert_eq!(c1[DisplayName::KEY], json!({ "value": "Hero" }));
        assert_eq!(c1[Hierarchy::KEY], json!({}));
        assert_eq!(c1[Pose::KEY], json!({}));
        assert_eq!(c1[MeshRendererSpec::KEY], json!({ "mesh": mesh }));
        assert_eq!(c1[LightSpec::KEY], json!({ "kind": "directional" }));
        assert_eq!(
            c1[Behaviors::KEY],
            json!({ "bindings": [{ "key": 1, "behavior": beh }] })
        );

        let c2 = &compact["entities"][1]["components"];
        assert_eq!(c2[Visible::KEY], json!({ "value": false }));
        assert_eq!(c2[Hierarchy::KEY], json!({ "parent": 1 }));
        assert_eq!(c2[Pose::KEY], json!({ "translation": [1.0, 2.0, 3.0] }));

        let mut parsed: Document = serde_json::from_value(compact.clone()).unwrap();
        parsed.normalize().unwrap();
        assert_eq!(parsed.world_partition, doc.world_partition);
        assert!(parsed.entities[0].is_visible());
        assert!(!parsed.entities[1].is_visible());
        assert_eq!(parsed.to_compact_value().unwrap(), compact);

        // UI nested structs also prune defaults recursively.
        let mut ui = Document::new(
            "ui",
            AssetUid::deterministic("test", "compact_ui"),
            "Hud".into(),
        );
        ui.next_id = 2;
        let mut u1 = Record::new(1);
        u1.put(DisplayName {
            value: "Btn".into(),
        });
        u1.put(Hierarchy {
            parent: None,
            order: 0,
        });
        u1.put(Visible { value: true });
        u1.put(Layout {
            value: UiStyleDef {
                width: UiVal::Px(120.0),
                padding: UiRectDef {
                    top: UiVal::Px(8.0),
                    ..UiRectDef::default()
                },
                ..UiStyleDef::default()
            },
        });
        u1.put(Widget {
            value: UiWidgetDef::Button {
                disabled: false,
                hover_color: Some([0.2, 0.3, 0.4, 1.0]),
                pressed_color: None,
                disabled_color: None,
            },
        });
        ui.entities = vec![u1];
        let ui_compact = ui.to_compact_value().unwrap();
        let uc = &ui_compact["entities"][0]["components"];
        assert!(uc.get(Visible::KEY).is_none());
        assert_eq!(
            uc[Layout::KEY],
            json!({ "value": { "width": { "px": 120.0 }, "padding": { "top": { "px": 8.0 } } } })
        );
        assert_eq!(
            uc[Widget::KEY],
            json!({ "value": { "kind": "button", "hover_color": [0.2_f32, 0.3_f32, 0.4_f32, 1.0_f32] } })
        );
    }

    #[test]
    fn physics_configs_are_addable_with_valid_defaults_and_reject_invalid_shapes() {
        for key in ["falx.rigid_body", "falx.collider", "falx.character_motor"] {
            let desc = registry().get(key).unwrap();
            assert!(desc.addable);
            (desc.validate)(&json!({})).unwrap();
        }
        let collider = registry().get("falx.collider").unwrap();
        for invalid in [
            json!({"shape":"unknown"}),
            json!({"shape":"sphere","radius":-2.0}),
            json!({"shape":"box","size":[0,1,1]}),
            json!({"restitution":1.2}),
        ] {
            assert!((collider.validate)(&invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn decode_defaults_missing_version_to_one_and_rejects_mismatched_version() {
        let mut reg = Registry::default();
        #[derive(Serialize, Deserialize, Component, FalxComponent)]
        #[falx(key = "test.v2", version = 2, addable)]
        struct V2Comp {
            #[serde(default)]
            flag: bool,
        }
        reg.register::<V2Comp>().unwrap();
        let pose_desc = registry().get(Pose::KEY).unwrap();
        assert!((pose_desc.validate)(&json!({})).is_ok());
        assert!((pose_desc.validate)(&json!({ "version": 1 })).is_ok());
        assert!((pose_desc.validate)(&json!({ "version": 7 })).is_err());

        let v2_desc = reg.get("test.v2").unwrap();
        assert!((v2_desc.validate)(&json!({})).is_err());
        assert!((v2_desc.validate)(&json!({ "version": 2 })).is_ok());
        assert_eq!(
            (v2_desc.compact)(&json!({ "version": 2, "flag": false })).unwrap(),
            json!({ "version": 2 })
        );
    }
}
