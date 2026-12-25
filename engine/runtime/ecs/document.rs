//! A record is a wire representation. The registered component on an Entity is authoritative.
use super::{Component, EcsWorld, Entity, fields::*};
use crate::{
    fileloader::uid::{AssetUid, ResourceKind},
    foundation::{Error, Result, ensure},
    scene::lifecycle::AssetLoadMode,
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
    let version = map.remove("version").unwrap_or_else(|| json!(1));
    ensure(
        version == json!(T::VERSION),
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

fn compact_component<T: FalxComponent>(data: &Value) -> Result<Value> {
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
    if T::VERSION == 1
        && let Some(map) = root.as_object_mut()
    {
        map.remove("version");
    }
    Ok(root)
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
                canonicalize: |v| encode(&decode::<T>(v)?),
                compact: compact_component::<T>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub world_partition: Option<crate::fileloader::world_streaming::WorldPartitionSettings>,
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
            world_partition: None,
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
        if let Some(wp) = &self.world_partition {
            wp.validate()?;
        }
        let mut records = BTreeMap::new();
        let mut siblings: BTreeMap<Option<u32>, BTreeMap<u32, u32>> = BTreeMap::new();
        ensure(self.next_id > 0, "invalid next_id")?;
        for e in &mut self.entities {
            ensure(
                e.id > 0 && e.id < self.next_id && !records.contains_key(&e.id),
                &format!("invalid or duplicate entity {}", e.id),
            )?;
            for (k, v) in &mut e.components {
                *v = registry()
                    .get(k)
                    .and_then(|d| (d.canonicalize)(v))
                    .map_err(|err| Error(format!("entity {} {k}: {err}", e.id)))?;
            }
            if !e.components.contains_key(Visible::KEY) {
                e.put(Visible { value: true });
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
            if let Some(sub) = e.read::<SubLevelSpec>()? {
                sub.validate()
                    .map_err(|err| Error(format!("entity {} {}: {err}", e.id, SubLevelSpec::KEY)))?;
            }
            if let Some(lod) = e.read::<LodGroupSpec>()? {
                lod.validate()
                    .map_err(|err| Error(format!("entity {} {}: {err}", e.id, LodGroupSpec::KEY)))?;
            }
            if let Some(proxy) = e.read::<HlodProxySpec>()? {
                proxy.validate().map_err(|err| {
                    Error(format!("entity {} {}: {err}", e.id, HlodProxySpec::KEY))
                })?;
            }
            records.insert(e.id, e.clone());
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
            ordered.push(records.remove(&id).unwrap());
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
                if k == Visible::KEY && decode::<Visible>(v)?.value {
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
        self.all_package_dependencies()
    }
    pub fn all_package_dependencies(&self) -> Vec<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.default_font);
        for e in &self.entities {
            ids.extend(e.all_package_dependencies())
        }
        ids.into_iter().collect()
    }
    pub fn startup_dependencies(&self) -> Vec<AssetUid> {
        let mut ids = BTreeSet::new();
        ids.extend(self.default_font);
        for e in &self.entities {
            ids.extend(e.startup_dependencies())
        }
        ids.into_iter().collect()
    }
}
impl Record {
    pub fn load_mode(&self) -> AssetLoadMode {
        self.read::<LoadModeSpec>()
            .ok()
            .flatten()
            .map_or(AssetLoadMode::Auto, |m| m.mode)
    }

    pub fn is_visible(&self) -> bool {
        self.read::<Visible>()
            .ok()
            .flatten()
            .is_none_or(|v| v.value)
    }

    /// Returns ALL assets referenced by this entity (including hidden entities, `OnDemand`,
    /// `SoftAssetRef`, all LOD tiers, and `SubLevel` references) for packaging and analysis.
    pub fn all_package_dependencies(&self) -> BTreeSet<AssetUid> {
        self.filtered_dependencies(|_| true, true)
    }

    pub fn dependencies(&self) -> BTreeSet<AssetUid> {
        self.all_package_dependencies()
    }

    /// Returns assets that MUST be ready for startup/first-frame activation:
    /// - `Behaviors` and `UiDocument` (excluding `soft_asset` / `SoftAssetRef` fields)
    /// - Heavy render assets ONLY when `LoadMode::AlwaysResident` is explicitly set
    ///   (and for `LodGroupSpec`, strictly only the `entry_lod` tier).
    /// Hidden `Auto` entities, `OnDemand` entities, `SoftAssetRef`, and non-entry LOD tiers
    /// are excluded.
    pub fn startup_dependencies(&self) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        if let Ok(Some(behaviors)) = self.read::<Behaviors>() {
            for b in behaviors.bindings {
                if !b.behavior.is_nil() {
                    ids.insert(b.behavior);
                }
            }
        }
        if let Ok(Some(ui)) = self.read::<UiDocument>()
            && !ui.asset.is_nil()
        {
            ids.insert(ui.asset);
        }
        if self.load_mode() == AssetLoadMode::AlwaysResident {
            for (uid, _) in self.render_stream_dependencies(true) {
                ids.insert(uid);
            }
        }
        ids
    }

    /// Returns typed assets to enqueue when an unpartitioned `SceneAsset` or persistent `Section 0`
    /// is loaded:
    /// - Always enqueues `Behaviors` and `UiDocument` (excluding `SoftAssetRef`).
    /// - Enqueues heavy render assets (`MeshRenderer`, `LodGroup` entry tier only, `Environment`,
    ///   `Animator`) ONLY when `LoadMode::AlwaysResident` or (`LoadMode::Auto && Visible(true)`).
    /// - Skips hidden `Auto` entities, `OnDemand` entities, non-entry LOD tiers, and `SubLevel`
    ///   child scenes (handled by Stage 2 streaming).
    pub fn initial_stream_dependencies(&self) -> Vec<(AssetUid, ResourceKind)> {
        let mut out = Vec::new();
        let mut seen = BTreeSet::new();
        let mut push = |uid: AssetUid, kind: ResourceKind| {
            if !uid.is_nil() && seen.insert((uid, kind)) {
                out.push((uid, kind));
            }
        };
        if let Ok(Some(behaviors)) = self.read::<Behaviors>() {
            for b in behaviors.bindings {
                push(b.behavior, ResourceKind::Behavior);
            }
        }
        if let Ok(Some(ui)) = self.read::<UiDocument>() {
            push(ui.asset, ResourceKind::UiLayout);
        }
        let should_stream_render = match self.load_mode() {
            AssetLoadMode::AlwaysResident => true,
            AssetLoadMode::Auto => self.is_visible(),
            AssetLoadMode::OnDemand => false,
        };
        if should_stream_render {
            for (uid, kind) in self.render_stream_dependencies(true) {
                push(uid, kind);
            }
        }
        out
    }

    fn render_stream_dependencies(&self, entry_lod_only: bool) -> Vec<(AssetUid, ResourceKind)> {
        let mut out = Vec::new();
        if let Ok(Some(mr)) = self.read::<MeshRendererSpec>() {
            if !mr.mesh.is_nil() {
                out.push((mr.mesh, ResourceKind::Mesh));
            }
            for mat in mr.materials.into_iter().flatten() {
                if !mat.is_nil() {
                    out.push((mat, ResourceKind::Material));
                }
            }
            if let Some(lm) = mr.lightmap
                && !lm.texture.is_nil()
            {
                out.push((lm.texture, ResourceKind::Texture));
            }
        }
        if let Ok(Some(lod)) = self.read::<LodGroupSpec>() {
            if entry_lod_only {
                if let Some(level) = lod.levels.get(lod.entry_lod as usize) {
                    if !level.mesh.is_nil() {
                        out.push((level.mesh, ResourceKind::Mesh));
                    }
                    for mat in level.materials.iter().flatten() {
                        if !mat.is_nil() {
                            out.push((*mat, ResourceKind::Material));
                        }
                    }
                }
            } else {
                for level in &lod.levels {
                    if !level.mesh.is_nil() {
                        out.push((level.mesh, ResourceKind::Mesh));
                    }
                    for mat in level.materials.iter().flatten() {
                        if !mat.is_nil() {
                            out.push((*mat, ResourceKind::Material));
                        }
                    }
                }
            }
        }
        if let Ok(Some(env)) = self.read::<EnvironmentSpec>()
            && let Some(ibl) = env.ibl
            && !ibl.is_nil()
        {
            out.push((ibl, ResourceKind::Ibl));
        }
        if let Ok(Some(anim)) = self.read::<AnimatorSpec>()
            && !anim.clip.is_nil()
        {
            out.push((anim.clip, ResourceKind::AnimationClip));
        }
        out
    }

    fn filtered_dependencies(
        &self,
        include: impl Fn(&str) -> bool,
        include_soft: bool,
    ) -> BTreeSet<AssetUid> {
        let mut ids = BTreeSet::new();
        for (key, v) in &self.components {
            if !include(key) {
                continue;
            }
            if let Ok(desc) = registry().get(key) {
                for (f, kind) in desc.fields {
                    let is_soft = kind.contains("SoftAssetRef");
                    if is_soft && !include_soft {
                        continue;
                    }
                    if kind.contains("AssetUid") || kind.starts_with("asset:") || is_soft {
                        collect(&v[*f], true, include_soft, &mut ids);
                    }
                }
            }
            collect(v, false, include_soft, &mut ids);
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
fn collect(v: &Value, asset: bool, include_soft: bool, set: &mut BTreeSet<AssetUid>) {
    match v {
        Value::Object(m) => {
            for (k, x) in m {
                if k == "soft_asset" {
                    if include_soft {
                        collect(x, true, include_soft, set);
                    }
                    continue;
                }
                collect(
                    x,
                    asset
                        || matches!(
                            k.as_str(),
                            "asset"
                                | "behavior"
                                | "texture"
                                | "font"
                                | "mesh"
                                | "materials"
                                | "scene"
                                | "proxy_mesh"
                                | "proxy_materials"
                                | "proxy_scene"
                                | "clip"
                                | "ibl"
                        ),
                    include_soft,
                    set,
                )
            }
        }
        Value::Array(a) => {
            for x in a {
                collect(x, asset, include_soft, set)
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

    #[test]
    fn streaming_components_roundtrip_and_dependency_classification() {
        use crate::fileloader::world_streaming::LodMetric;

        let sub_scene = AssetUid::deterministic("test", "outpost_east");
        let proxy_mesh = AssetUid::deterministic("test", "outpost_proxy_mesh");
        let proxy_mat = AssetUid::deterministic("test", "outpost_proxy_mat");
        let lod0_mesh = AssetUid::deterministic("test", "bldg_lod0");
        let lod1_mesh = AssetUid::deterministic("test", "bldg_lod1");
        let lod2_mesh = AssetUid::deterministic("test", "bldg_lod2");
        let lod2_mat = AssetUid::deterministic("test", "bldg_lod2_mat");
        let hidden_mesh = AssetUid::deterministic("test", "codex_hidden_mesh");
        let resident_mesh = AssetUid::deterministic("test", "hero_always_mesh");
        let on_demand_mesh = AssetUid::deterministic("test", "boss_ondemand_mesh");
        let soft_tex = AssetUid::deterministic("test", "soft_banner_tex");
        let beh_uid = AssetUid::deterministic("test", "ctrl_behavior");

        let mut doc = Document::new(
            "scene",
            AssetUid::deterministic("test", "world_root"),
            "WorldRoot".into(),
        );
        doc.next_id = 10;

        // 1. SubLevel + HlodProxy + DataLayers entity
        let mut r1 = Record::new(1);
        r1.put(DisplayName { value: "OutpostSubLevel".into() });
        r1.put(Hierarchy { parent: None, order: 0 });
        r1.put(Pose { translation: [100.0, 0.0, 0.0], rotation: [0.0; 3], scale: [1.0; 3] });
        r1.put(Visible { value: true });
        r1.put(SubLevelSpec {
            scene: sub_scene,
            bounds_override: Some(([-20.0; 3], [20.0; 3])),
            max_range: 256.0,
            data_layers: vec!["base".into()],
            proxy_mesh: Some(proxy_mesh),
            proxy_materials: vec![Some(proxy_mat)],
            proxy_scene: None,
            proxy_max_range: Some(800.0),
            partition_buckets: true,
        });
        r1.put(HlodProxySpec {
            group_id: 7,
            own_bounds: ([100.0, 0.0, 0.0], 30.0),
            split_threshold: 200.0,
            max_range: 800.0,
            next_group_id: None,
            next_bounds: None,
            next_threshold: None,
        });
        r1.put(DataLayersSpec { layers: vec!["base".into(), "day".into()] });

        // 2. Hidden Auto entity (e.g. codex showcase) -> excluded from startup & initial stream
        let mut r2 = Record::new(2);
        r2.put(DisplayName { value: "HiddenCodex".into() });
        r2.put(Hierarchy { parent: None, order: 1 });
        r2.put(Pose { translation: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] });
        r2.put(Visible { value: false });
        r2.put(LoadModeSpec { mode: AssetLoadMode::Auto });
        r2.put(MeshRendererSpec {
            mesh: hidden_mesh,
            materials: vec![None],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        });

        // 3. Hidden AlwaysResident entity -> INCLUDED in startup & initial stream
        let mut r3 = Record::new(3);
        r3.put(DisplayName { value: "PrewarmedHero".into() });
        r3.put(Hierarchy { parent: None, order: 2 });
        r3.put(Pose { translation: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] });
        r3.put(Visible { value: false });
        r3.put(LoadModeSpec { mode: AssetLoadMode::AlwaysResident });
        r3.put(MeshRendererSpec {
            mesh: resident_mesh,
            materials: vec![None],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        });

        // 4. Visible OnDemand entity -> excluded from startup & initial stream
        let mut r4 = Record::new(4);
        r4.put(DisplayName { value: "OnDemandBoss".into() });
        r4.put(Hierarchy { parent: None, order: 3 });
        r4.put(Pose { translation: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] });
        r4.put(Visible { value: true });
        r4.put(LoadModeSpec { mode: AssetLoadMode::OnDemand });
        r4.put(MeshRendererSpec {
            mesh: on_demand_mesh,
            materials: vec![None],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
            render_layer_mask: 1,
        });

        // 5. Multi-LOD visible Auto entity + Behavior with soft_asset ref
        let mut r5 = Record::new(5);
        r5.put(DisplayName { value: "BuildingLod".into() });
        r5.put(Hierarchy { parent: None, order: 4 });
        r5.put(Pose { translation: [10.0, 0.0, 0.0], rotation: [0.0; 3], scale: [1.0; 3] });
        r5.put(Visible { value: true });
        r5.put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![
                LodLevelSpec { mesh: lod0_mesh, materials: vec![None], threshold: 40.0 },
                LodLevelSpec { mesh: lod1_mesh, materials: vec![None], threshold: 100.0 },
                LodLevelSpec { mesh: lod2_mesh, materials: vec![Some(lod2_mat)], threshold: 200.0 },
            ],
            replaces_group: Some(7),
            entry_lod: 2,
        });
        let mut overrides = BTreeMap::new();
        overrides.insert("soft_asset".into(), json!(soft_tex.to_canonical()));
        r5.put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: beh_uid,
                enabled: true,
                overrides,
            }],
        });

        doc.entities = vec![r1, r2, r3, r4, r5];
        doc.normalize().unwrap();

        // Install & capture roundtrip through EcsWorld for all 5 new persistent components.
        let mut ecs = EcsWorld::new();
        let e1 = ecs.spawn_empty().id();
        doc.entities[0].install(&mut ecs, e1).unwrap();
        assert_eq!(Record::capture(&ecs, e1).unwrap(), doc.entities[0]);
        let e5 = ecs.spawn_empty().id();
        doc.entities[4].install(&mut ecs, e5).unwrap();
        assert_eq!(Record::capture(&ecs, e5).unwrap(), doc.entities[4]);

        // Startup dependencies: beh_uid + resident_mesh ONLY!
        let startup: BTreeSet<_> = doc.startup_dependencies().into_iter().collect();
        assert!(startup.contains(&beh_uid));
        assert!(startup.contains(&resident_mesh));
        assert!(!startup.contains(&hidden_mesh));
        assert!(!startup.contains(&on_demand_mesh));
        assert!(!startup.contains(&lod0_mesh));
        assert!(!startup.contains(&lod1_mesh));
        assert!(!startup.contains(&soft_tex));

        // Initial stream dependencies on r5 (visible LodGroup): entry_lod (LOD2) + behavior, NOT LOD0/LOD1/soft_tex.
        let r5_stream: BTreeSet<_> = doc.entities[4]
            .initial_stream_dependencies()
            .into_iter()
            .map(|(u, _)| u)
            .collect();
        assert!(r5_stream.contains(&beh_uid));
        assert!(r5_stream.contains(&lod2_mesh));
        assert!(r5_stream.contains(&lod2_mat));
        assert!(!r5_stream.contains(&lod0_mesh));
        assert!(!r5_stream.contains(&lod1_mesh));
        assert!(!r5_stream.contains(&soft_tex));

        // Hidden Auto & Visible OnDemand have ZERO initial stream deps.
        assert!(doc.entities[1].initial_stream_dependencies().is_empty());
        assert!(doc.entities[3].initial_stream_dependencies().is_empty());

        // Full package discovery preserves EVERY asset (hidden, OnDemand, all LODs, SubLevel, SoftAssetRef).
        let all_pkg: BTreeSet<_> = doc.all_package_dependencies().into_iter().collect();
        for expected in [
            sub_scene,
            proxy_mesh,
            proxy_mat,
            lod0_mesh,
            lod1_mesh,
            lod2_mesh,
            lod2_mat,
            hidden_mesh,
            resident_mesh,
            on_demand_mesh,
            soft_tex,
            beh_uid,
        ] {
            assert!(all_pkg.contains(&expected), "missing {expected} from all_package_dependencies");
        }

        // Validation rejects out-of-range entry_lod and nil SubLevel scene.
        let mut bad_lod = doc.clone();
        bad_lod.entities[4].put(LodGroupSpec {
            metric: LodMetric::Distance,
            max_range: 200.0,
            hysteresis_ratio: 0.1,
            preload_margin_ratio: 0.15,
            levels: vec![LodLevelSpec { mesh: lod0_mesh, materials: vec![], threshold: 50.0 }],
            replaces_group: None,
            entry_lod: 2,
        });
        assert!(bad_lod.normalize().is_err());

        let mut bad_sub = doc.clone();
        bad_sub.entities[0].put(SubLevelSpec {
            scene: AssetUid::NIL,
            bounds_override: None,
            max_range: 100.0,
            data_layers: vec![],
            proxy_mesh: None,
            proxy_materials: vec![],
            proxy_scene: None,
            proxy_max_range: None,
            partition_buckets: true,
        });
        assert!(bad_sub.normalize().is_err());
    }

    #[test]
    fn compact_document_prunes_defaults_and_preserves_full_encode() {
        use crate::fileloader::{
            cooked::{LightKind, UiRectDef, UiStyleDef, UiVal, UiWidgetDef},
            world_streaming::{
                DataLayerDef, SpatialAxes, StreamingBucketConfig, WorldPartitionSettings,
            },
        };

        let uid = AssetUid::deterministic("test", "compact_scene");
        let mesh = AssetUid::deterministic("test", "mesh");
        let beh = AssetUid::deterministic("test", "beh");
        let mut doc = Document::new("scene", uid, "Compact".into());
        doc.next_id = 4;
        // enabled = false differs from serde default (true) and MUST be preserved!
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
        e1.put(DisplayName { value: "Hero".into() });
        e1.put(Hierarchy { parent: None, order: 0 });
        e1.put(Pose { translation: [0.0; 3], rotation: [0.0; 3], scale: [1.0; 3] });
        e1.put(Visible { value: true });
        e1.put(MeshRendererSpec {
            mesh,
            materials: vec![],
            cast_shadow: true,
            receive_shadow: true,
            lightmap: None,
            reflection_plane: None,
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
        e2.put(DisplayName { value: "Hidden".into() });
        e2.put(Hierarchy { parent: Some(1), order: 0 });
        e2.put(Pose { translation: [1.0, 2.0, 3.0], rotation: [0.0; 3], scale: [1.0; 3] });
        e2.put(Visible { value: false });

        doc.entities = vec![e1, e2];
        // Full encode still contains version and default fields (needed by editor inspector).
        assert_eq!(doc.entities[0].components[Pose::KEY]["scale"], json!([1.0, 1.0, 1.0]));
        assert_eq!(doc.entities[0].components[Pose::KEY]["version"], json!(1));
        assert_eq!(doc.entities[0].components[LightSpec::KEY]["cast_shadow"], json!(true));

        let compact = doc.to_compact_value().unwrap();
        let wp = &compact["world_partition"];
        assert_eq!(wp["enabled"], json!(false), "enabled=false differs from serde default true");
        assert!(wp.get("spatial_axes").is_none());
        assert!(wp.get("default_entity_range").is_none());
        assert!(wp.get("buckets").is_none());
        assert!(wp["data_layers"][0].get("default_active").is_none());

        let c1 = &compact["entities"][0]["components"];
        assert!(c1.get(Visible::KEY).is_none(), "default visible=true omitted");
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

        // Compact value parses cleanly back into Document and roundtrips through EcsWorld identically.
        let mut parsed: Document = serde_json::from_value(compact.clone()).unwrap();
        parsed.normalize().unwrap();
        assert_eq!(parsed.world_partition, doc.world_partition);
        assert!(parsed.entities[0].is_visible());
        assert!(!parsed.entities[1].is_visible());
        assert_eq!(parsed.entities[0].require::<Hierarchy>().unwrap(), Hierarchy { parent: None, order: 0 });
        assert_eq!(parsed.entities[0].require::<LightSpec>().unwrap(), doc.entities[0].require::<LightSpec>().unwrap());
        assert_eq!(parsed.to_compact_value().unwrap(), compact);

        // UI nested structs (UiStyleDef + UiRectDef + UiWidgetDef) also prune defaults recursively.
        let mut ui = Document::new("ui", AssetUid::deterministic("test", "compact_ui"), "Hud".into());
        ui.next_id = 2;
        let mut u1 = Record::new(1);
        u1.put(DisplayName { value: "Btn".into() });
        u1.put(Hierarchy { parent: None, order: 0 });
        u1.put(Visible { value: true });
        u1.put(Layout {
            value: UiStyleDef {
                width: UiVal::Px(120.0),
                padding: UiRectDef { top: UiVal::Px(8.0), ..UiRectDef::default() },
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
        let mut ui_parsed: Document = serde_json::from_value(ui_compact).unwrap();
        ui_parsed.normalize().unwrap();
        assert_eq!(ui_parsed.entities[0].require::<Layout>().unwrap(), ui.entities[0].require::<Layout>().unwrap());
        assert_eq!(ui_parsed.entities[0].require::<Widget>().unwrap(), ui.entities[0].require::<Widget>().unwrap());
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
        // Version 1 component accepts missing version, rejects version = 7.
        let pose_desc = registry().get(Pose::KEY).unwrap();
        assert!((pose_desc.validate)(&json!({})).is_ok());
        assert!((pose_desc.validate)(&json!({ "version": 1 })).is_ok());
        assert!((pose_desc.validate)(&json!({ "version": 7 })).is_err());
        // Version 2 component rejects omitted version (since default is 1 != 2) and preserves version=2 in compact.
        let v2_desc = reg.get("test.v2").unwrap();
        assert!((v2_desc.validate)(&json!({})).is_err());
        assert!((v2_desc.validate)(&json!({ "version": 2 })).is_ok());
        assert_eq!(
            (v2_desc.compact)(&json!({ "version": 2, "flag": false })).unwrap(),
            json!({ "version": 2 })
        );
    }
}
