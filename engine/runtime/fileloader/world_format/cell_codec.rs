//! Map wire format. Each entry pins
//! immutable Cell and hierarchy bytes by digest, so unchanged Cells can span revisions.
use super::*;
use crate::{
    fileloader::{
        cooked::{MAX_COOKED_ENTRY, MaterialOverride, decompress_fcook_if_zstd},
        ecs_asset::FalxComponent,
    },
    foundation::{
        Error,
        binary::{Reader, Writer, hex_encode, sha256},
    },
    scene::{
        components::{EditorOnly, LodSpec, MeshDefinition, MeshLodDefaults, MeshRendererSpec},
        streaming::lod_cut::rules::LodRule,
    },
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;

pub const MAP_VERSION: u32 = columns::VERSION;
const TREE: &[u8; 8] = b"FLXTRE01";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    Edit,
    Play,
    Release,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MapEntry {
    pub manifest: WorldManifest,
    pub revision: String,
    pub platform: String,
    pub purpose: Purpose,
    pub hierarchy_uid: AssetUid,
    /// SHA-256 of each uncompressed wire file, including the independent hierarchy.
    pub hashes: BTreeMap<AssetUid, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HierarchyItem {
    pub id: u32,
    pub parent: Option<u32>,
    pub order: u32,
    pub name: String,
    pub bounds: ([f32; 3], [f32; 3]),
    /// Pure domain markers have no mounted component row.
    pub cell: Option<AssetUid>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelTableEntry {
    pub version: String,
    pub definition: MeshDefinition,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleTableEntry {
    pub metric: LodMetric,
    pub entry: u8,
    /// One per level. The last threshold is used for prefetch, independent of range.
    pub thresholds: Vec<f32>,
    pub hysteresis: f32,
    pub preload: f32,
}

impl RuleTableEntry {
    pub fn from_lod(lod: &LodSpec) -> Self {
        Self::from_defaults(&MeshLodDefaults::from_lod(Some(lod)))
    }

    pub fn from_defaults(defaults: &MeshLodDefaults) -> Self {
        Self {
            metric: defaults.metric,
            entry: defaults.entry_lod,
            thresholds: defaults.thresholds.clone(),
            hysteresis: defaults.hysteresis_ratio,
            preload: defaults.preload_margin_ratio,
        }
    }

    pub fn compile(&self) -> Result<LodRule> {
        LodRule::new(
            self.metric,
            self.entry,
            self.hysteresis,
            self.preload,
            &self.thresholds,
        )
        .map_err(|reason| Error(format!("invalid map LOD rule: {reason}")))
    }
}

impl ResolvedInput {
    pub fn from_model(
        model: impl Into<std::sync::Arc<ModelTableEntry>>,
        renderer: &MeshRendererSpec,
        instance: Option<&LodSpec>,
        multiplier: f32,
    ) -> Result<Self> {
        let model = model.into();
        let defaults = &model.definition.lod;
        let rule = if let Some(lod) = instance.filter(|lod| !lod.levels.is_empty()) {
            Some(RuleTableEntry::from_lod(lod))
        } else {
            (!defaults.thresholds.is_empty()).then(|| RuleTableEntry::from_defaults(defaults))
        };
        model
            .definition
            .validate_renderer("Cell input", 0, renderer)?;
        if let Some(lod) = instance {
            lod.validate()?;
        }
        let range = instance
            .map(|l| l.effective_range(defaults.lod_range))
            .or(defaults.lod_range);
        let multiplier = multiplier * instance.map_or(1., |l| l.distance_scale);
        Ok(Self {
            model: Some(model),
            rule,
            overrides: renderer.material_overrides.clone(),
            range,
            multiplier,
        })
    }
}
fn serialize_model<S: serde::Serializer>(
    model: &Option<std::sync::Arc<ModelTableEntry>>,
    serializer: S,
) -> std::result::Result<S::Ok, S::Error> {
    model.as_deref().serialize(serializer)
}

/// Per-record builder input. No runtime slots or selection state.
#[derive(Clone, Debug, Serialize)]
pub struct ResolvedInput {
    #[serde(serialize_with = "serialize_model")]
    pub model: Option<std::sync::Arc<ModelTableEntry>>,
    pub rule: Option<RuleTableEntry>,
    pub overrides: Vec<MaterialOverride>,
    pub range: Option<f32>,
    pub multiplier: f32,
}
pub fn digest(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

fn valid_bounds((min, max): ([f32; 3], [f32; 3])) -> bool {
    vec3_finite(min) && vec3_finite(max) && (0..3).all(|i| min[i] <= max[i])
}

pub(super) fn framed_version(magic: &[u8; 8], version: u32, body: Writer) -> Result<Vec<u8>> {
    ensure(
        body.0.len() as u64 + 48 <= MAX_COOKED_ENTRY,
        "map file too large",
    )?;
    let mut w = Writer::default();
    w.bytes(magic);
    w.u32(version);
    w.u32(body.0.len() as u32);
    w.bytes(&sha256(&body.0));
    w.bytes(&body.0);
    Ok(w.0)
}
pub(super) fn payload_version<'a>(
    magic: &[u8; 8],
    version: u32,
    bytes: &'a [u8],
) -> Result<&'a [u8]> {
    ensure(bytes.len() as u64 <= MAX_COOKED_ENTRY, "map file too large")?;
    let mut r = Reader::new(bytes);
    ensure(r.bytes(8)? == magic, "invalid map signature")?;
    let found = r.u32()?;
    if found != version {
        return Err(Error(format!(
            "incompatible map version {found}, expected {version}. Please rebuild from source"
        )));
    }
    let n = r.u32()? as usize;
    let hash = r.bytes(32)?;
    let body = r.bytes(n)?;
    r.done()?;
    ensure(sha256(body) == hash, "damaged map file")?;
    Ok(body)
}

impl MapEntry {
    fn validate(&self) -> Result<()> {
        self.manifest.validate()?;
        ensure(
            matches!(self.platform.as_str(), "pc" | "web" | "android")
                && (1..=1024).contains(&self.revision.len()),
            "invalid map revision/platform",
        )?;
        let deps = self.manifest.dependencies();
        ensure(
            deps.len() == self.manifest.cells.len() + 1
                && !self.hierarchy_uid.is_nil()
                && !deps.contains(&self.hierarchy_uid)
                && self.hashes.len() == deps.len() + 1,
            "invalid map UID set",
        )?;
        for uid in deps.into_iter().chain([self.hierarchy_uid]) {
            ensure(
                self.hashes
                    .get(&uid)
                    .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
                "missing map dependency",
            )?;
        }
        Ok(())
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.string(&self.platform);
        w.string(&self.revision);
        w.u8(match self.purpose {
            Purpose::Edit => 0,
            Purpose::Play => 1,
            Purpose::Release => 2,
        });
        w.bytes(self.hierarchy_uid.as_bytes());
        w.u32(self.hashes.len() as u32);
        let mut ids = BTreeMap::new();
        for (i, (uid, hash)) in self.hashes.iter().enumerate() {
            ids.insert(uid.to_canonical(), i as u32);
            w.bytes(uid.as_bytes());
            w.bytes(hash.as_bytes());
        }
        let manifest = serde_json::to_value(&self.manifest).map_err(|e| Error(e.to_string()))?;
        write_value(&mut w, &manifest, &ids, 0)?;
        framed_version(WORLD_MANIFEST_MAGIC, MAP_VERSION, w)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        let mut r = Reader::new(payload_version(WORLD_MANIFEST_MAGIC, MAP_VERSION, &raw)?);
        let platform = r.string(16)?;
        let revision = r.string(1024)?;
        let purpose = match r.u8()? {
            0 => Purpose::Edit,
            1 => Purpose::Play,
            2 => Purpose::Release,
            _ => return Err(Error("invalid map purpose".into())),
        };
        let hierarchy_uid = AssetUid(r.fixed()?);
        let count = r.u32()? as usize;
        ensure(count <= MAX_WORLD_CELLS + 2, "oversize directory")?;
        let mut hashes = BTreeMap::new();
        let mut ids = Vec::new();
        for _ in 0..count {
            let uid = AssetUid(r.fixed()?);
            let hash = std::str::from_utf8(r.bytes(64)?).map_err(|e| Error(e.to_string()))?;
            ensure(
                hashes.insert(uid, hash.to_owned()).is_none(),
                "duplicate map dependency",
            )?;
            ids.push(uid);
        }
        let manifest = read_table(&mut r, &ids)?;
        let entry = Self {
            manifest,
            revision,
            platform,
            purpose,
            hierarchy_uid,
            hashes,
        };
        r.done()?;
        entry.validate()?;
        Ok(entry)
    }
    /// Like CellColumns::decode, borrows the uncompressed file. Check the
    /// immutable object and its directory identity before handing it to a World.
    pub fn decode_cell_v8<'a>(
        &self,
        uid: AssetUid,
        raw: &'a [u8],
        registry: &crate::fileloader::ecs_asset::Registry,
    ) -> Result<columns::CellColumns<'a>> {
        self.decode_cell_v8_with_tables(uid, uid, raw, registry, &mut ())
            .map(|(cell, _)| cell)
    }

    pub(crate) fn decode_cell_v8_with_tables<'a>(
        &self,
        uid: AssetUid,
        wire_uid: AssetUid,
        raw: &'a [u8],
        registry: &crate::fileloader::ecs_asset::Registry,
        output: &mut dyn std::any::Any,
    ) -> Result<(columns::CellColumns<'a>, columns::HierarchyBatches)> {
        ensure(
            self.hashes.get(&uid) == Some(&digest(raw)),
            "wrong Cell version",
        )?;
        let cell =
            columns::CellColumns::decode_with_tables(&uid.to_string(), raw, registry, output)?;
        ensure(cell.uid == wire_uid, "wrong Cell owner")?;
        self.validate_cell_identity(
            uid,
            cell.owner,
            cell.cell_id,
            cell.batches.iter().map(|b| b.ids.len()).sum(),
        )?;
        if self.purpose != Purpose::Edit {
            ensure(
                !cell
                    .batches
                    .iter()
                    .flat_map(|b| &b.columns)
                    .any(|c| c.key == EditorOnly::KEY),
                "unexpected editor row",
            )?;
        }
        let tree = cell
            .hierarchy_batches()
            .map_err(|e| Error(format!("Cell {uid}: {e}")))?;
        Ok((cell, tree))
    }
    pub(crate) fn validate_cell_identity(
        &self,
        uid: AssetUid,
        owner: AssetUid,
        id: CellId,
        rows: usize,
    ) -> Result<()> {
        ensure(owner == self.manifest.world_uid, "wrong Cell owner")?;
        if uid == self.manifest.persistent_cell {
            ensure(id.is_persistent(), "wrong persistent Cell")?;
        } else {
            ensure(
                self.manifest.cells.iter().any(|s| {
                    s.cell_uid == uid && s.cell_id == id && s.entity_count as usize == rows
                }),
                "Cell directory mismatch",
            )?;
        }
        Ok(())
    }
    pub fn decode_hierarchy(&self, bytes: &[u8]) -> Result<Vec<HierarchyItem>> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        ensure(
            self.hashes.get(&self.hierarchy_uid) == Some(&digest(&raw)),
            "wrong hierarchy version",
        )?;
        let mut r = Reader::new(payload_version(TREE, MAP_VERSION, &raw)?);
        ensure(
            AssetUid(r.fixed()?) == self.manifest.world_uid,
            "wrong hierarchy owner",
        )?;
        let mut rows = vec![];
        let count = r.u32()? as usize;
        ensure(count <= r.remaining() / 56, "truncated hierarchy")?;
        for _ in 0..count {
            let id = r.u32()?;
            let parent = r.u32()?;
            let order = r.u32()?;
            let cell = AssetUid(r.fixed()?);
            let mut bounds = ([0.; 3], [0.; 3]);
            for v in bounds.0.iter_mut().chain(&mut bounds.1) {
                *v = r.f32()?;
            }
            let name = r.string(r.remaining())?;
            rows.push(HierarchyItem {
                id,
                parent: (parent != 0).then_some(parent),
                order,
                cell: (!cell.is_nil()).then_some(cell),
                bounds,
                name,
            });
        }
        r.done()?;
        check_tree(&rows, &self.manifest)?;
        Ok(rows)
    }
}
fn check_tree(rows: &[HierarchyItem], manifest: &WorldManifest) -> Result<()> {
    let owners = manifest.dependencies().into_iter().collect::<HashSet<_>>();
    let mut ids = HashSet::new();
    let mut orders = HashSet::new();
    ensure(
        rows.len() as u64 <= MAX_COOKED_ENTRY / 56,
        "oversize hierarchy",
    )?;
    for item in rows {
        ensure(
            item.id > 0
                && item.parent.is_none_or(|id| ids.contains(&id))
                && ids.insert(item.id)
                && orders.insert((item.parent, item.order))
                && item.cell.is_none_or(|uid| owners.contains(&uid))
                && valid_bounds(item.bounds),
            "invalid hierarchy item",
        )?;
    }
    {
        let mut counts = BTreeMap::<_, usize>::new();
        for uid in rows.iter().filter_map(|r| r.cell) {
            *counts.entry(uid).or_default() += 1;
        }
        for desc in &manifest.cells {
            ensure(
                counts.get(&desc.cell_uid).copied().unwrap_or_default()
                    == desc.entity_count as usize,
                "hierarchy Cell count mismatch",
            )?;
        }
    }
    Ok(())
}
pub fn encode_hierarchy(manifest: &WorldManifest, rows: &[HierarchyItem]) -> Result<Vec<u8>> {
    check_tree(rows, manifest)?;
    let mut w = Writer::default();
    w.bytes(manifest.world_uid.as_bytes());
    w.u32(rows.len() as u32);
    for item in rows {
        w.u32(item.id);
        w.u32(item.parent.unwrap_or_default());
        w.u32(item.order);
        w.bytes(item.cell.unwrap_or_default().as_bytes());
        for v in item.bounds.0.into_iter().chain(item.bounds.1) {
            w.f32(v);
        }
        w.string(&item.name);
    }
    framed_version(TREE, MAP_VERSION, w)
}

fn lookup<T>(items: &[T], i: u32) -> Result<&T> {
    items
        .get(i as usize)
        .ok_or_else(|| Error(format!("invalid Cell table index {i}")))
}

fn write_value(w: &mut Writer, v: &Value, ids: &BTreeMap<String, u32>, depth: u8) -> Result<()> {
    ensure(depth < 64, "too many nested fields")?;
    match v {
        Value::Null => w.u8(0),
        Value::Bool(b) => {
            w.u8(1);
            w.bool(*b);
        }
        Value::Number(n) => {
            if let Some(i) = n.as_u64() {
                w.u8(2);
                w.u64(i);
            } else if let Some(i) = n.as_i64() {
                w.u8(3);
                w.u64(i as u64);
            } else {
                w.u8(4);
                w.f64(n.as_f64().ok_or_else(|| Error("invalid number".into()))?);
            }
        }
        Value::String(s) => {
            if let Some(i) = ids.get(s) {
                w.u8(5);
                w.u32(*i);
            } else {
                w.u8(6);
                w.string(s);
            }
        }
        Value::Array(a) => {
            w.u8(7);
            w.u32(a.len() as u32);
            for item in a {
                write_value(w, item, ids, depth + 1)?;
            }
        }
        Value::Object(o) => {
            w.u8(8);
            w.u32(o.len() as u32);
            for (key, item) in o {
                w.string(key);
                write_value(w, item, ids, depth + 1)?;
            }
        }
    }
    Ok(())
}
fn read_value(r: &mut Reader, ids: &[AssetUid], depth: u8) -> Result<Value> {
    ensure(depth < 64, "too many nested fields")?;
    Ok(match r.u8()? {
        0 => Value::Null,
        1 => Value::from(r.bool()?),
        2 => Value::from(r.u64()?),
        3 => Value::from(r.u64()? as i64),
        4 => Value::from(r.f64()?),
        5 => Value::String(lookup(ids, r.u32()?)?.to_canonical()),
        6 => Value::String(r.string(r.remaining())?),
        7 => {
            let mut a = vec![];
            for _ in 0..r.u32()? {
                a.push(read_value(r, ids, depth + 1)?);
            }
            Value::Array(a)
        }
        8 => {
            let mut o = serde_json::Map::new();
            for _ in 0..r.u32()? {
                let k = r.string(r.remaining())?;
                ensure(
                    o.insert(k, read_value(r, ids, depth + 1)?).is_none(),
                    "duplicate field",
                )?;
            }
            Value::Object(o)
        }
        _ => return Err(Error("invalid component field tag".into())),
    })
}
fn read_table<T: DeserializeOwned>(r: &mut Reader, ids: &[AssetUid]) -> Result<T> {
    serde_json::from_value(read_value(r, ids, 0)?).map_err(|e| Error(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn volume_soft_addresses_cross_cells_but_hard_references_stay_file_local() {
        let root = AssetUid::deterministic("world", "root");
        let uid = AssetUid::deterministic("cell", "listener");
        let build = |cell| DecodedCell::build(root, uid, cell, &BTreeMap::new());
        for anchor in [
            json!({"kind":"local","source_id":42}),
            json!({"kind":"instance_path","root":root,"path":[2,17,42]}),
        ] {
            let mut cell = CellAsset {
                cell_id: CellId(1),
                entities: vec![
                    serde_json::from_value(json!({"id":1,"components":{
                        "falx.name":{"value":"Listener"},
                        "falx.transform":{}, "falx.hierarchy":{},
                        "falx.volume_listener":{"mode":"anchor","anchor":anchor}
                    }}))
                    .unwrap(),
                ],
                ..Default::default()
            };
            let decoded = build(cell.clone()).unwrap();
            assert!(decoded.resources.is_empty());
            assert_eq!(CellAsset::decode(&decoded.encode().unwrap()).unwrap(), cell);

            cell.entities[0].components.insert(
                "falx.behaviors".into(),
                json!({
                    "bindings":[{"key":1, "behavior":uid, "overrides":{"target":{"entity":42}}}]
                }),
            );
            let err = build(cell).err().unwrap();
            assert!(err.0.contains("missing entity 42"), "{err}");
        }
    }
}
