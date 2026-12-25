//! A record is a wire representation. The registered component on an Entity is authoritative.
use super::{Component, EcsWorld, Entity, fields::*};
use crate::{
    fileloader::uid::AssetUid,
    foundation::{Error, Result, ensure},
};
pub use crate::foundation::property_meta::{ComponentMeta, FieldHint, PropertyUiMeta};
pub use falx_component_macros::FalxComponent;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

#[derive(Component, Clone, Copy, Debug)]
pub struct PersistentId(pub u32);

pub trait FalxComponent: Component + Serialize + DeserializeOwned {
    const KEY: &'static str;
    const VERSION: u32;
    const ADDABLE: bool;
    const PERSISTENT: bool;
    const META: ComponentMeta = ComponentMeta::EMPTY;
    const HINTS: &'static [FieldHint] = &[];
    const FIELDS: &'static [(&'static str, &'static str)];
    fn init_transients(values: &mut Map<String, Value>) -> Result<()>;
}
fn decode<T: FalxComponent>(data: &Value) -> Result<T> {
    let mut map = data
        .as_object()
        .ok_or_else(|| Error("component must be a table".into()))?
        .clone();
    ensure(
        map.remove("version") == Some(json!(T::VERSION)),
        "unsupported component version",
    )?;
    for k in map.keys() {
        ensure(
            T::FIELDS.iter().any(|(f, _)| k == f),
            &format!("unknown field {k}"),
        )?;
    }
    for hint in T::HINTS {
        if let Some(v) = map.get(hint.field) {
            hint.validate_value(v)?;
        }
    }
    T::init_transients(&mut map)?;
    serde_json::from_value(Value::Object(map)).map_err(|e| Error(format!("{}: {e}", T::KEY)))
}
// TOML has no unit value. Optional members of nested style and widget objects
// follow the same absence rule as top-level optional fields.
fn omit_absent_fields(value: &mut Value) {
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
pub fn encode<T: FalxComponent>(item: &T) -> Result<Value> {
    let mut value = serde_json::to_value(item).map_err(|e| Error(e.to_string()))?;
    omit_absent_fields(&mut value);
    let map = value
        .as_object_mut()
        .ok_or_else(|| Error("component must be a table".into()))?;
    map.retain(|k, v| !v.is_null() && T::FIELDS.iter().any(|(f, _)| k == f));
    map.insert("version".into(), json!(T::VERSION));
    Ok(value)
}

#[derive(Serialize)]
pub struct Descriptor {
    pub key: &'static str,
    pub version: u32,
    pub addable: bool,
    pub meta: ComponentMeta,
    pub hints: &'static [FieldHint],
    pub fields: &'static [(&'static str, &'static str)],
    #[serde(skip)]
    pub insert: fn(&mut EcsWorld, Entity, &Value) -> Result<()>,
    #[serde(skip)]
    pub remove: fn(&mut EcsWorld, Entity),
    #[serde(skip)]
    pub read: fn(&EcsWorld, Entity) -> Result<Option<Value>>,
    #[serde(skip)]
    pub validate: fn(&Value) -> Result<()>,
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
        if !T::PERSISTENT {
            return Ok(());
        }
        self.0.insert(
            T::KEY,
            Descriptor {
                key: T::KEY,
                version: T::VERSION,
                addable: T::ADDABLE,
                meta: T::META,
                fields: T::FIELDS,
                hints: T::HINTS,
                insert: |w, e, v| {
                    let c = decode::<T>(v)?;
                    w.entity_mut(e).insert(c);
                    Ok(())
                },
                remove: |w, e| {
                    w.entity_mut(e).remove::<T>();
                },
                read: |w, e| w.get::<T>(e).map(encode).transpose(),
                validate: |v| decode::<T>(v).map(|_| ()),
            },
        );
        Ok(())
    }
    pub fn get(&self, key: &str) -> Result<&Descriptor> {
        self.0
            .get(key)
            .ok_or_else(|| Error(format!("unknown component {key}")))
    }
}
pub fn registry() -> &'static Registry {
    static DATA: OnceLock<Registry> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut reg = Registry::default();
        super::fields::register(&mut reg).expect("invalid component registration");
        reg
    })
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
    pub fn put<T: FalxComponent>(&mut self, item: T) {
        if T::PERSISTENT {
            self.components.insert(
                T::KEY.into(),
                encode(&item).expect("invalid component data"),
            );
        }
    }
    pub fn read<T: FalxComponent>(&self) -> Result<Option<T>> {
        self.components.get(T::KEY).map(decode::<T>).transpose()
    }
    pub fn require<T: FalxComponent>(&self) -> Result<T> {
        self.read::<T>()?
            .ok_or_else(|| Error(format!("entity {} missing {}", self.id, T::KEY)))
    }
    pub fn install(&self, world: &mut EcsWorld, e: Entity) -> Result<()> {
        world.entity_mut(e).insert(PersistentId(self.id));
        for (k, v) in &self.components {
            (registry().get(k)?.insert)(world, e, v)?;
        }
        Ok(())
    }
    pub fn capture(world: &EcsWorld, entity: Entity) -> Result<Self> {
        let id = world
            .get::<PersistentId>(entity)
            .ok_or_else(|| Error("missing persistent id".into()))?
            .0;
        let mut rec = Self::new(id);
        for (key, desc) in &registry().0 {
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
            if k == Hierarchy::KEY {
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
                    remap_refs(x, ids)
                }
            }
        }
        Value::Array(a) => {
            for x in a {
                remap_refs(x, ids)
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
    #[serde(default)]
    pub entities: Vec<Record>,
}
impl Document {
    pub fn new(kind: &str, uid: AssetUid, name: String) -> Self {
        Self {
            kind: kind.into(),
            uid,
            name,
            format: "falx.ecs".into(),
            version: 1,
            next_id: 1,
            default_font: None,
            entities: vec![],
        }
    }
    pub fn normalize(&mut self) -> Result<()> {
        ensure(
            self.format == "falx.ecs"
                && self.version == 1
                && !self.uid.is_nil()
                && matches!(self.kind.as_str(), "scene" | "ui"),
            "invalid ECS document header or unsupported format",
        )?;
        let mut records = BTreeMap::new();
        let mut siblings: BTreeMap<Option<u32>, BTreeMap<u32, u32>> = BTreeMap::new();
        ensure(self.next_id > 0, "invalid next_id")?;
        for e in &self.entities {
            ensure(
                e.id > 0 && e.id < self.next_id && records.insert(e.id, e).is_none(),
                &format!("invalid or duplicate entity {}", e.id),
            )?;
            for (k, v) in &e.components {
                registry()
                    .get(k)
                    .and_then(|d| (d.validate)(v))
                    .map_err(|err| Error(format!("entity {} {k}: {err}", e.id)))?;
            }
            let h = e.require::<Hierarchy>()?;
            ensure(
                siblings
                    .entry(h.parent)
                    .or_default()
                    .insert(h.order, e.id)
                    .is_none(),
                &format!("duplicate sibling order {} for {:?}", h.order, h.parent),
            )?;
            let ui = self.kind == "ui";
            ensure(
                e.components.contains_key(Pose::KEY) != ui
                    && e.components.contains_key(Layout::KEY) == ui,
                &format!("invalid transform for entity {}", e.id),
            )?;
            e.require::<DisplayName>()?;
            if let Some(behaviors) = e.read::<Behaviors>()? {
                let mut keys = BTreeSet::new();
                for b in behaviors.bindings {
                    ensure(
                        !b.behavior.is_nil() && b.key != 0 && keys.insert(b.key),
                        &format!("invalid behavior binding on {}", e.id),
                    )?;
                }
            }
        }
        for id in siblings.keys().flatten() {
            ensure(records.contains_key(id), &format!("missing parent {id}"))?;
        }
        let mut pending: Vec<_> = siblings
            .remove(&None)
            .unwrap_or_default()
            .into_values()
            .rev()
            .collect();
        let mut ordered = Vec::with_capacity(records.len());
        while let Some(id) = pending.pop() {
            ordered.push(records.remove(&id).unwrap().clone());
            if let Some(children) = siblings.remove(&Some(id)) {
                pending.extend(children.into_values().rev());
            }
        }
        if let Some(id) = records.keys().next() {
            return Err(Error(format!("hierarchy cycle at {id}")));
        }
        self.entities = ordered;
        Ok(())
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
    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.default_font);
        for e in &self.entities {
            ids.extend(e.dependencies())
        }
        ids.into_iter().collect()
    }
}
impl Record {
    pub fn dependencies(&self) -> BTreeSet<AssetUid> {
        self.filtered_dependencies(|_| true)
    }
    /// A mesh on the same entity must not delay behavior/UI startup.
    pub fn startup_dependencies(&self) -> BTreeSet<AssetUid> {
        self.filtered_dependencies(|key| matches!(key, Behaviors::KEY | UiDocument::KEY))
    }
    fn filtered_dependencies(&self, include: impl Fn(&str) -> bool) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        for (key, v) in &self.components {
            if !include(key) {
                continue;
            }
            if let Ok(desc) = registry().get(key) {
                for (f, kind) in desc.fields {
                    if kind.contains("AssetUid") || kind.starts_with("asset:") {
                        collect(&v[*f], true, &mut ids);
                    }
                }
            }
            collect(v, false, &mut ids);
        }
        ids
    }
}
fn check_refs(v: &Value, targets: &BTreeMap<u32, &Record>, path: &str) -> Result<()> {
    match v {
        Value::Object(m) => {
            if let Some(id) = m.get("entity").and_then(Value::as_u64) {
                let target = u32::try_from(id)
                    .ok()
                    .and_then(|id| targets.get(&id))
                    .ok_or_else(|| Error(format!("{path} references missing entity {id}")))?;
                if let Some(c) = m.get("component").and_then(Value::as_str) {
                    ensure(
                        target.components.contains_key(c),
                        &format!("{path}: {id} missing {c}"),
                    )?;
                }
            }
            for (k, v) in m {
                if v.is_object() || v.is_array() {
                    check_refs(v, targets, &format!("{path}.{k}"))?;
                }
            }
        }
        Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                check_refs(v, targets, &format!("{path}[{i}]"))?;
            }
        }
        _ => {}
    }
    Ok(())
}
fn collect(v: &Value, asset: bool, set: &mut BTreeSet<AssetUid>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                collect(
                    x,
                    asset || matches!(k.as_str(), "asset" | "behavior" | "texture" | "font"),
                    set,
                )
            }
        }
        Value::Array(a) => {
            for x in a {
                collect(x, asset, set)
            }
        }
        Value::String(s) if asset => {
            if let Ok(id) = AssetUid::parse(s)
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

        // Serialized JSON matches PropertyUiMeta shape
        let wire = serde_json::to_value(rate).unwrap();
        assert_eq!(wire["field"], "rate");
        assert_eq!(wire["widget"], "slider");
        assert_eq!(wire["unit"], "m/s");
        assert_eq!(wire["tooltip"], "自动提取的字段说明");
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
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> Document {
        serde_json::from_value(json!({
            "format":"falx.ecs","version":1,"uid":"e8784d57-17c9-5250-b7a8-fceb614b8e20",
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
        d.entities[2].components.insert("falx.behaviors".into(),json!({"version":1,"bindings":[{"key":1,"behavior":d.uid,"overrides":{"lamp":{"entity":7}}}]}));
        assert!(d.for_play().unwrap_err().0.contains("lamp"));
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
}
