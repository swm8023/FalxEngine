//! Generic ECS component reflection registry and `.scene.toml` / `.ui.toml` entity document
//! wire format (falx.ecs version 2 for scenes, version 1 for UI).
//!
//! Scene-specific component definitions and normalization rules live in `crate::scene::components`;
//! streaming dependency classification lives in `crate::scene::streaming::dependency`.

use crate::binding::FieldMeta;
use crate::ecs::{Component, EcsWorld, Entity};
use crate::fileloader::{
    uid::AssetUid,
    world_format::{WorldPartitionSettings, column_install::ColumnAdapter, columns::ColumnSchema},
};
pub use crate::foundation::property_meta::{ComponentMeta, FieldHint, PropertyUiMeta};
use crate::foundation::{Error, Result, ensure};
pub use falx_component_macros::FalxComponent;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Component, Clone, Copy, Debug)]
#[component(summary_tick)]
pub struct PersistentId(pub u32);

pub trait FalxComponent: Component {
    type Fields: ComponentFields<Component = Self>;
    const KEY: &'static str;
    const VERSION: u32;
    const ADDABLE: bool;
    const PERSISTENT: bool;
    /// `column` derives the packed numeric adapter. Use `column_with = ADAPTER`
    /// for a component-specific conversion, or `column = SCHEMA` for wire only.
    const COLUMN_ADAPTER: Option<ColumnAdapter> = None;
    const COLUMN: Option<ColumnSchema> = match Self::COLUMN_ADAPTER {
        Some(adapter) => Some(adapter.schema),
        None => None,
    };
    const META: ComponentMeta = ComponentMeta::EMPTY;
    const HINTS: &'static [FieldHint] = &[];
    /// Opt-in targets only. File fields and UI hints do not grant write access.
    const TARGETS: &'static [FieldMeta] = &[];
    const FIELDS: &'static [(&'static str, &'static str)];
    fn init_transients(values: &mut Map<String, Value>) -> Result<()>;
}

/// File-side shape of a component. Only layout conversions need an adapter.
/// The reflected key, validation and field metadata always belong to the ECS type.
pub trait ComponentFields: Serialize + DeserializeOwned {
    type Component: FalxComponent;
    fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()>;
    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>>;
    fn remove(world: &mut EcsWorld, entity: Entity) {
        world.entity_mut(entity).remove::<Self::Component>();
    }
}

impl<T: FalxComponent + Serialize + DeserializeOwned> ComponentFields for T {
    type Component = Self;
    fn install(self, world: &mut EcsWorld, entity: Entity) -> Result<()> {
        world.entity_mut(entity).insert(self);
        Ok(())
    }
    fn capture(world: &EcsWorld, entity: Entity) -> Result<Option<Value>> {
        world.get::<Self>(entity).map(encode).transpose()
    }
}

pub fn decode<T: ComponentFields>(data: &Value) -> Result<T> {
    let map = data
        .as_object()
        .ok_or_else(|| Error("component must be a table".into()))?;
    ensure(
        map.get("version").map_or(T::Component::VERSION == 1, |v| {
            v.as_u64() == Some(u64::from(T::Component::VERSION))
        }),
        "unsupported component version",
    )?;
    for k in map.keys() {
        if k != "version" && !T::Component::FIELDS.iter().any(|(f, _)| k == f) {
            return Err(Error(format!("unknown field {k}")));
        }
    }
    for hint in T::Component::HINTS {
        if let Some(v) = map.get(hint.field) {
            hint.validate_value(v)?;
        }
    }
    // Read the stored values by reference. The generated transient defaults
    // supply extra fields without copying nested arrays or material maps.
    let mut defaults = Map::new();
    T::Component::init_transients(&mut defaults)?;
    let fields = map
        .iter()
        .filter(|(key, _)| key.as_str() != "version")
        .chain(defaults.iter())
        .map(|(key, value)| (key.as_str(), value));
    T::deserialize(serde::de::value::MapDeserializer::<_, serde_json::Error>::new(fields))
        .map_err(|e| Error(format!("{}: {e}", T::Component::KEY)))
}

// TOML has no unit value. Optional members of nested style and widget objects
// follow the same absence rule as top-level optional fields.
pub fn omit_absent_fields(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.retain(|_, item| !item.is_null());
            for item in map.values_mut() {
                omit_absent_fields(item)
            }
        }
        Value::Array(items) => {
            for item in items {
                omit_absent_fields(item)
            }
        }
        _ => {}
    }
}

pub fn encode<T: ComponentFields>(item: &T) -> Result<Value> {
    let mut value = serde_json::to_value(item).map_err(|e| Error(e.to_string()))?;
    omit_absent_fields(&mut value);
    let map = value
        .as_object_mut()
        .ok_or_else(|| Error("component must be a table".into()))?;
    map.retain(|k, v| !v.is_null() && T::Component::FIELDS.iter().any(|(f, _)| k == f));
    map.insert("version".into(), json!(T::Component::VERSION));
    Ok(value)
}

#[derive(Clone)]
enum JsonStep {
    Key(String),
    Index(usize),
}

fn get_at_mut<'a>(mut cur: &'a mut Value, path: &[JsonStep]) -> &'a mut Value {
    for step in path {
        cur = match step {
            JsonStep::Key(k) => cur.as_object_mut().unwrap().get_mut(k).unwrap(),
            JsonStep::Index(i) => &mut cur.as_array_mut().unwrap()[*i],
        };
    }
    cur
}

/// Recursively removes object keys (including nested objects and array-of-object elements)
/// whenever `verify(root)` confirms the pruned value still deserializes identically.
pub fn prune_json_value_with(
    root: &mut Value,
    protected_root_keys: &[&str],
    verify: &dyn Fn(&Value) -> bool,
) {
    fn walk(
        root: &mut Value,
        path: &mut Vec<JsonStep>,
        protected_root_keys: &[&str],
        verify: &dyn Fn(&Value) -> bool,
    ) {
        let is_root = path.is_empty();
        match get_at_mut(root, path) {
            Value::Object(map) => {
                let keys: Vec<String> = map.keys().cloned().collect();
                for k in keys {
                    if is_root && protected_root_keys.contains(&k.as_str()) {
                        continue;
                    }
                    let saved = get_at_mut(root, path)
                        .as_object_mut()
                        .unwrap()
                        .remove(&k)
                        .unwrap();
                    if verify(root) {
                        continue;
                    }
                    get_at_mut(root, path)
                        .as_object_mut()
                        .unwrap()
                        .insert(k.clone(), saved);
                    let recurse = matches!(
                        get_at_mut(root, path).as_object().unwrap().get(&k),
                        Some(Value::Object(_) | Value::Array(_))
                    );
                    if recurse {
                        path.push(JsonStep::Key(k));
                        walk(root, path, protected_root_keys, verify);
                        path.pop();
                    }
                }
            }
            Value::Array(items) => {
                let len = items.len();
                for idx in 0..len {
                    let recurse = matches!(
                        get_at_mut(root, path).as_array().unwrap().get(idx),
                        Some(Value::Object(_) | Value::Array(_))
                    );
                    if recurse {
                        path.push(JsonStep::Index(idx));
                        walk(root, path, protected_root_keys, verify);
                        path.pop();
                    }
                }
            }
            _ => {}
        }
    }
    let mut path = Vec::new();
    walk(root, &mut path, protected_root_keys, verify);
}

/// Serializes `value` without nulls and recursively prunes every field that `T`'s `serde`
/// defaults restore identically on deserialization.
pub fn prune_serde_defaults<T: Serialize + DeserializeOwned + PartialEq>(
    value: &T,
    protected_root_keys: &[&str],
) -> Result<Value> {
    let mut root = serde_json::to_value(value).map_err(|e| Error(e.to_string()))?;
    omit_absent_fields(&mut root);
    prune_json_value_with(&mut root, protected_root_keys, &|cand| {
        serde_json::from_value::<T>(cand.clone())
            .ok()
            .is_some_and(|restored| &restored == value)
    });
    Ok(root)
}

pub fn compact_component<T: ComponentFields>(data: &Value) -> Result<Value> {
    let item = decode::<T>(data)?;
    let canonical = encode(&item)?;
    let mut root = canonical.clone();
    prune_json_value_with(&mut root, &["version"], &|cand| {
        decode::<T>(cand)
            .and_then(|restored| encode(&restored))
            .ok()
            .as_ref()
            == Some(&canonical)
    });
    if T::Component::VERSION == 1
        && let Some(map) = root.as_object_mut()
    {
        map.remove("version");
    }
    Ok(root)
}

#[derive(Serialize)]
pub struct Descriptor {
    #[serde(skip)]
    pub component_type: std::any::TypeId,
    #[serde(skip)]
    pub column: Option<ColumnSchema>,
    #[serde(skip)]
    pub column_adapter: Option<ColumnAdapter>,
    pub key: &'static str,
    pub version: u32,
    pub addable: bool,
    pub meta: ComponentMeta,
    pub hints: &'static [FieldHint],
    #[serde(skip_serializing_if = "<[FieldMeta]>::is_empty")]
    pub targets: &'static [FieldMeta],
    pub fields: &'static [(&'static str, &'static str)],
    #[serde(skip)]
    pub insert: fn(&mut EcsWorld, Entity, &Value) -> Result<()>,
    #[serde(skip)]
    pub remove: fn(&mut EcsWorld, Entity),
    #[serde(skip)]
    pub read: fn(&EcsWorld, Entity) -> Result<Option<Value>>,
    #[serde(skip)]
    pub validate: fn(&Value) -> Result<()>,
    #[serde(skip)]
    pub canonicalize: fn(&Value) -> Result<Value>,
    #[serde(skip)]
    pub compact: fn(&Value) -> Result<Value>,
}

#[derive(Default)]
pub struct Registry(pub BTreeMap<&'static str, Descriptor>);

impl Registry {
    pub fn register<T: FalxComponent>(&mut self) -> Result<()> {
        ensure(
            !self.0.contains_key(T::KEY),
            &format!("duplicate component {}", T::KEY),
        )?;
        let mut fields = BTreeSet::new();
        for (k, _) in T::FIELDS {
            ensure(
                *k != "version" && fields.insert(k),
                "reserved or duplicate field",
            )?;
        }
        for hint in T::HINTS {
            hint.validate_definition()?;
        }
        let mut targets = BTreeSet::new();
        for target in T::TARGETS {
            ensure(
                fields.contains(&target.key) && targets.insert(target.key),
                "missing or duplicate binding target",
            )?;
        }
        if !T::PERSISTENT {
            return Ok(());
        }
        if let Some(schema) = T::COLUMN {
            schema.validate(T::KEY, T::VERSION)?;
        }
        self.0.insert(
            T::KEY,
            Descriptor {
                component_type: std::any::TypeId::of::<T>(),
                column: T::COLUMN,
                column_adapter: T::COLUMN_ADAPTER,
                key: T::KEY,
                version: T::VERSION,
                addable: T::ADDABLE,
                meta: T::META,
                fields: T::FIELDS,
                hints: T::HINTS,
                targets: T::TARGETS,
                insert: |w, e, v| decode::<T::Fields>(v)?.install(w, e),
                remove: T::Fields::remove,
                read: T::Fields::capture,
                validate: |v| decode::<T::Fields>(v).map(|_| ()),
                canonicalize: |v| encode(&decode::<T::Fields>(v)?),
                compact: compact_component::<T::Fields>,
            },
        );
        Ok(())
    }

    pub fn get(&self, key: &str) -> Result<&Descriptor> {
        self.0
            .get(key)
            .ok_or_else(|| Error(format!("unknown component {key}")))
    }

    pub fn target(&self, component: &str, field: &str) -> Result<&'static FieldMeta> {
        self.get(component)?
            .targets
            .iter()
            .find(|f| f.key == field)
            .ok_or_else(|| Error(format!("unauthorized binding target '{component}.{field}'")))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub id: u32,
    pub components: BTreeMap<String, Value>,
}

impl Record {
    pub fn new(id: u32) -> Self {
        Self {
            id,
            components: BTreeMap::new(),
        }
    }

    pub fn put<T: ComponentFields>(&mut self, item: T) {
        if T::Component::PERSISTENT {
            self.components.insert(
                T::Component::KEY.into(),
                encode(&item).expect("invalid component data"),
            );
        }
    }

    pub fn read<T: ComponentFields>(&self) -> Result<Option<T>> {
        self.components
            .get(T::Component::KEY)
            .map(decode::<T>)
            .transpose()
    }

    pub fn require<T: ComponentFields>(&self) -> Result<T> {
        self.read::<T>()?
            .ok_or_else(|| Error(format!("entity {} missing {}", self.id, T::Component::KEY)))
    }

    pub fn install_with(&self, reg: &Registry, world: &mut EcsWorld, e: Entity) -> Result<()> {
        world.entity_mut(e).insert(PersistentId(self.id));
        for (k, v) in &self.components {
            (reg.get(k)?.insert)(world, e, v)?;
        }
        Ok(())
    }

    pub fn capture_with(reg: &Registry, world: &EcsWorld, entity: Entity) -> Result<Self> {
        let id = world
            .get::<PersistentId>(entity)
            .ok_or_else(|| Error("missing persistent id".into()))?
            .0;
        let mut rec = Self::new(id);
        for (key, desc) in &reg.0 {
            if let Some(v) = (desc.read)(world, entity)? {
                rec.components.insert(key.to_string(), v);
            }
        }
        Ok(rec)
    }

    pub fn remap(&mut self, ids: &BTreeMap<u32, u32>) {
        if let Some(id) = ids.get(&self.id) {
            self.id = *id;
        }
        for (k, v) in &mut self.components {
            if k == "falx.hierarchy" {
                remap_id(&mut v["parent"], ids);
            }
            remap_refs(v, ids);
        }
    }
}

fn remap_id(v: &mut Value, ids: &BTreeMap<u32, u32>) {
    if let Some(new) = v
        .as_u64()
        .and_then(|i| u32::try_from(i).ok())
        .and_then(|id| ids.get(&id))
    {
        *v = json!(new);
    }
}

fn remap_refs(v: &mut Value, ids: &BTreeMap<u32, u32>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "entity" {
                    remap_id(x, ids);
                } else {
                    remap_refs(x, ids);
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                remap_refs(x, ids);
            }
        }
        _ => {}
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Document {
    pub format: String,
    pub version: u32,
    pub kind: String,
    pub uid: AssetUid,
    pub name: String,
    pub next_id: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_font: Option<AssetUid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_partition: Option<WorldPartitionSettings>,
    #[serde(default)]
    pub entities: Vec<Record>,
}

pub type EntityDocument = Document;

impl Document {
    pub const SCENE_VERSION: u32 = 2;
    pub const UI_VERSION: u32 = 1;

    pub fn new(kind: &str, uid: AssetUid, name: String) -> Self {
        Self {
            kind: kind.into(),
            uid,
            name,
            format: "falx.ecs".into(),
            version: if kind == "scene" {
                Self::SCENE_VERSION
            } else {
                Self::UI_VERSION
            },
            next_id: 1,
            default_font: None,
            world_partition: None,
            entities: vec![],
        }
    }

    pub fn check_refs(&self) -> Result<()> {
        Self::check_entity_refs(&self.name, &self.entities)
    }

    pub fn check_entity_refs(name: &str, entities: &[Record]) -> Result<()> {
        let targets: BTreeMap<_, _> = entities.iter().map(|e| (e.id, e)).collect();
        for e in entities {
            for (k, data) in &e.components {
                check_refs(data, &targets, &format!("{} entity {} {k}", name, e.id))?;
            }
        }
        Ok(())
    }
}

pub(crate) fn check_refs(v: &Value, targets: &BTreeMap<u32, &Record>, ctx: &str) -> Result<()> {
    match v {
        Value::Object(m) => {
            if let Some(id) = m.get("entity").and_then(Value::as_u64) {
                let target = targets
                    .get(&(id as u32))
                    .ok_or_else(|| Error(format!("{ctx}: missing entity {id}")))?;
                if let Some(comp) = m.get("component").and_then(Value::as_str) {
                    ensure(
                        target.components.contains_key(comp),
                        &format!("{ctx}: entity {id} missing {comp}"),
                    )?;
                }
            }
            for (k, x) in m {
                if k != "entity" {
                    check_refs(x, targets, ctx)?;
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                check_refs(x, targets, ctx)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Recursively collects all non-nil `AssetUid` strings present in a JSON value.
pub fn collect_uids(value: &Value, set: &mut BTreeSet<AssetUid>) {
    match value {
        Value::Object(map) => {
            for val in map.values() {
                collect_uids(val, set);
            }
        }
        Value::Array(items) => {
            for val in items {
                collect_uids(val, set);
            }
        }
        Value::String(s) => {
            if s.len() == 36
                && let Ok(id) = AssetUid::parse(s)
                && !id.is_nil()
            {
                set.insert(id);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod registry_tests {
    use super::*;

    #[derive(Serialize, Deserialize, Component, FalxComponent)]
    #[falx(key = "test.selection", transient)]
    struct Selection {
        selected: bool,
    }

    #[test]
    fn transient_components_never_enter_the_file_registry_or_records() {
        let mut registry = Registry::default();
        registry.register::<Selection>().unwrap();
        assert!(registry.get(Selection::KEY).is_err());
        let mut record = Record::new(1);
        record.put(Selection { selected: true });
        assert!(record.components.is_empty());
        let mut world = EcsWorld::new();
        let entity = world
            .spawn((PersistentId(1), Selection { selected: true }))
            .id();
        assert!(world.get::<Selection>(entity).unwrap().selected);
        assert_eq!(
            Record::capture_with(&registry, &world, entity).unwrap(),
            record
        );
    }

    #[derive(Serialize, Deserialize, Component, FalxComponent)]
    #[falx(key = "test.sprite", addable)]
    struct Sprite {
        #[falx(label = "Move speed", min = 0, max = 32)]
        speed: f32,
        #[falx(kind = "asset:Texture")]
        texture: AssetUid,
        #[falx(choices = "walk,run")]
        state: String,
        #[falx(color)]
        tint: [f32; 3],
        #[falx(transient)]
        time: f32,
    }

    #[test]
    fn document_registration() {
        let mut reg = Registry::default();
        reg.register::<Sprite>().unwrap();
        assert!(reg.register::<Sprite>().is_err());
        let d = reg.get("test.sprite").unwrap();
        assert!(d.addable);
        let mut w = EcsWorld::new();
        let e = w
            .spawn(Sprite {
                speed: 2.,
                state: "walk".into(),
                tint: [1.0, 0.5, 0.0],
                texture: AssetUid::deterministic("test", "icon"),
                time: 5.,
            })
            .id();
        let data = (d.read)(&w, e).unwrap().unwrap();
        assert!(data.get("time").is_none());
        assert_eq!(d.hints[0].label, "Move speed");
        assert!(d.hints[2].color);
        let mut edited = data.clone();
        edited["speed"] = json!(35);
        assert!((d.validate)(&edited).is_err());
        edited["speed"] = json!(7.0);
        edited["state"] = json!("pause");
        assert!((d.validate)(&edited).is_err());
        edited["state"] = json!("run");
        (d.validate)(&edited).unwrap();
        (d.remove)(&mut w, e);
        (d.insert)(&mut w, e, &data).unwrap();
        let item = w.get::<Sprite>(e).unwrap();
        assert_eq!(item.time, 0.);
        assert_eq!(item.speed, 2.);
    }

    /// 演示用增强元数据组件
    #[derive(Serialize, Deserialize, Component, FalxComponent)]
    #[falx(
        key = "test.rich_component",
        version = 1,
        addable,
        label = "增强测试组件",
        category = "工具",
        icon = "sparkles",
        order = 42
    )]
    struct RichComponent {
        /// 自动提取的字段说明
        #[falx(
            label = "速率",
            group = "运动",
            group_order = 10,
            order = 5,
            widget = "slider",
            min = 0.0,
            max = 100.0,
            step = 0.5,
            speed = 0.25,
            unit = "m/s"
        )]
        rate: f32,
        /// 这段注释会被显式 tooltip 覆盖
        #[falx(
            label = "覆盖说明",
            group = "外观",
            tooltip = "显式优先级更高",
            color,
            hdr,
            visible_if = "rate > 0"
        )]
        glow: [f32; 3],
        #[falx(
            label = "渲染层",
            group = "渲染",
            widget = "bitflags",
            flags = "默认,角色,阴影"
        )]
        layers: u32,
        #[falx(label = "只读标识", read_only, hidden)]
        tag: String,
    }

    #[test]
    fn extended_component_meta_and_hints_serialize_and_validate() {
        let mut reg = Registry::default();
        reg.register::<RichComponent>().unwrap();
        let d = reg.get("test.rich_component").unwrap();
        assert_eq!(d.meta.label, "增强测试组件");
        assert_eq!(d.meta.category, "工具");
        assert_eq!(d.meta.icon, "sparkles");
        assert_eq!(d.meta.description, "演示用增强元数据组件");
        assert_eq!(d.meta.order, 42);

        let rate = d.hints.iter().find(|h| h.field == "rate").unwrap();
        assert_eq!(rate.label, "速率");
        assert_eq!(rate.group, "运动");
        assert_eq!(rate.group_order, Some(10));
        assert_eq!(rate.order, Some(5));
        assert_eq!(rate.tooltip, "自动提取的字段说明");
        assert_eq!(rate.widget, "slider");
        assert_eq!(rate.step, Some(0.5));
        assert_eq!(rate.speed, Some(0.25));
        assert_eq!(rate.unit, "m/s");

        let glow = d.hints.iter().find(|h| h.field == "glow").unwrap();
        assert_eq!(glow.tooltip, "显式优先级更高");
        assert!(glow.color && glow.hdr);
        assert_eq!(glow.visible_if, "rate > 0");

        let layers = d.hints.iter().find(|h| h.field == "layers").unwrap();
        assert_eq!(layers.widget, "bitflags");
        assert_eq!(layers.flags, &["默认", "角色", "阴影"]);

        let tag = d.hints.iter().find(|h| h.field == "tag").unwrap();
        assert!(tag.read_only && tag.hidden);
    }

    #[test]
    fn invalid_hint_metadata_is_rejected_on_register() {
        #[derive(Serialize, Deserialize, Component, FalxComponent)]
        #[falx(key = "test.bad_step", addable)]
        struct BadStep {
            #[falx(step = 0.0)]
            x: f32,
        }
        let mut reg = Registry::default();
        assert!(reg.register::<BadStep>().is_err());
    }
}
