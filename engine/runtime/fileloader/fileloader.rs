use crate::filesystem::{FileSystem, Metadata};
use crate::foundation::{CameraPose, Error, Result, Transform, binary::Reader, ensure};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};
pub mod assets;
pub mod cooked;
pub mod mount;
pub mod shader;
pub mod uid;

use assets::RenderAssets;
pub const PACKAGE_MAGIC: &[u8; 8] = b"FLXPACK1";
pub const SCENE_MAGIC: &[u8; 8] = b"FLXSCN01";
pub const VERSION: u32 = 1;
pub const SCENE_ASSETS_VERSION: u32 = 2;
pub const ANDROID_PACKAGE_TARGET: u32 = 3;
pub const PC_VULKAN_PACKAGE_TARGET: u32 = 4;
pub const HEADER_SIZE: u64 = 24;
pub const MAX_ENTRY: u64 = 16 * 1024 * 1024;
pub const MAX_OBJECTS: usize = 1024;
#[derive(Clone, Debug, PartialEq)]
pub struct ObjectData {
    pub id: u32,
    pub name: String,
    pub primitive: u32,
    pub transform: Transform,
    pub color: [f32; 4],
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SceneData {
    pub objects: Vec<ObjectData>,
    pub camera: CameraPose,
    pub assets: Option<Arc<RenderAssets>>,
}
impl SceneData {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.objects.len() <= MAX_OBJECTS,
            "scene object limit reached",
        )?;
        ensure(self.camera.valid(), "invalid camera")?;
        let mut ids = HashSet::new();
        for o in &self.objects {
            ensure(
                ids.insert(o.id) && o.id > 0,
                "duplicate or invalid object id",
            )?;
            ensure(o.name.len() <= 256, "object name too long")?;
            ensure(o.primitive <= 1 && o.transform.valid(), "invalid object")?;
            ensure(
                o.color
                    .iter()
                    .all(|v| v.is_finite() && (0. ..=1.).contains(v)),
                "invalid material",
            )?;
        }
        if let Some(assets) = &self.assets {
            assets.validate()?;
            for id in assets.object_materials.keys() {
                ensure(
                    ids.contains(id),
                    &format!("material assigned to missing object {id}"),
                )?;
            }
        }
        Ok(())
    }
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_ENTRY,
            "scene exceeds resource limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(r.bytes(8)? == SCENE_MAGIC, "invalid scene signature")?;
        let version = r.u32()?;
        ensure(
            matches!(version, VERSION | SCENE_ASSETS_VERSION),
            "unsupported scene version",
        )?;
        let count = r.u32()? as usize;
        ensure(count <= MAX_OBJECTS, "too many objects")?;
        let mut camera = CameraPose::default();
        for v in &mut camera.eye {
            *v = r.f32()?;
        }
        for v in &mut camera.look_at {
            *v = r.f32()?;
        }
        camera.fov_y = r.f32()?;
        camera.near = r.f32()?;
        camera.far = r.f32()?;
        let mut objects = Vec::with_capacity(count);
        for _ in 0..count {
            let id = r.u32()?;
            let primitive = r.u32()?;
            let name = r.string(256)?;
            let mut transform = Transform::default();
            for v in transform
                .translation
                .iter_mut()
                .chain(&mut transform.rotation)
                .chain(&mut transform.scale)
            {
                *v = r.f32()?;
            }
            let mut color = [0.; 4];
            for v in &mut color {
                *v = r.f32()?;
            }
            objects.push(ObjectData {
                id,
                name,
                primitive,
                transform,
                color,
            });
        }
        let assets = if version == SCENE_ASSETS_VERSION {
            Some(Arc::new(RenderAssets::decode(&mut r)?))
        } else {
            None
        };
        r.done()?;
        let scene = Self {
            objects,
            camera,
            assets,
        };
        scene.validate()?;
        Ok(scene)
    }
}
#[derive(Clone, Debug)]
pub struct Entry {
    pub id: u32,
    pub kind: u32,
    pub offset: u64,
    pub length: u64,
    pub dependencies: Vec<u32>,
}
pub struct FileLoader<F: FileSystem> {
    fs: F,
    path: String,
    metadata: Metadata,
    pub entries: HashMap<u32, Entry>,
    cache: HashMap<u32, Arc<SceneData>>,
}
impl<F: FileSystem> FileLoader<F> {
    pub async fn open(fs: F, path: &str, target: u32) -> Result<Self> {
        let metadata = fs.metadata(path).await?;
        ensure(
            metadata.length >= HEADER_SIZE && metadata.length <= u32::MAX as u64,
            "invalid package length",
        )?;
        let header = fs.read_range(path, 0, HEADER_SIZE as u32).await?;
        let mut r = Reader::new(&header);
        ensure(r.bytes(8)? == PACKAGE_MAGIC, "invalid package signature")?;
        ensure(r.u32()? == VERSION, "unsupported package version")?;
        let actual_target = r.u32()?;
        ensure(
            actual_target <= PC_VULKAN_PACKAGE_TARGET
                && (actual_target == 0 || actual_target == target),
            "package target mismatch",
        )?;
        let count = r.u32()?;
        let index_length = r.u32()?;
        ensure(
            count > 0 && count <= 4096 && index_length <= 1024 * 1024,
            "invalid package index size",
        )?;
        let data_start = HEADER_SIZE + index_length as u64;
        ensure(data_start <= metadata.length, "truncated package index")?;
        let index = fs.read_range(path, HEADER_SIZE, index_length).await?;
        let mut r = Reader::new(&index);
        let mut entries = HashMap::new();
        for _ in 0..count {
            let id = r.u32()?;
            let kind = r.u32()?;
            let offset = r.u64()?;
            let length = r.u64()?;
            ensure(r.u32()? == VERSION, "unsupported entry version")?;
            let n = r.u32()?;
            ensure(n <= 256, "too many resource dependencies")?;
            let mut dependencies = Vec::new();
            for _ in 0..n {
                dependencies.push(r.u32()?);
            }
            ensure(
                length > 0
                    && length <= MAX_ENTRY
                    && offset >= data_start
                    && offset
                        .checked_add(length)
                        .is_some_and(|n| n <= metadata.length),
                "invalid package entry range",
            )?;
            ensure(
                id > 0
                    && entries
                        .insert(
                            id,
                            Entry {
                                id,
                                kind,
                                offset,
                                length,
                                dependencies,
                            },
                        )
                        .is_none(),
                "duplicate resource id",
            )?;
        }
        r.done()?;
        let mut ranges: Vec<_> = entries
            .values()
            .map(|e| (e.offset, e.offset + e.length))
            .collect();
        ranges.sort_unstable();
        ensure(
            ranges.windows(2).all(|p| p[0].1 <= p[1].0),
            "overlapping package entries",
        )?;
        for e in entries.values() {
            ensure(
                e.dependencies.iter().all(|d| entries.contains_key(d)),
                "missing resource dependency",
            )?;
        }
        let loader = Self {
            fs,
            path: path.into(),
            metadata,
            entries,
            cache: HashMap::new(),
        };
        for id in loader.entries.keys() {
            loader.order(*id)?;
        }
        Ok(loader)
    }
    fn order(&self, id: u32) -> Result<Vec<u32>> {
        fn visit(
            id: u32,
            entries: &HashMap<u32, Entry>,
            active: &mut HashSet<u32>,
            done: &mut HashSet<u32>,
            out: &mut Vec<u32>,
            depth: u32,
        ) -> Result<()> {
            ensure(depth <= 64, "resource dependency depth exceeded")?;
            if done.contains(&id) {
                return Ok(());
            }
            ensure(active.insert(id), "cyclic resource dependency")?;
            let entry = entries
                .get(&id)
                .ok_or_else(|| Error("resource not found".into()))?;
            for d in &entry.dependencies {
                visit(*d, entries, active, done, out, depth + 1)?;
            }
            active.remove(&id);
            done.insert(id);
            out.push(id);
            Ok(())
        }
        let mut out = Vec::new();
        visit(
            id,
            &self.entries,
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut out,
            0,
        )?;
        Ok(out)
    }
    pub async fn scene(&mut self, id: u32) -> Result<Arc<SceneData>> {
        ensure(
            self.fs.metadata(&self.path).await?.version == self.metadata.version,
            "package changed during loading",
        )?;
        for next in self.order(id)? {
            if self.cache.contains_key(&next) {
                continue;
            }
            let e = &self.entries[&next];
            ensure(e.kind == 1, "unsupported resource type")?;
            let bytes = self
                .fs
                .read_range(&self.path, e.offset, e.length as u32)
                .await?;
            let scene = Arc::new(SceneData::decode(&bytes)?);
            self.cache.insert(next, scene);
        }
        ensure(
            self.fs.metadata(&self.path).await?.version == self.metadata.version,
            "package changed during loading",
        )?;
        Ok(self.cache[&id].clone())
    }
}
