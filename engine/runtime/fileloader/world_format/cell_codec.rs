//! Map wire format. Local indices die with the decoded file. Each entry pins
//! immutable Cell and hierarchy bytes by digest, so unchanged Cells can span revisions.
use super::*;
use crate::{
    fileloader::{
        cooked::{MAX_COOKED_ENTRY, MaterialOverride, decompress_fcook_if_zstd},
        ecs_asset::{Document, FalxComponent},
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

pub const MAP_VERSION: u32 = 7;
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
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalIndices {
    pub model: Option<u32>,
    pub rule: Option<u32>,
    pub overrides: Option<u32>,
    pub range: Option<f32>,
    pub multiplier: f32,
}
#[derive(Debug)]
pub struct DecodedCell {
    pub owner: AssetUid,
    pub uid: AssetUid,
    pub cell: std::sync::Arc<CellAsset>,
    pub models: Vec<ModelTableEntry>,
    pub rules: Vec<RuleTableEntry>,
    pub overrides: Vec<Vec<MaterialOverride>>,
    /// Parallel to cell.entities in original validated source order.
    pub instances: Vec<LocalIndices>,
    pub resources: Vec<AssetUid>,
    pub batches: Vec<Vec<u32>>,
}

pub fn digest(data: &[u8]) -> String {
    hex_encode(&sha256(data))
}

fn valid_bounds((min, max): ([f32; 3], [f32; 3])) -> bool {
    vec3_finite(min) && vec3_finite(max) && (0..3).all(|i| min[i] <= max[i])
}

fn framed(magic: &[u8; 8], body: Writer) -> Result<Vec<u8>> {
    framed_version(magic, MAP_VERSION, body)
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
fn payload<'a>(magic: &[u8; 8], bytes: &'a [u8]) -> Result<Reader<'a>> {
    Ok(Reader::new(payload_version(magic, MAP_VERSION, bytes)?))
}

pub(super) fn payload_version<'a>(
    magic: &[u8; 8],
    version: u32,
    bytes: &'a [u8],
) -> Result<&'a [u8]> {
    ensure(bytes.len() as u64 <= MAX_COOKED_ENTRY, "map file too large")?;
    let mut r = Reader::new(bytes);
    ensure(
        r.bytes(8)? == magic && r.u32()? == version,
        "unsupported map file",
    )?;
    let n = r.u32()? as usize;
    let hash = r.bytes(32)?;
    let body = r.bytes(n)?;
    r.done()?;
    ensure(sha256(body) == hash, "damaged map file")?;
    Ok(body)
}

// Length-delimited schema blocks permit independent evolution of descriptors.
// Component data below is columnar with binary local UID references.
fn block(w: &mut Writer, v: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(v).map_err(|e| Error(e.to_string()))?;
    ensure(data.len() as u64 <= MAX_COOKED_ENTRY, "oversize map block")?;
    w.u32(data.len() as u32);
    w.bytes(&data);
    Ok(())
}
fn read<T: DeserializeOwned>(r: &mut Reader) -> Result<T> {
    let len = r.u32()? as usize;
    serde_json::from_slice(r.bytes(len)?).map_err(|e| Error(e.to_string()))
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
        self.encode_version(MAP_VERSION)
    }
    pub fn encode_v8(&self) -> Result<Vec<u8>> {
        self.encode_version(columns::VERSION)
    }
    fn encode_version(&self, version: u32) -> Result<Vec<u8>> {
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
        framed_version(WORLD_MANIFEST_MAGIC, version, w)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        Self::decode_version(bytes, MAP_VERSION)
    }
    pub fn decode_v8(bytes: &[u8]) -> Result<Self> {
        Self::decode_version(bytes, columns::VERSION)
    }
    fn decode_version(bytes: &[u8], version: u32) -> Result<Self> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        let mut r = Reader::new(payload_version(WORLD_MANIFEST_MAGIC, version, &raw)?);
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
    pub fn decode_cell(&self, uid: AssetUid, bytes: &[u8]) -> Result<DecodedCell> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        ensure(
            self.hashes.get(&uid) == Some(&digest(&raw)),
            "wrong Cell version",
        )?;
        let out = DecodedCell::decode(&raw)?;
        self.validate_cell(uid, &out)?;
        Ok(out)
    }
    /// Like CellColumns::decode, borrows the uncompressed file. Check the
    /// immutable object and its directory identity before handing it to a World.
    pub fn decode_cell_v8<'a>(
        &self,
        uid: AssetUid,
        raw: &'a [u8],
        registry: &crate::fileloader::ecs_asset::Registry,
    ) -> Result<columns::CellColumns<'a>> {
        self.decode_cell_v8_with_tables(uid, raw, registry, &mut ())
            .map(|(cell, _)| cell)
    }

    pub(crate) fn decode_cell_v8_with_tables<'a>(
        &self,
        uid: AssetUid,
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
        self.validate_cell_identity(
            uid,
            cell.uid,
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
    pub(crate) fn validate_cell(&self, uid: AssetUid, out: &DecodedCell) -> Result<()> {
        self.validate_cell_identity(
            uid,
            out.uid,
            out.owner,
            out.cell.cell_id,
            out.cell.entities.len(),
        )?;
        if self.purpose != Purpose::Edit {
            ensure(
                !out.cell
                    .entities
                    .iter()
                    .any(|row| row.components.contains_key(EditorOnly::KEY)),
                "unexpected editor row",
            )?;
        }
        Ok(())
    }
    fn validate_cell_identity(
        &self,
        uid: AssetUid,
        actual: AssetUid,
        owner: AssetUid,
        id: CellId,
        rows: usize,
    ) -> Result<()> {
        ensure(
            actual == uid && owner == self.manifest.world_uid,
            "wrong Cell owner",
        )?;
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
        self.decode_hierarchy_version(bytes, MAP_VERSION)
    }
    pub fn decode_hierarchy_v8(&self, bytes: &[u8]) -> Result<Vec<HierarchyItem>> {
        self.decode_hierarchy_version(bytes, columns::VERSION)
    }
    fn decode_hierarchy_version(&self, bytes: &[u8], version: u32) -> Result<Vec<HierarchyItem>> {
        let raw = decompress_fcook_if_zstd(bytes)?;
        ensure(
            self.hashes.get(&self.hierarchy_uid) == Some(&digest(&raw)),
            "wrong hierarchy version",
        )?;
        let mut r = Reader::new(payload_version(TREE, version, &raw)?);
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
        check_tree(&rows, &self.manifest, version)?;
        Ok(rows)
    }
}
fn check_tree(rows: &[HierarchyItem], manifest: &WorldManifest, version: u32) -> Result<()> {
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
    if version == columns::VERSION {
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
    encode_hierarchy_version(manifest, rows, MAP_VERSION)
}
pub fn encode_hierarchy_v8(manifest: &WorldManifest, rows: &[HierarchyItem]) -> Result<Vec<u8>> {
    encode_hierarchy_version(manifest, rows, columns::VERSION)
}
fn encode_hierarchy_version(
    manifest: &WorldManifest,
    rows: &[HierarchyItem],
    version: u32,
) -> Result<Vec<u8>> {
    check_tree(rows, manifest, version)?;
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
    framed_version(TREE, version, w)
}

fn intern<T: Clone + Serialize>(
    items: &mut Vec<T>,
    keys: &mut BTreeMap<Vec<u8>, u32>,
    value: &T,
) -> Result<u32> {
    let key = serde_json::to_vec(value).map_err(|e| Error(e.to_string()))?;
    Ok(*keys.entry(key).or_insert_with(|| {
        items.push(value.clone());
        (items.len() - 1) as u32
    }))
}
fn lookup<T>(items: &[T], i: u32) -> Result<&T> {
    items
        .get(i as usize)
        .ok_or_else(|| Error(format!("invalid Cell table index {i}")))
}

impl DecodedCell {
    pub fn build(
        owner: AssetUid,
        uid: AssetUid,
        cell: CellAsset,
        inputs: &BTreeMap<u32, ResolvedInput>,
    ) -> Result<Self> {
        let mut out = Self {
            owner,
            uid,
            cell: cell.into(),
            models: vec![],
            rules: vec![],
            overrides: vec![],
            instances: vec![],
            resources: vec![],
            batches: vec![],
        };
        let (mut models, mut rules, mut overrides) =
            (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
        let mut batches = BTreeMap::<_, Vec<u32>>::new();
        for (i, row) in out.cell.entities.iter().enumerate() {
            batches
                .entry(row.components.keys().collect::<Vec<_>>())
                .or_default()
                .push(i as u32);
            let mut refs = LocalIndices {
                model: None,
                rule: None,
                overrides: None,
                range: None,
                multiplier: 1.,
            };
            if let Some(v) = inputs.get(&row.id) {
                if let Some(model) = v.model.as_deref() {
                    refs.model = Some(intern(&mut out.models, &mut models, model)?);
                }
                if let Some(rule) = &v.rule {
                    refs.rule = Some(intern(&mut out.rules, &mut rules, rule)?);
                }
                if !v.overrides.is_empty() {
                    refs.overrides =
                        Some(intern(&mut out.overrides, &mut overrides, &v.overrides)?);
                }
                refs.range = v.range;
                refs.multiplier = v.multiplier;
            }
            out.instances.push(refs);
        }
        out.batches = batches.into_values().collect();
        out.resources = out.dependencies();
        out.validate()?;
        Ok(out)
    }
    fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        for row in &self.cell.entities {
            deps.extend(row.all_package_dependencies());
        }
        // Logical identity travels inside the Cell. Only the geometry UIDs
        // below denote payloads, including single-tier geometry with the same UID.
        for model in &self.models {
            deps.remove(&model.definition.uid);
        }
        for model in &self.models {
            deps.extend(
                model
                    .definition
                    .slots
                    .iter()
                    .filter_map(|s| s.default_material),
            );
            for tier in &model.definition.levels {
                deps.insert(tier.geometry);
                deps.extend(tier.exceptions.iter().filter_map(|s| s.default_material));
            }
        }
        for list in &self.overrides {
            deps.extend(list.iter().map(|o| o.material));
        }
        deps.into_iter().collect()
    }
    fn validate(&self) -> Result<()> {
        self.cell.validate()?;
        Document::check_entity_refs(&self.cell.name, &self.cell.entities)?;
        ensure(
            !self.uid.is_nil()
                && !self.owner.is_nil()
                && self.instances.len() == self.cell.entities.len(),
            "invalid Cell identity/count",
        )?;
        ensure(
            self.resources == self.dependencies() && !self.resources.contains(&AssetUid::NIL),
            "invalid resource table",
        )?;
        let mut members = HashSet::new();
        for batch in &self.batches {
            let first = batch
                .first()
                .ok_or_else(|| Error("empty Cell batch".into()))?;
            let columns = &lookup(&self.cell.entities, *first)?.components;
            for &i in batch {
                ensure(
                    members.insert(i)
                        && lookup(&self.cell.entities, i)?
                            .components
                            .keys()
                            .eq(columns.keys()),
                    "invalid Cell batch",
                )?;
            }
        }
        ensure(
            members.len() == self.instances.len(),
            "incomplete Cell batches",
        )?;
        let mut model_uids = HashSet::new();
        for model in &self.models {
            ensure(!model.version.is_empty(), "missing model version")?;
            ensure(
                model_uids.insert(model.definition.uid),
                "duplicate logical Mesh in Cell",
            )?;
            model.definition.validate(&self.cell.name, 0)?;
            if !model.definition.lod.thresholds.is_empty() {
                RuleTableEntry::from_defaults(&model.definition.lod).compile()?;
            }
        }
        for rule in &self.rules {
            rule.compile()?;
        }
        let mut used_models = vec![false; self.models.len()];
        let mut used_rules = vec![false; self.rules.len()];
        let mut used_lists = vec![false; self.overrides.len()];
        for (row, refs) in self.cell.entities.iter().zip(&self.instances) {
            self.validate_instance(row, refs)?;
            for (idx, used) in [
                (refs.model, &mut used_models),
                (refs.rule, &mut used_rules),
                (refs.overrides, &mut used_lists),
            ] {
                if let Some(i) = idx {
                    used[i as usize] = true;
                }
            }
        }
        ensure(
            used_models
                .into_iter()
                .chain(used_rules)
                .chain(used_lists)
                .all(|v| v),
            "unreferenced Cell table entry",
        )
    }

    /// Validate the selected table rows against the source projection before installation.
    /// In particular, never silently replace an instance assignment with a different list.
    pub(crate) fn validate_instance(
        &self,
        row: &Record,
        refs: &LocalIndices,
    ) -> Result<(Option<MeshRendererSpec>, Option<LodSpec>)> {
        row.validate_model_fields()?;
        let model = refs
            .model
            .map(|i| lookup(&self.models, i))
            .transpose()?
            .map(|m| &m.definition);
        let rule = refs.rule.map(|i| lookup(&self.rules, i)).transpose()?;
        let overrides = refs
            .overrides
            .map(|i| lookup(&self.overrides, i))
            .transpose()?;
        let renderer = row.read::<MeshRendererSpec>()?;
        let lod = row.read::<LodSpec>()?;
        if model.map(|m| m.uid) != renderer.as_ref().map(|m| m.mesh).filter(|u| !u.is_nil()) {
            return Err(Error(format!("entity {} missing/mismatched model", row.id)));
        }
        let defaults = model.map(|m| &m.lod);
        let range = lod
            .as_ref()
            .map(|l| l.effective_range(defaults.and_then(|d| d.lod_range)))
            .or_else(|| defaults.and_then(|d| d.lod_range));
        ensure(
            refs.range == range
                && refs.range.is_none_or(|r| r.is_finite() && r > 0.)
                && refs.multiplier.is_finite()
                && refs.multiplier > 0.,
            "invalid effective range or multiplier",
        )?;
        let matches = if let Some(l) = lod.as_ref().filter(|l| !l.levels.is_empty()) {
            rule.is_some_and(|r| {
                r.metric == l.metric
                    && r.entry == l.entry_lod
                    && r.hysteresis == l.hysteresis_ratio
                    && r.preload == l.preload_margin_ratio
                    && r.thresholds
                        .iter()
                        .copied()
                        .eq(l.levels.iter().map(|t| t.threshold))
            })
        } else if let Some(d) = defaults.filter(|d| !d.thresholds.is_empty()) {
            rule.is_some_and(|r| {
                r.metric == d.metric
                    && r.entry == d.entry_lod
                    && r.hysteresis == d.hysteresis_ratio
                    && r.preload == d.preload_margin_ratio
                    && r.thresholds == d.thresholds
            })
        } else {
            rule.is_none()
        };
        ensure(matches, "mismatched Cell LOD rule")?;
        if let (Some(definition), Some(spec)) = (model, renderer.as_ref()) {
            ensure(
                rule.map_or(1, |r| r.thresholds.len()) == definition.levels.len(),
                "LOD count mismatch",
            )?;
            ensure(
                overrides
                    == (!spec.material_overrides.is_empty()).then_some(&spec.material_overrides),
                "mismatched Cell material overrides",
            )?;
            definition.validate_renderer(&self.cell.name, row.id, spec)?;
        } else {
            ensure(
                overrides.is_none()
                    && renderer
                        .as_ref()
                        .is_none_or(|r| r.material_overrides.is_empty()),
                "material override without model",
            )?;
        }
        Ok((renderer, lod))
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(self.owner.as_bytes());
        w.bytes(self.uid.as_bytes());
        w.u32(self.cell.cell_id.0);
        w.string(&self.cell.name);
        block(&mut w, &self.cell.local_offset)?;
        block(&mut w, &self.cell.asset_summary)?;
        w.u32(self.resources.len() as u32);
        let mut ids = BTreeMap::new();
        for (i, id) in self.resources.iter().enumerate() {
            w.bytes(id.as_bytes());
            ids.insert(id.to_canonical(), i as u32);
        }
        for value in [
            serde_json::to_value(&self.models),
            serde_json::to_value(&self.rules),
            serde_json::to_value(&self.overrides),
        ] {
            write_value(&mut w, &value.map_err(|e| Error(e.to_string()))?, &ids, 0)?;
        }
        w.u32(self.instances.len() as u32);
        for (row, refs) in self.cell.entities.iter().zip(&self.instances) {
            w.u32(row.id);
            for i in [refs.model, refs.rule, refs.overrides] {
                w.u32(i.unwrap_or(u32::MAX));
            }
            w.f32(refs.range.unwrap_or(0.));
            w.f32(refs.multiplier);
        }
        let columns = SharedFields {
            models: &self.models,
            rules: &self.rules,
            overrides: &self.overrides,
        };
        w.u32(self.batches.len() as u32);
        for batch in &self.batches {
            ensure(!batch.is_empty(), "empty batch")?;
            w.u32(batch.len() as u32);
            for &i in batch {
                w.u32(i);
            }
            let keys = lookup(&self.cell.entities, batch[0])?.components.keys();
            w.u32(keys.len() as u32);
            for key in keys {
                w.string(key);
                for &i in batch {
                    let value = lookup(&self.cell.entities, i)?
                        .components
                        .get(key)
                        .ok_or_else(|| Error("batch column mismatch".into()))?;
                    columns.write(&mut w, &ids, key, &self.instances[i as usize], value)?;
                }
            }
        }
        framed(CELL_ASSET_MAGIC, w)
    }
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self> {
        let mut r = payload(CELL_ASSET_MAGIC, bytes)?;
        let owner = AssetUid(r.fixed()?);
        let uid = AssetUid(r.fixed()?);
        let mut cell = CellAsset {
            models: Default::default(),
            cell_id: CellId(r.u32()?),
            name: r.string(bytes.len())?,
            local_offset: read(&mut r)?,
            asset_summary: read(&mut r)?,
            entities: vec![],
        };
        let mut resources = vec![];
        for _ in 0..r.u32()? {
            resources.push(AssetUid(r.fixed()?));
        }
        let models: Vec<_> = read_table(&mut r, &resources)?;
        let rules: Vec<_> = read_table(&mut r, &resources)?;
        let overrides: Vec<_> = read_table(&mut r, &resources)?;
        let n = r.u32()? as usize;
        ensure(
            n <= MAX_SCENE_ENTITIES && n <= r.remaining() / 24,
            "oversize Cell",
        )?;
        let mut instances = Vec::with_capacity(n);
        let idx = |i| if i == u32::MAX { None } else { Some(i) };
        for _ in 0..n {
            cell.entities.push(Record::new(r.u32()?));
            let model = idx(r.u32()?);
            let rule = idx(r.u32()?);
            let overrides = idx(r.u32()?);
            let range = r.f32()?;
            instances.push(LocalIndices {
                model,
                rule,
                overrides,
                range: (range != 0.).then_some(range),
                multiplier: r.f32()?,
            });
        }
        let columns = SharedFields {
            models: &models,
            rules: &rules,
            overrides: &overrides,
        };
        let mut batches = vec![];
        let mut seen = HashSet::new();
        for _ in 0..r.u32()? {
            let mut batch = vec![];
            for _ in 0..r.u32()? {
                let i = r.u32()?;
                ensure(
                    (i as usize) < n && seen.insert(i),
                    "duplicate or invalid batch row",
                )?;
                batch.push(i);
            }
            ensure(!batch.is_empty(), "empty batch")?;
            for _ in 0..r.u32()? {
                let key = r.string(1024)?;
                for &i in &batch {
                    let value = columns.read(&mut r, &resources, &key, &instances[i as usize])?;
                    ensure(
                        cell.entities[i as usize]
                            .components
                            .insert(key.clone(), value)
                            .is_none(),
                        "duplicate component",
                    )?;
                }
            }
            batches.push(batch);
        }
        r.done()?;
        ensure(seen.len() == n, "incomplete Cell")?;
        let out = Self {
            owner,
            uid,
            cell: cell.into(),
            models,
            rules,
            overrides,
            resources,
            instances,
            batches,
        };
        out.validate()?;
        Ok(out)
    }
}

/// v7 stores repeated renderer and LOD fields as presence bits. A missing
/// field, a declared default and an explicit per-instance rule remain distinct.
/// Values that cannot be derived exactly (e.g. a platform-adjusted multiplier)
/// stay in the residual object, along with unrelated component properties.
struct SharedFields<'a> {
    models: &'a [ModelTableEntry],
    rules: &'a [RuleTableEntry],
    overrides: &'a [Vec<MaterialOverride>],
}

const EXTRA_FIELDS: u16 = 1 << 15;
const CUSTOM_LEVELS: u16 = 1 << 14;
impl SharedFields<'_> {
    fn template(&self, key: &str, refs: &LocalIndices, custom: bool) -> Result<Value> {
        use crate::fileloader::ecs_asset::encode;
        if key == MeshRendererSpec::KEY {
            let mesh = refs
                .model
                .map(|i| lookup(self.models, i))
                .transpose()?
                .map_or(AssetUid::NIL, |m| m.definition.uid);
            let mut renderer = MeshRendererSpec::new(mesh);
            if let Some(i) = refs.overrides {
                renderer.material_overrides = lookup(self.overrides, i)?.clone();
            }
            return encode(&renderer);
        }
        let mut lod = LodSpec {
            lod_range: refs.range,
            distance_scale: refs.multiplier,
            ..Default::default()
        };
        if custom {
            let i = refs
                .rule
                .ok_or_else(|| Error("missing explicit LOD rule".into()))?;
            let rule = lookup(self.rules, i)?;
            lod.metric = rule.metric;
            lod.entry_lod = rule.entry;
            lod.hysteresis_ratio = rule.hysteresis;
            lod.preload_margin_ratio = rule.preload;
            lod.levels = rule
                .thresholds
                .iter()
                .map(|&threshold| crate::scene::components::LodLevelSpec { threshold })
                .collect();
        }
        encode(&lod)
    }

    fn write(
        &self,
        w: &mut Writer,
        ids: &BTreeMap<String, u32>,
        key: &str,
        refs: &LocalIndices,
        value: &Value,
    ) -> Result<()> {
        if key != MeshRendererSpec::KEY && key != LodSpec::KEY {
            return write_value(w, value, ids, 0);
        }
        let custom = key == LodSpec::KEY
            && value
                .get("levels")
                .and_then(Value::as_array)
                .is_some_and(|levels| !levels.is_empty());
        let template = self.template(key, refs, custom)?;
        let mut mask = if custom { CUSTOM_LEVELS } else { 0 };
        let mut residual = value.clone();
        let fields = residual
            .as_object_mut()
            .ok_or_else(|| Error("invalid model component".into()))?;
        // Explicit bit positions keep the wire independent of serde object ordering.
        for (bit, name) in Self::keys(key).iter().copied().enumerate() {
            if let Some(expected) = template.get(name)
                && fields.get(name) == Some(expected)
            {
                mask |= 1 << bit;
                fields.remove(name);
            }
        }
        if fields.is_empty() {
            w.u16(mask);
        } else {
            w.u16(mask | EXTRA_FIELDS);
            write_value(w, &residual, ids, 0)?;
        }
        Ok(())
    }

    fn keys(key: &str) -> &'static [&'static str] {
        if key == MeshRendererSpec::KEY {
            &[
                "version",
                "mesh",
                "material_overrides",
                "cast_shadow",
                "receive_shadow",
            ]
        } else {
            &[
                "version",
                "lod_range",
                "distance_scale",
                "metric",
                "entry_lod",
                "hysteresis_ratio",
                "preload_margin_ratio",
                "levels",
            ]
        }
    }

    fn read(
        &self,
        r: &mut Reader,
        ids: &[AssetUid],
        key: &str,
        refs: &LocalIndices,
    ) -> Result<Value> {
        if key != MeshRendererSpec::KEY && key != LodSpec::KEY {
            return read_value(r, ids, 0);
        }
        let mask = r.u16()?;
        let custom = mask & CUSTOM_LEVELS != 0;
        let known = (1u16 << Self::keys(key).len()) - 1;
        ensure(
            mask & !(known | EXTRA_FIELDS | CUSTOM_LEVELS) == 0 && (!custom || key == LodSpec::KEY),
            "invalid shared field mask",
        )?;
        let mut template = self.template(key, refs, custom)?;
        let fields = template.as_object_mut().unwrap();
        for (bit, name) in Self::keys(key).iter().copied().enumerate() {
            if mask & (1 << bit) == 0 {
                fields.remove(name);
            } else {
                ensure(fields.contains_key(name), "missing shared field")?;
            }
        }
        if mask & EXTRA_FIELDS != 0 {
            let Value::Object(rest) = read_value(r, ids, 0)? else {
                return Err(Error("invalid component fields".into()));
            };
            for (name, value) in rest {
                ensure(
                    fields.insert(name, value).is_none(),
                    "duplicate shared field",
                )?;
            }
        }
        Ok(template)
    }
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
