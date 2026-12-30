use super::cooked::{CookedAsset, MAX_COOKED_ENTRY};
use super::uid::{AssetUid, MAX_PACKAGE_PATH, PackagePath, ResourceKind};
use super::world_format::{
    CellId,
    cell_codec::{MapEntry, Purpose, digest},
    columns::{CellColumns, scene_registry},
};
use super::{PACKAGE_MAGIC, PC_VULKAN_PACKAGE_TARGET};
use crate::filesystem::{FileSystem, Metadata};
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer, sha256},
    ensure,
};
use crate::scene::components::columns::PreparedScene;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};

pub const PAK_V3_VERSION: u32 = 3;
pub const PAK_V3_HEADER_SIZE: u64 = 28;
pub const MAX_PAK_V3_ENTRIES: usize = 65_536;
pub const MAX_PAK_V3_INDEX: u32 = 16 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct PakV3EntryMeta {
    pub uid: AssetUid,
    pub kind: ResourceKind,
    pub offset: u64,
    pub length: u64,
    pub content_hash: [u8; 32],
    pub dependencies: Vec<AssetUid>,
}

#[derive(Clone, Debug)]
pub struct PakV3Input {
    pub uid: AssetUid,
    pub kind: ResourceKind,
    pub payload: Vec<u8>,
    pub dependencies: Vec<AssetUid>,
}

/// Pure encoder for `.fpak` v3 containers (multi-entry typed cooked assets + PackagePath manifest).
pub struct PakV3Writer;

impl PakV3Writer {
    pub fn write(
        target: u32,
        paths: &[(PackagePath, AssetUid)],
        entries: &[PakV3Input],
    ) -> Result<Vec<u8>> {
        ensure(
            target <= PC_VULKAN_PACKAGE_TARGET,
            "unsupported package target",
        )?;
        ensure(
            entries.len() <= MAX_PAK_V3_ENTRIES,
            "too many package entries",
        )?;
        let mut seen_uids = HashSet::new();
        for e in entries {
            ensure(!e.uid.is_nil(), "entry uid cannot be nil")?;
            ensure(
                seen_uids.insert(e.uid),
                &format!("duplicate entry uid {}", e.uid),
            )?;
            ensure(
                !e.payload.is_empty() && (e.payload.len() as u64) <= MAX_COOKED_ENTRY,
                "invalid entry payload size",
            )?;
        }

        // First compute index byte length so entry offsets are exact.
        let mut manifest_bytes = Writer::default();
        for (path, uid) in paths {
            manifest_bytes.string(path.as_str());
            manifest_bytes.bytes(uid.as_bytes());
        }
        let mut entry_meta_len = 0_usize;
        for e in entries {
            // uid(16) + kind(4) + offset(8) + length(8) + hash(32) + dep_count(4) + deps(16*n)
            entry_meta_len += 16 + 4 + 8 + 8 + 32 + 4 + e.dependencies.len() * 16;
        }
        let index_length = manifest_bytes.0.len() + entry_meta_len;
        ensure(
            index_length <= MAX_PAK_V3_INDEX as usize,
            "package index exceeds limit",
        )?;

        let data_start = PAK_V3_HEADER_SIZE + index_length as u64;
        let mut index = Writer::default();
        index.bytes(&manifest_bytes.0);
        let mut cursor = data_start;
        for e in entries {
            let hash = sha256(&e.payload);
            index.bytes(e.uid.as_bytes());
            index.u32(e.kind as u32);
            index.u64(cursor);
            index.u64(e.payload.len() as u64);
            index.bytes(&hash);
            index.u32(e.dependencies.len() as u32);
            for dep in &e.dependencies {
                index.bytes(dep.as_bytes());
            }
            cursor = cursor
                .checked_add(e.payload.len() as u64)
                .ok_or_else(|| Error("package size overflow".into()))?;
        }
        debug_assert_eq!(index.0.len(), index_length);

        let mut out = Writer::default();
        out.bytes(PACKAGE_MAGIC);
        out.u32(PAK_V3_VERSION);
        out.u32(target);
        out.u32(paths.len() as u32);
        out.u32(entries.len() as u32);
        out.u32(index_length as u32);
        out.bytes(&index.0);
        for e in entries {
            out.bytes(&e.payload);
        }
        Ok(out.0)
    }
}

/// Abstract cooked asset source (either an `.fpak` v3 file or an in-memory/cache mount).
pub trait CookedMount: Send + Sync {
    fn name(&self) -> &str;
    fn paths(&self) -> &BTreeMap<String, AssetUid>;
    fn entry_meta(&self, uid: AssetUid) -> Option<&PakV3EntryMeta>;
    fn read_entry_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>>;
}

/// Unified asynchronous UID-addressed cooked asset source shared across cache-directory mounts
/// (Web Editor & Web Release) and local `.fpak` mounts (Native / Android).
pub trait CookedAssetSource {
    /// Keep the validated directory alive through every dependent read.
    fn load_map<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, ColumnMap> {
        Box::pin(async move { ColumnMap::decode(uid, &self.read_cooked_bytes(uid).await?) })
    }
    fn load_map_cell<'a>(
        &'a self,
        map: &'a ColumnMap,
        uid: AssetUid,
    ) -> crate::filesystem::IoFuture<'a, ColumnCell> {
        Box::pin(async move { map.prepare_cell(uid, &self.read_cooked_bytes(uid).await?) })
    }
    fn resolve_path(&self, path: &str) -> Option<AssetUid>;
    fn read_cooked_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>>;
    fn load_cooked<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, CookedAsset> {
        Box::pin(async move {
            let bytes = self.read_cooked_bytes(uid).await?;
            CookedAsset::decode_auto(&bytes)?.check_uid(uid)
        })
    }
}

/// Immutable read results. A completion from a replaced directory cannot be
/// applied to another generation, even when the Cell UID has not changed.
#[derive(Clone, Debug)]
pub struct ColumnMap {
    pub(crate) uid: AssetUid,
    pub(crate) entry: Arc<MapEntry>,
    pub(crate) wire_bytes: u64,
}

// The built-in wire schema is immutable across maps, platforms and Worlds.
fn registered_columns() -> Result<&'static super::ecs_asset::Registry> {
    use std::sync::OnceLock;
    static REGISTRY: OnceLock<Result<super::ecs_asset::Registry>> = OnceLock::new();
    REGISTRY
        .get_or_init(scene_registry)
        .as_ref()
        .map_err(|e| Error(e.to_string()))
}

impl std::ops::Deref for ColumnMap {
    type Target = MapEntry;
    fn deref(&self) -> &MapEntry {
        self.entry()
    }
}

impl ColumnMap {
    pub fn shared_entry(&self) -> Arc<MapEntry> {
        self.entry.clone()
    }

    pub fn decode(uid: AssetUid, bytes: &[u8]) -> Result<Self> {
        ensure(!uid.is_nil(), "missing map entry UID")?;
        Ok(Self {
            uid,
            entry: Arc::new(MapEntry::decode(bytes)?),
            wire_bytes: bytes.len() as u64,
        })
    }

    pub fn entry(&self) -> &MapEntry {
        &self.entry
    }

    /// Isolate Play from Edit even when they address the same source file.
    /// Only cache keys change. Each object still authenticates its original UID.
    pub fn isolated_play(&self, alias: impl Fn(AssetUid) -> AssetUid) -> Result<Self> {
        ensure(
            self.purpose == Purpose::Play,
            "only Play can use private cache keys",
        )?;
        let mut entry = self.entry().clone();
        let mut rekey = |id: &mut AssetUid| -> Result<()> {
            let hash = entry
                .hashes
                .remove(id)
                .ok_or_else(|| Error("missing Play Cell".into()))?;
            *id = alias(*id);
            ensure(
                !id.is_nil() && entry.hashes.insert(*id, hash).is_none(),
                "Play Cell key collision",
            )
        };
        rekey(&mut entry.manifest.persistent_cell)?;
        for d in &mut entry.manifest.cells {
            rekey(&mut d.cell_uid)?;
        }
        let uid = alias(self.uid);
        ensure(!uid.is_nil(), "missing Play map UID")?;
        Ok(Self {
            uid,
            entry: Arc::new(entry),
            wire_bytes: self.wire_bytes,
        })
    }

    /// May run on an IO worker. No World handles or asset requests are created.
    pub fn prepare_cell(&self, uid: AssetUid, bytes: &[u8]) -> Result<ColumnCell> {
        self.prepare_cell_as(uid, uid, bytes)
    }
    pub fn prepare_cell_as(
        &self,
        uid: AssetUid,
        wire_uid: AssetUid,
        bytes: &[u8],
    ) -> Result<ColumnCell> {
        ensure(
            uid == wire_uid || self.purpose == Purpose::Play,
            "unexpected Cell alias",
        )?;
        let raw = super::cooked::decompress_fcook_if_zstd(bytes)?;
        let scene = self
            .entry()
            .prepare_bound_cell(uid, wire_uid, &raw, registered_columns()?)?;
        let data = ColumnData {
            wire_uid,
            owner: scene.file().owner,
            id: scene.file().cell_id,
            rows: scene.file().source_ids().count(),
            resources: scene.dependencies.iter().map(|d| d.uid).collect(),
            hash: self.entry().hashes[&uid].clone(),
            raw: raw.into_owned().into_boxed_slice(),
            first: Mutex::new(Some((Arc::downgrade(&self.entry), scene))),
        };
        Ok(ColumnCell {
            map: self.clone(),
            uid,
            id: data.id,
            rows: data.rows,
            data: Arc::new(data),
        })
    }

    pub(crate) fn bind(&self, uid: AssetUid, object: &ColumnObject) -> Result<ColumnCell> {
        let data = &object.data;
        ensure(
            !self.uid.is_nil()
                && object.uid == uid
                && (data.wire_uid == uid || self.entry().purpose == Purpose::Play)
                && self.entry().hashes.get(&uid) == Some(&data.hash),
            "wrong cached Cell version",
        )?;
        self.entry()
            .validate_cell_identity(uid, data.owner, data.id, data.rows)?;
        Ok(ColumnCell {
            map: self.clone(),
            uid,
            id: data.id,
            rows: data.rows,
            data: data.clone(),
        })
    }
}

struct ColumnData {
    wire_uid: AssetUid,
    owner: AssetUid,
    id: CellId,
    rows: usize,
    resources: Vec<AssetUid>,
    hash: String,
    raw: Box<[u8]>,
    first: Mutex<Option<(std::sync::Weak<MapEntry>, PreparedScene)>>,
}

/// UID-addressed package payload. A Cell can finish downloading before its
/// directory. Only a verified directory binding can enter a World.
#[derive(Clone)]
pub struct ColumnObject {
    uid: AssetUid,
    data: Arc<ColumnData>,
}

impl std::fmt::Debug for ColumnObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ColumnObject")
            .field("uid", &self.uid)
            .field("rows", &self.data.rows)
            .finish()
    }
}

impl ColumnObject {
    pub(crate) fn decode(raw: Vec<u8>) -> Result<Self> {
        let cell = CellColumns::decode("package", &raw, registered_columns()?)?;
        let uid = cell.uid;
        let data = ColumnData {
            wire_uid: uid,
            owner: cell.owner,
            id: cell.cell_id,
            rows: cell.batches.iter().map(|b| b.ids.len()).sum(),
            resources: cell.dependencies.iter().map(|d| d.uid).collect(),
            hash: digest(&raw),
            raw: raw.into_boxed_slice(),
            first: Mutex::new(None),
        };
        Ok(Self {
            uid,
            data: Arc::new(data),
        })
    }
    pub fn uid(&self) -> AssetUid {
        self.uid
    }
    pub fn cell_id(&self) -> CellId {
        self.data.id
    }
    pub fn raw(&self) -> &[u8] {
        &self.data.raw
    }
    pub fn resources(&self) -> &[AssetUid] {
        &self.data.resources
    }
}

/// A validated directory-bound file. The typed columns own their values and
/// are consumed once. A second placement, undo or retry needs its own values.
#[derive(Clone)]
pub struct ColumnCell {
    pub(crate) map: ColumnMap,
    pub(crate) uid: AssetUid,
    pub(crate) id: CellId,
    pub(crate) rows: usize,
    data: Arc<ColumnData>,
}

impl ColumnCell {
    pub fn rows(&self) -> usize {
        self.rows
    }
    pub(crate) fn rebind(&self, map: &ColumnMap) -> Result<Self> {
        map.bind(
            self.uid,
            &ColumnObject {
                uid: self.uid,
                data: self.data.clone(),
            },
        )
    }

    pub fn into_cached(self) -> (AssetUid, CookedAsset) {
        (
            self.uid,
            CookedAsset::MapCell(ColumnObject {
                uid: self.uid,
                data: self.data,
            }),
        )
    }

    pub(crate) fn prepare(&self) -> Result<PreparedScene> {
        if let Some((dir, scene)) = self.data.first.lock().unwrap().take()
            && dir.ptr_eq(&Arc::downgrade(&self.map.entry))
        {
            return Ok(scene);
        }
        self.map.entry().prepare_bound_cell(
            self.uid,
            self.data.wire_uid,
            &self.data.raw,
            registered_columns()?,
        )
    }
    pub(crate) fn bytes(&self) -> u64 {
        self.data.raw.len() as u64
    }
}

/// UID-addressed `.falx/cache/<platform>/<uid>.fcook` mount backed by any async `FileSystem`.
/// Shared identically between Web Editor (backend `LazyCookVfs`) and Web Release (`PakSliceVfs`).
pub struct CacheDirectoryMount<F: FileSystem> {
    fs: F,
    platform: String,
    paths: BTreeMap<String, AssetUid>,
}

impl<F: FileSystem> CacheDirectoryMount<F> {
    pub fn new(fs: F, platform: impl Into<String>) -> Self {
        Self {
            fs,
            platform: platform.into(),
            paths: BTreeMap::new(),
        }
    }

    pub fn with_paths(mut self, paths: BTreeMap<String, AssetUid>) -> Self {
        self.paths = paths;
        self
    }

    pub fn platform(&self) -> &str {
        &self.platform
    }

    pub fn asset_rel_path(&self, uid: AssetUid) -> String {
        format!(".falx/cache/{}/{}.fcook", self.platform, uid)
    }
}

impl<F: FileSystem> CookedAssetSource for CacheDirectoryMount<F> {
    fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        self.paths.get(path).copied()
    }

    fn read_cooked_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let path = self.asset_rel_path(uid);
            self.fs.read_all(&path).await
        })
    }
}

/// Mounted `.fpak` v3 container backed by any `FileSystem` (Local, HTTP, Memory, Android Asset).
pub struct PakMount<F: FileSystem> {
    name: String,
    fs: F,
    path: String,
    metadata: Metadata,
    pub target: u32,
    paths: BTreeMap<String, AssetUid>,
    entries: HashMap<AssetUid, PakV3EntryMeta>,
}

fn read_paths(ir: &mut Reader<'_>, path_count: usize) -> Result<BTreeMap<String, AssetUid>> {
    let mut paths = BTreeMap::new();
    for _ in 0..path_count {
        let p = PackagePath::parse(&ir.string(MAX_PACKAGE_PATH)?)?;
        let uid = AssetUid::from_bytes(ir.fixed::<16>()?);
        ensure(!uid.is_nil(), "nil uid in pak manifest")?;
        paths.insert(p.as_str().to_owned(), uid);
    }
    Ok(paths)
}
/// Read the path table directly without copying or decompressing large packaged payloads.
pub fn packaged_paths(bytes: &[u8]) -> Result<BTreeMap<String, AssetUid>> {
    let mut r = Reader::new(bytes);
    ensure(
        r.bytes(8)? == PACKAGE_MAGIC && r.u32()? == PAK_V3_VERSION,
        "invalid package header",
    )?;
    let _target = r.u32()?;
    let count = r.u32()? as usize;
    let _entries = r.u32()?;
    let length = r.u32()?;
    ensure(length <= MAX_PAK_V3_INDEX, "invalid package index length")?;
    read_paths(&mut Reader::new(r.bytes(length as usize)?), count)
}

impl<F: FileSystem> PakMount<F> {
    pub async fn open(fs: F, path: &str, expected_target: u32) -> Result<Self> {
        let metadata = fs.metadata(path).await?;
        ensure(
            metadata.length >= PAK_V3_HEADER_SIZE,
            "truncated pak v3 header",
        )?;
        let header = fs.read_range(path, 0, PAK_V3_HEADER_SIZE as u32).await?;
        let mut r = Reader::new(&header);
        ensure(r.bytes(8)? == PACKAGE_MAGIC, "invalid package signature")?;
        ensure(r.u32()? == PAK_V3_VERSION, "unsupported package version")?;
        let target = r.u32()?;
        ensure(
            target <= PC_VULKAN_PACKAGE_TARGET
                && (target == 0 || expected_target == 0 || target == expected_target),
            "package target mismatch",
        )?;
        let path_count = r.u32()? as usize;
        let entry_count = r.u32()? as usize;
        let index_length = r.u32()?;
        ensure(
            entry_count <= MAX_PAK_V3_ENTRIES && index_length <= MAX_PAK_V3_INDEX,
            "invalid pak v3 index size",
        )?;
        let data_start = PAK_V3_HEADER_SIZE + index_length as u64;
        ensure(data_start <= metadata.length, "truncated pak v3 index")?;
        let index_bytes = fs
            .read_range(path, PAK_V3_HEADER_SIZE, index_length)
            .await?;
        let mut ir = Reader::new(&index_bytes);
        let paths = read_paths(&mut ir, path_count)?;
        let mut entries = HashMap::with_capacity(entry_count);
        for _ in 0..entry_count {
            let uid = AssetUid::from_bytes(ir.fixed::<16>()?);
            let kind = ResourceKind::from_u32(ir.u32()?)?;
            let offset = ir.u64()?;
            let length = ir.u64()?;
            let content_hash = ir.fixed::<32>()?;
            let dep_count = ir.u32()? as usize;
            ensure(dep_count <= 4096, "too many entry dependencies")?;
            let mut dependencies = Vec::with_capacity(dep_count);
            for _ in 0..dep_count {
                dependencies.push(AssetUid::from_bytes(ir.fixed::<16>()?));
            }
            ensure(
                length > 0
                    && length <= MAX_COOKED_ENTRY
                    && offset >= data_start
                    && offset
                        .checked_add(length)
                        .is_some_and(|end| end <= metadata.length),
                "invalid pak v3 entry range",
            )?;
            ensure(
                !uid.is_nil()
                    && entries
                        .insert(
                            uid,
                            PakV3EntryMeta {
                                uid,
                                kind,
                                offset,
                                length,
                                content_hash,
                                dependencies,
                            },
                        )
                        .is_none(),
                "duplicate entry uid in pak v3",
            )?;
        }
        ir.done()?;
        let mut ranges: Vec<_> = entries
            .values()
            .map(|e| (e.offset, e.offset + e.length))
            .collect();
        ranges.sort_unstable();
        ensure(
            ranges.windows(2).all(|p| p[0].1 <= p[1].0),
            "overlapping pak v3 entries",
        )?;
        Ok(Self {
            name: path.to_owned(),
            fs,
            path: path.to_owned(),
            metadata,
            target,
            paths,
            entries,
        })
    }

    pub fn entries(&self) -> &HashMap<AssetUid, PakV3EntryMeta> {
        &self.entries
    }
}

impl<F: FileSystem + Send + Sync> CookedMount for PakMount<F> {
    fn name(&self) -> &str {
        &self.name
    }

    fn paths(&self) -> &BTreeMap<String, AssetUid> {
        &self.paths
    }

    fn entry_meta(&self, uid: AssetUid) -> Option<&PakV3EntryMeta> {
        self.entries.get(&uid)
    }

    fn read_entry_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let meta = self
                .entries
                .get(&uid)
                .ok_or_else(|| Error(format!("asset {uid} missing from pak {}", self.name)))?;
            let current = self.fs.metadata(&self.path).await?;
            ensure(
                current.version == self.metadata.version,
                "package changed during loading",
            )?;
            let len = u32::try_from(meta.length)
                .map_err(|_| Error("entry exceeds read range limit".into()))?;
            let bytes = self.fs.read_range(&self.path, meta.offset, len).await?;
            ensure(
                sha256(&bytes) == meta.content_hash,
                "corrupted pak v3 entry hash",
            )?;
            Ok(bytes)
        })
    }
}

impl<F: FileSystem + Send + Sync> CookedAssetSource for PakMount<F> {
    fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        self.paths.get(path).copied()
    }

    fn read_cooked_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        self.read_entry_bytes(uid)
    }
}

/// In-memory / editor-cache cooked mount supporting live updates for `.falx/cache/<platform>/`.
#[derive(Default)]
pub struct MemoryCookedMount {
    name: String,
    paths: BTreeMap<String, AssetUid>,
    entries: HashMap<AssetUid, (PakV3EntryMeta, Vec<u8>)>,
}

impl MemoryCookedMount {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            paths: BTreeMap::new(),
            entries: HashMap::new(),
        }
    }

    pub fn register_path(&mut self, path: PackagePath, uid: AssetUid) {
        self.paths.insert(path.as_str().to_owned(), uid);
    }

    pub fn upsert(
        &mut self,
        uid: AssetUid,
        kind: ResourceKind,
        payload: Vec<u8>,
        dependencies: Vec<AssetUid>,
    ) {
        let content_hash = sha256(&payload);
        let meta = PakV3EntryMeta {
            uid,
            kind,
            offset: 0,
            length: payload.len() as u64,
            content_hash,
            dependencies,
        };
        self.entries.insert(uid, (meta, payload));
    }

    pub fn upsert_cooked(&mut self, uid: AssetUid, asset: &CookedAsset) -> Result<()> {
        let payload = asset.encode()?;
        self.upsert(uid, asset.kind(), payload, asset.dependencies());
        Ok(())
    }
}

impl CookedMount for MemoryCookedMount {
    fn name(&self) -> &str {
        &self.name
    }

    fn paths(&self) -> &BTreeMap<String, AssetUid> {
        &self.paths
    }

    fn entry_meta(&self, uid: AssetUid) -> Option<&PakV3EntryMeta> {
        self.entries.get(&uid).map(|(m, _)| m)
    }

    fn read_entry_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            self.entries
                .get(&uid)
                .map(|(_, b)| b.clone())
                .ok_or_else(|| Error(format!("asset {uid} missing from mount {}", self.name)))
        })
    }
}

struct MountedSource {
    priority: i32,
    mount: Box<dyn CookedMount>,
}

/// Multi-pak / multi-source asset loader. Higher priority mounts override lower priority mounts
/// for both `PackagePath -> AssetUid` resolution and `AssetUid -> CookedAsset` lookup.
#[derive(Default)]
pub struct MultiMountLoader {
    mounts: Vec<MountedSource>,
    cache: HashMap<AssetUid, ([u8; 32], Arc<CookedAsset>)>,
}

impl MultiMountLoader {
    pub fn mount(&mut self, priority: i32, mount: Box<dyn CookedMount>) {
        self.mounts.push(MountedSource { priority, mount });
        // Stable sort descending by priority so highest priority wins; equal priorities keep later mount first.
        self.mounts.sort_by_key(|a| std::cmp::Reverse(a.priority));
    }

    pub fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        for m in &self.mounts {
            if let Some(uid) = m.mount.paths().get(path) {
                return Some(*uid);
            }
        }
        None
    }

    pub fn resolve_uid(&self, uid: AssetUid) -> Option<&str> {
        for m in &self.mounts {
            for (p, u) in m.mount.paths() {
                if *u == uid {
                    return Some(p.as_str());
                }
            }
        }
        None
    }

    fn find_entry(&self, uid: AssetUid) -> Option<(&dyn CookedMount, &PakV3EntryMeta)> {
        for m in &self.mounts {
            if let Some(meta) = m.mount.entry_meta(uid) {
                return Some((m.mount.as_ref(), meta));
            }
        }
        None
    }

    fn topo_order(&self, root: AssetUid) -> Result<Vec<AssetUid>> {
        fn visit(
            loader: &MultiMountLoader,
            uid: AssetUid,
            active: &mut HashSet<AssetUid>,
            done: &mut HashSet<AssetUid>,
            out: &mut Vec<AssetUid>,
            depth: u32,
        ) -> Result<()> {
            ensure(depth <= 64, "resource dependency depth exceeded")?;
            if done.contains(&uid) {
                return Ok(());
            }
            ensure(active.insert(uid), "cyclic resource dependency")?;
            let (_, meta) = loader
                .find_entry(uid)
                .ok_or_else(|| Error(format!("missing resource {uid}")))?;
            for &dep in &meta.dependencies {
                visit(loader, dep, active, done, out, depth + 1)?;
            }
            active.remove(&uid);
            done.insert(uid);
            out.push(uid);
            Ok(())
        }
        let mut out = Vec::new();
        visit(
            self,
            root,
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut out,
            0,
        )?;
        Ok(out)
    }

    pub async fn load_by_path(
        &mut self,
        path: &str,
    ) -> Result<(AssetUid, Vec<(AssetUid, Arc<CookedAsset>)>)> {
        let parsed = PackagePath::parse(path)?;
        let uid = self
            .resolve_path(parsed.as_str())
            .ok_or_else(|| Error(format!("package path not found: {path}")))?;
        let loaded = self.load_with_deps(uid).await?;
        Ok((uid, loaded))
    }

    pub async fn load_with_deps(
        &mut self,
        root: AssetUid,
    ) -> Result<Vec<(AssetUid, Arc<CookedAsset>)>> {
        let order = self.topo_order(root)?;
        let mut result = Vec::with_capacity(order.len());
        for uid in order {
            let (kind, hash, need_load) = {
                let (_, meta) = self
                    .find_entry(uid)
                    .ok_or_else(|| Error(format!("missing resource {uid}")))?;
                let hit = self
                    .cache
                    .get(&uid)
                    .is_some_and(|(cached_hash, _)| *cached_hash == meta.content_hash);
                (meta.kind, meta.content_hash, !hit)
            };
            if need_load {
                let bytes = {
                    let (mount, _) = self
                        .find_entry(uid)
                        .ok_or_else(|| Error(format!("missing resource {uid}")))?;
                    mount.read_entry_bytes(uid).await?
                };
                let cooked = Arc::new(CookedAsset::decode(kind, &bytes)?.check_uid(uid)?);
                self.cache.insert(uid, (hash, cooked));
            }
            result.push((uid, self.cache[&uid].1.clone()));
        }
        Ok(result)
    }

    /// Reads raw `.fcook` bytes for a single UID from the highest-priority mounted source.
    pub fn read_uid_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let (mount, _) = self
                .find_entry(uid)
                .ok_or_else(|| Error(format!("missing resource {uid}")))?;
            mount.read_entry_bytes(uid).await
        })
    }

    /// Loads and decodes a single UID without recursively blocking on its entire dependency tree.
    pub fn load_single<'a>(
        &'a self,
        uid: AssetUid,
    ) -> crate::filesystem::IoFuture<'a, CookedAsset> {
        Box::pin(async move {
            let (mount, meta) = self
                .find_entry(uid)
                .ok_or_else(|| Error(format!("missing resource {uid}")))?;
            let kind = meta.kind;
            let bytes = mount.read_entry_bytes(uid).await?;
            CookedAsset::decode(kind, &bytes)?.check_uid(uid)
        })
    }

    /// Returns entry metadata for `uid` from the highest-priority mount, if present.
    pub fn entry_meta(&self, uid: AssetUid) -> Option<&PakV3EntryMeta> {
        self.find_entry(uid).map(|(_, meta)| meta)
    }
}

impl CookedAssetSource for MultiMountLoader {
    fn resolve_path(&self, path: &str) -> Option<AssetUid> {
        MultiMountLoader::resolve_path(self, path)
    }

    fn read_cooked_bytes<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, Vec<u8>> {
        self.read_uid_bytes(uid)
    }

    fn load_cooked<'a>(&'a self, uid: AssetUid) -> crate::filesystem::IoFuture<'a, CookedAsset> {
        self.load_single(uid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        CookedPixelFormat, CookedTextureDimension, ResolvedMaterialV2, SamplerConfig, TextureAsset,
        TextureMip,
    };
    use crate::filesystem::{MemoryFileSystem, ready};

    fn solid_tex(rgba: [u8; 4]) -> TextureAsset {
        TextureAsset {
            width: 1,
            height: 1,
            layers: 1,
            dimension: CookedTextureDimension::D2,
            format: CookedPixelFormat::Rgba8UnormSrgb,
            sampler: SamplerConfig::default(),
            mips: vec![TextureMip {
                width: 1,
                height: 1,
                data: rgba.to_vec(),
            }],
        }
    }

    #[test]
    fn multi_pak_mount_resolves_cross_pak_deps_and_priority_override() {
        let tex_uid = AssetUid::deterministic("test", "/assets/tex/albedo");
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/wall");

        let base_tex = CookedAsset::Texture(solid_tex([10, 20, 30, 255]));
        let base_pak_bytes = PakV3Writer::write(
            1,
            &[(PackagePath::parse("/assets/tex/albedo").unwrap(), tex_uid)],
            &[PakV3Input {
                uid: tex_uid,
                kind: ResourceKind::Texture,
                payload: base_tex.encode().unwrap(),
                dependencies: vec![],
            }],
        )
        .unwrap();

        let mut resolved_mat = ResolvedMaterialV2::default_standard_lit();
        resolved_mat
            .textures
            .insert("albedo_map".into(), Some(tex_uid));
        let mat = CookedAsset::Material(resolved_mat);
        let scene_pak_bytes = PakV3Writer::write(
            1,
            &[(PackagePath::parse("/assets/mat/wall").unwrap(), mat_uid)],
            &[PakV3Input {
                uid: mat_uid,
                kind: ResourceKind::Material,
                payload: mat.encode().unwrap(),
                dependencies: mat.dependencies(),
            }],
        )
        .unwrap();

        let patch_tex = CookedAsset::Texture(solid_tex([200, 210, 220, 255]));
        let patch_pak_bytes = PakV3Writer::write(
            1,
            &[],
            &[PakV3Input {
                uid: tex_uid,
                kind: ResourceKind::Texture,
                payload: patch_tex.encode().unwrap(),
                dependencies: vec![],
            }],
        )
        .unwrap();

        let base_mount = ready(PakMount::open(
            MemoryFileSystem::from_file("base.fpak", base_pak_bytes),
            "base.fpak",
            1,
        ))
        .unwrap();
        let scene_mount = ready(PakMount::open(
            MemoryFileSystem::from_file("scene.fpak", scene_pak_bytes),
            "scene.fpak",
            1,
        ))
        .unwrap();
        let patch_mount = ready(PakMount::open(
            MemoryFileSystem::from_file("patch.fpak", patch_pak_bytes),
            "patch.fpak",
            1,
        ))
        .unwrap();

        let mut loader = MultiMountLoader::default();
        loader.mount(0, Box::new(base_mount));
        loader.mount(10, Box::new(scene_mount));
        loader.mount(100, Box::new(patch_mount));

        let (resolved_uid, items) = ready(loader.load_by_path("/assets/mat/wall")).unwrap();
        assert_eq!(resolved_uid, mat_uid);
        // Texture dependency must be loaded before Material and come from highest-priority patch pak.
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].0, tex_uid);
        assert_eq!(items[1].0, mat_uid);
        match items[0].1.as_ref() {
            CookedAsset::Texture(t) => assert_eq!(t.mips[0].data, vec![200, 210, 220, 255]),
            other => panic!("expected texture, got {other:?}"),
        }
    }

    #[test]
    fn cache_directory_mount_loads_self_describing_fcook_by_uid() {
        let tex_uid = AssetUid::deterministic("test", "/assets/tex/albedo");
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/body");
        let tex = CookedAsset::Texture(solid_tex([10, 20, 30, 255]));
        let mut resolved_mat = ResolvedMaterialV2::default_standard_lit();
        resolved_mat
            .textures
            .insert("albedo_map".into(), Some(tex_uid));
        let mat = CookedAsset::Material(resolved_mat);
        let fs = MemoryFileSystem::default();
        fs.insert(
            &format!(".falx/cache/web/{tex_uid}.fcook"),
            tex.encode().unwrap(),
        );
        fs.insert(
            &format!(".falx/cache/web/{mat_uid}.fcook"),
            mat.encode().unwrap(),
        );

        let mount = CacheDirectoryMount::new(fs, "web");
        let loaded_mat = ready(mount.load_cooked(mat_uid)).unwrap();
        assert_eq!(loaded_mat.kind(), ResourceKind::Material);
        assert_eq!(loaded_mat.dependencies(), vec![tex_uid]);
        let loaded_tex = ready(mount.load_cooked(tex_uid)).unwrap();
        assert_eq!(loaded_tex.kind(), ResourceKind::Texture);
    }
}
