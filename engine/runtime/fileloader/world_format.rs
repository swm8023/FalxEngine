//! Pure binary wire protocols for partitioned world streaming (`FLXWLD01` / `FLXSEC01`)
//! and persisted `[world_partition]` schema types.
//!
//! Spatial bucketing math lives in `crate::scene::streaming::partition_math`;
//! dependency classification lives in `crate::scene::streaming::dependency`.

use super::cooked::{
    MAX_COOKED_ENTRY, MAX_SCENE_ENTITIES, PreparedRecord, validate_scene_entities,
};
use super::ecs_asset::Record;
use super::uid::{AssetUid, ResourceKind};
use crate::foundation::{
    Error, Result, Transform,
    binary::{Reader, Writer},
    ensure,
};
use crate::render::{LightingPath, PostProcessSettings};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};

pub const WORLD_MANIFEST_MAGIC: &[u8; 8] = b"FLXWLD01";
pub const SECTION_ASSET_MAGIC: &[u8; 8] = b"FLXSEC01";
pub const WORLD_STREAMING_VERSION: u32 = 4;
pub mod cell_codec;

// Existing clients can keep the original Rust names and binary discriminant.
pub use CellAsset as SectionAsset;
pub use CellAssetSummary as SectionAssetSummary;
pub use CellDesc as SectionBoxDesc;
pub use CellId as SectionId;
pub use SECTION_ASSET_MAGIC as CELL_ASSET_MAGIC;
pub const MAX_WORLD_SECTIONS: usize = 65_536;
pub const MAX_WORLD_GROUPS: usize = 65_536;

/// Deterministic `WorldManifest` UID derived from a source partitioned scene UID.
pub fn world_manifest_uid_for_scene(scene_uid: AssetUid) -> AssetUid {
    AssetUid::deterministic("falx.world_manifest", &scene_uid.to_canonical())
}

fn default_true() -> bool {
    true
}

fn default_entity_range() -> f32 {
    128.0
}

fn vec3_finite(v: [f32; 3]) -> bool {
    v.into_iter().all(f32::is_finite)
}

/// Cell IDs are local to a file. Cell 0 is the persistent entry.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct CellId(pub u32);

impl CellId {
    pub const PERSISTENT: Self = Self(0);

    pub const fn is_persistent(self) -> bool {
        self.0 == 0
    }
}

/// Axes used for spatial cell bucketing (`XZ` for horizontal worlds, `XYZ` for full 3D worlds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpatialAxes {
    #[default]
    Xz,
    Xyz,
}

/// Distance or projected screen-size metric used for LOD/HLOD threshold evaluation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LodMetric {
    #[default]
    Distance,
    ScreenSize,
}

/// One numeric distance bucket (`max_range` in meters) used to isolate streaming ranges.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamingBucketConfig {
    pub max_range: f32,
    #[serde(default)]
    pub cell_size: f32,
    #[serde(default)]
    pub preload_margin: f32,
    #[serde(default)]
    pub hysteresis: f32,
}

impl StreamingBucketConfig {
    pub fn default_buckets() -> Vec<Self> {
        vec![
            Self {
                max_range: 64.0,
                cell_size: 64.0,
                preload_margin: 16.0,
                hysteresis: 16.0,
            },
            Self {
                max_range: 128.0,
                cell_size: 128.0,
                preload_margin: 24.0,
                hysteresis: 24.0,
            },
            Self {
                max_range: 256.0,
                cell_size: 256.0,
                preload_margin: 32.0,
                hysteresis: 32.0,
            },
            Self {
                max_range: 512.0,
                cell_size: 512.0,
                preload_margin: 64.0,
                hysteresis: 64.0,
            },
            Self {
                max_range: 1024.0,
                cell_size: 1024.0,
                preload_margin: 96.0,
                hysteresis: 96.0,
            },
        ]
    }

    pub fn effective_cell_size(&self) -> f32 {
        if self.cell_size > 0.0 {
            self.cell_size
        } else {
            self.max_range
        }
    }

    pub fn validate(&self) -> Result<()> {
        ensure(
            self.max_range.is_finite() && self.max_range > 0.0,
            "streaming bucket max_range must be finite and > 0",
        )?;
        let cell = self.effective_cell_size();
        ensure(
            cell.is_finite() && cell > 0.0 && self.cell_size.is_finite() && self.cell_size >= 0.0,
            "streaming bucket cell_size must be finite and >= 0",
        )?;
        ensure(
            self.preload_margin.is_finite() && self.preload_margin >= 0.0,
            "streaming bucket preload_margin must be finite and >= 0",
        )?;
        ensure(
            self.hysteresis.is_finite() && self.hysteresis >= 0.0,
            "streaming bucket hysteresis must be finite and >= 0",
        )?;
        Ok(())
    }
}

/// Optional world-level data layer definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DataLayerDef {
    pub id: u16,
    pub name: String,
    #[serde(default = "default_true")]
    pub default_active: bool,
}

/// World-level partitioning settings authored under `[world_partition]` in `.scene.toml`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldPartitionSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub spatial_axes: SpatialAxes,
    #[serde(default = "default_entity_range")]
    pub default_entity_range: f32,
    #[serde(default = "StreamingBucketConfig::default_buckets")]
    pub buckets: Vec<StreamingBucketConfig>,
    #[serde(default)]
    pub data_layers: Vec<DataLayerDef>,
}

impl Default for WorldPartitionSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            spatial_axes: SpatialAxes::Xz,
            default_entity_range: default_entity_range(),
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: Vec::new(),
        }
    }
}

fn validate_bucket_list(buckets: &[StreamingBucketConfig]) -> Result<()> {
    ensure(
        !buckets.is_empty(),
        "world partition requires at least one numeric distance bucket",
    )?;
    let mut prev = 0.0_f32;
    for b in buckets {
        b.validate()?;
        ensure(
            b.max_range > prev,
            "streaming buckets must be strictly ascending by max_range",
        )?;
        prev = b.max_range;
    }
    Ok(())
}

impl WorldPartitionSettings {
    pub fn validate(&self) -> Result<()> {
        ensure(
            self.default_entity_range.is_finite() && self.default_entity_range > 0.0,
            "world partition default_entity_range must be finite and > 0",
        )?;
        validate_bucket_list(&self.buckets)?;
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for dl in &self.data_layers {
            ensure(
                !dl.name.trim().is_empty(),
                "data layer name cannot be empty",
            )?;
            ensure(ids.insert(dl.id), "duplicate data layer id")?;
            ensure(names.insert(dl.name.as_str()), "duplicate data layer name")?;
        }
        Ok(())
    }
}

/// Unified runtime spatial directory entry for one streamable `SectionAsset` (`Section Box`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellDesc {
    #[serde(rename = "cell_id", alias = "section_id")]
    pub section_id: SectionId,
    #[serde(default)]
    pub label: String,
    pub bucket_range: f32,
    pub cell_coord: [i32; 3],
    pub aabb_min: [f32; 3],
    pub aabb_max: [f32; 3],
    pub load_range: f32,
    pub unload_range: f32,
    #[serde(default)]
    pub always_loaded: bool,
    #[serde(default)]
    pub is_manual: bool,
    #[serde(default)]
    pub data_layers: Vec<u16>,
    #[serde(rename = "cell_uid", alias = "section_uid")]
    pub section_uid: AssetUid,
    pub entity_count: u32,
    #[serde(default)]
    pub estimated_gpu_bytes: u64,
}

impl CellDesc {
    pub fn cell_id(&self) -> CellId {
        self.section_id
    }
    pub fn cell_uid(&self) -> AssetUid {
        self.section_uid
    }

    pub fn validate(&self) -> Result<()> {
        ensure(
            !self.section_id.is_persistent(),
            "Cell cannot use persistent SectionId(0)",
        )?;
        ensure(!self.section_uid.is_nil(), "Cell cell_uid cannot be nil")?;
        ensure(
            self.bucket_range.is_finite() && self.bucket_range > 0.0,
            "Cell bucket_range must be finite and > 0",
        )?;
        ensure(
            vec3_finite(self.aabb_min)
                && vec3_finite(self.aabb_max)
                && (0..3).all(|i| self.aabb_min[i] <= self.aabb_max[i]),
            "Cell AABB is invalid",
        )?;
        ensure(
            self.load_range.is_finite()
                && self.load_range >= 0.0
                && self.unload_range.is_finite()
                && self.unload_range >= self.load_range,
            "Cell load/unload ranges are invalid",
        )?;
        Ok(())
    }

    /// Euclidean distance from `point` to the closest point on this box's AABB.
    pub fn distance_to_point(&self, point: [f32; 3], axes: SpatialAxes) -> f32 {
        let dx = if point[0] < self.aabb_min[0] {
            self.aabb_min[0] - point[0]
        } else if point[0] > self.aabb_max[0] {
            point[0] - self.aabb_max[0]
        } else {
            0.0
        };
        let dy = match axes {
            SpatialAxes::Xz => 0.0,
            SpatialAxes::Xyz => {
                if point[1] < self.aabb_min[1] {
                    self.aabb_min[1] - point[1]
                } else if point[1] > self.aabb_max[1] {
                    point[1] - self.aabb_max[1]
                } else {
                    0.0
                }
            }
        };
        let dz = if point[2] < self.aabb_min[2] {
            self.aabb_min[2] - point[2]
        } else if point[2] > self.aabb_max[2] {
            point[2] - self.aabb_max[2]
        } else {
            0.0
        };
        (dx * dx + dy * dy + dz * dz).sqrt()
    }
}

/// Flat replacement-group descriptor used to initialize `GroupResidencyTable` in Stage 1.
/// Supports arbitrary multi-level HLOD chains via `parent_group_id`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroupDesc {
    pub group_id: u32,
    pub center: [f32; 3],
    pub radius: f32,
    #[serde(default)]
    pub metric: LodMetric,
    pub enter_threshold: f32,
    pub exit_threshold: f32,
    pub total_children: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[serde(rename = "proxy_cell", alias = "proxy_section")]
    pub proxy_section: Option<SectionId>,
    #[serde(default)]
    pub data_layers: Vec<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_group_id: Option<u32>,
}

impl GroupDesc {
    pub fn validate(&self) -> Result<()> {
        ensure(vec3_finite(self.center), "group center must be finite")?;
        ensure(
            self.radius.is_finite() && self.radius >= 0.0,
            "group radius must be finite and >= 0",
        )?;
        ensure(
            self.enter_threshold.is_finite() && self.exit_threshold.is_finite(),
            "group thresholds must be finite",
        )?;
        match self.metric {
            LodMetric::Distance => {
                ensure(
                    self.enter_threshold >= 0.0 && self.exit_threshold >= self.enter_threshold,
                    "distance group requires 0 <= enter_threshold <= exit_threshold",
                )?;
            }
            LodMetric::ScreenSize => {
                ensure(
                    self.exit_threshold >= 0.0 && self.enter_threshold >= self.exit_threshold,
                    "screen_size group requires 0 <= exit_threshold <= enter_threshold",
                )?;
            }
        }
        ensure(
            self.parent_group_id != Some(self.group_id),
            "group cannot reference itself as parent_group_id",
        )?;
        Ok(())
    }
}

/// Stage 1 resident spatial directory (`FLXWLD01`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldManifest {
    pub world_uid: AssetUid,
    pub name: String,
    #[serde(default)]
    pub lighting_path: LightingPath,
    #[serde(default)]
    pub post_process: PostProcessSettings,
    #[serde(default)]
    pub spatial_axes: SpatialAxes,
    #[serde(default = "StreamingBucketConfig::default_buckets")]
    pub buckets: Vec<StreamingBucketConfig>,
    #[serde(default)]
    pub data_layers: Vec<DataLayerDef>,
    #[serde(rename = "persistent_cell", alias = "persistent_section")]
    pub persistent_section: AssetUid,
    #[serde(default)]
    #[serde(rename = "cells", alias = "sections")]
    pub sections: Vec<SectionBoxDesc>,
    #[serde(default)]
    pub groups: Vec<GroupDesc>,
}

impl WorldManifest {
    pub fn cells(&self) -> &[CellDesc] {
        &self.sections
    }
    pub fn persistent_cell(&self) -> AssetUid {
        self.persistent_section
    }

    pub fn validate(&self) -> Result<()> {
        ensure(
            !self.world_uid.is_nil(),
            "world manifest world_uid cannot be nil",
        )?;
        ensure(
            !self.persistent_section.is_nil(),
            "world manifest persistent_cell cannot be nil",
        )?;
        self.post_process.validate()?;
        validate_bucket_list(&self.buckets)?;
        ensure(
            self.sections.len() <= MAX_WORLD_SECTIONS,
            "too many streaming Cells in world manifest",
        )?;
        ensure(
            self.groups.len() <= MAX_WORLD_GROUPS,
            "too many replacement groups in world manifest",
        )?;
        let mut layer_ids = HashSet::new();
        let mut layer_names = HashSet::new();
        for dl in &self.data_layers {
            ensure(
                !dl.name.trim().is_empty(),
                "data layer name cannot be empty",
            )?;
            ensure(layer_ids.insert(dl.id), "duplicate data layer id")?;
            ensure(
                layer_names.insert(dl.name.as_str()),
                "duplicate data layer name",
            )?;
        }
        let mut section_ids = HashSet::new();
        let mut uids = HashSet::from([self.persistent_section]);
        for s in &self.sections {
            s.validate()?;
            ensure(uids.insert(s.section_uid), "duplicate Cell UID")?;
            ensure(
                section_ids.insert(s.section_id),
                "duplicate cell_id in world manifest",
            )?;
            for &dl in &s.data_layers {
                ensure(
                    layer_ids.contains(&dl),
                    "Cell references unknown data layer id",
                )?;
            }
        }
        let mut group_ids = HashSet::new();
        for g in &self.groups {
            g.validate()?;
            ensure(
                g.proxy_section
                    .is_none_or(|id| id.is_persistent() || section_ids.contains(&id)),
                "unknown group proxy Cell",
            )?;
            ensure(
                group_ids.insert(g.group_id),
                "duplicate group_id in world manifest",
            )?;
            for &dl in &g.data_layers {
                ensure(
                    layer_ids.contains(&dl),
                    "group references unknown data layer id",
                )?;
            }
        }
        let parent_map: std::collections::HashMap<u32, Option<u32>> = self
            .groups
            .iter()
            .map(|g| (g.group_id, g.parent_group_id))
            .collect();
        for g in &self.groups {
            let mut cursor = g.parent_group_id;
            let mut visited = HashSet::new();
            visited.insert(g.group_id);
            while let Some(pg) = cursor {
                ensure(
                    group_ids.contains(&pg),
                    "group references unknown parent_group_id",
                )?;
                ensure(
                    visited.insert(pg),
                    "cyclic parent_group_id chain in world manifest",
                )?;
                cursor = parent_map.get(&pg).copied().flatten();
            }
        }
        Ok(())
    }

    /// Returns all section UIDs required for packaging/analysis (persistent + all section boxes).
    pub fn dependencies(&self) -> Vec<AssetUid> {
        let mut deps = BTreeSet::new();
        if !self.persistent_section.is_nil() {
            deps.insert(self.persistent_section);
        }
        for s in &self.sections {
            if !s.section_uid.is_nil() {
                deps.insert(s.section_uid);
            }
        }
        deps.into_iter().collect()
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let data = serde_json::to_vec(self).map_err(|e| Error(e.to_string()))?;
        ensure(
            (data.len() as u64) + 16 <= MAX_COOKED_ENTRY,
            "world manifest exceeds size limit",
        )?;
        let mut w = Writer::default();
        w.bytes(WORLD_MANIFEST_MAGIC);
        w.u32(WORLD_STREAMING_VERSION);
        w.u32(data.len() as u32);
        w.bytes(&data);
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.get(8..12) == Some(&cell_codec::MAP_VERSION.to_le_bytes()) {
            return Ok(cell_codec::MapEntry::decode(bytes)?.manifest);
        }
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "world manifest exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == WORLD_MANIFEST_MAGIC,
            "invalid world manifest signature",
        )?;
        ensure(
            r.u32()? == WORLD_STREAMING_VERSION,
            "unsupported world manifest version",
        )?;
        let size = r.u32()? as usize;
        let data = r.bytes(size)?;
        r.done()?;
        let manifest: Self = serde_json::from_slice(data).map_err(|e| Error(e.to_string()))?;
        manifest.validate()?;
        Ok(manifest)
    }
}

/// Informational per-asset size entry stored in `SectionAsset` for budgeting and analysis
/// without triggering eager Stage 2 loading.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellAssetSummary {
    pub uid: AssetUid,
    pub kind: ResourceKind,
    pub estimated_bytes: u64,
}

/// Stage 2 lightweight ECS entity & LOD metadata section (`FLXSEC01`).
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CellAsset {
    #[serde(rename = "cell_id", alias = "section_id")]
    pub section_id: SectionId,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub local_offset: Transform,
    #[serde(default)]
    pub entities: Vec<Record>,
    #[serde(default)]
    pub asset_summary: Vec<SectionAssetSummary>,
}

impl CellAsset {
    pub fn cell_id(&self) -> CellId {
        self.section_id
    }

    pub fn validate(&self) -> Result<()> {
        self.validate_and_prepare(false, |_| {})
    }

    pub(crate) fn prepare_mount(&self, validated: bool) -> Result<Vec<PreparedRecord>> {
        ensure(
            self.entities.len() <= MAX_SCENE_ENTITIES,
            "too many Cell entities",
        )?;
        if validated {
            return PreparedRecord::project_rows(&self.entities, true).collect();
        }
        let mut prepared = Vec::with_capacity(self.entities.len());
        self.validate_and_prepare(true, |row| prepared.push(row))?;
        Ok(prepared)
    }

    fn validate_and_prepare(
        &self,
        parallel: bool,
        prepared: impl FnMut(PreparedRecord),
    ) -> Result<()> {
        ensure(
            self.entities.len() <= MAX_SCENE_ENTITIES,
            "too many Cell entities",
        )?;
        ensure(self.local_offset.valid(), "invalid Cell local_offset")?;
        validate_scene_entities(&self.entities, parallel, prepared)?;
        for entry in &self.asset_summary {
            ensure(
                !entry.uid.is_nil(),
                "Cell asset_summary entry uid cannot be nil",
            )?;
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let data = serde_json::to_vec(self).map_err(|e| Error(e.to_string()))?;
        ensure(
            (data.len() as u64) + 16 <= MAX_COOKED_ENTRY,
            "Cell asset exceeds size limit",
        )?;
        let mut w = Writer::default();
        w.bytes(SECTION_ASSET_MAGIC);
        w.u32(WORLD_STREAMING_VERSION);
        w.u32(data.len() as u32);
        w.bytes(&data);
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.get(8..12) == Some(&cell_codec::MAP_VERSION.to_le_bytes()) {
            return Ok(std::sync::Arc::unwrap_or_clone(
                cell_codec::DecodedCell::decode(bytes)?.cell,
            ));
        }
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "Cell asset exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == SECTION_ASSET_MAGIC,
            "invalid Cell asset signature",
        )?;
        ensure(
            r.u32()? == WORLD_STREAMING_VERSION,
            "unsupported Cell asset version",
        )?;
        let size = r.u32()? as usize;
        let data = r.bytes(size)?;
        r.done()?;
        let section: Self = serde_json::from_slice(data).map_err(|e| Error(e.to_string()))?;
        section.validate()?;
        Ok(section)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::cooked::{
        CookedAsset, FCOOK_ZSTD_MAGIC, MeshRendererData, RenderBundle, SceneAsset,
    };

    fn wrap_flxz_raw_zstd(payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(payload.len() + 32);
        frame.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD]);
        frame.push(0xA0);
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        let max_block = 128 * 1024;
        if payload.is_empty() {
            let hdr: u32 = 1;
            frame.extend_from_slice(&hdr.to_le_bytes()[..3]);
        } else {
            let chunks: Vec<&[u8]> = payload.chunks(max_block).collect();
            for (i, chunk) in chunks.iter().enumerate() {
                let last = if i + 1 == chunks.len() { 1u32 } else { 0u32 };
                let hdr = last | ((chunk.len() as u32) << 3);
                frame.extend_from_slice(&hdr.to_le_bytes()[..3]);
                frame.extend_from_slice(chunk);
            }
        }
        let mut wrapped = Vec::with_capacity(16 + frame.len());
        wrapped.extend_from_slice(FCOOK_ZSTD_MAGIC);
        wrapped.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        wrapped.extend_from_slice(&frame);
        wrapped
    }

    #[test]
    fn world_manifest_and_section_asset_binary_and_zstd_roundtrip() {
        let world_uid = AssetUid::deterministic("world", "demo");
        let persistent_uid = AssetUid::deterministic("section", "persistent");
        let sec_uid = AssetUid::deterministic("section", "b256_0_0");
        let mesh_uid = AssetUid::deterministic("mesh", "building_lod2");

        let manifest = WorldManifest {
            world_uid,
            name: "DemoWorld".into(),
            lighting_path: LightingPath::default(),
            post_process: PostProcessSettings::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![DataLayerDef {
                id: 1,
                name: "night_props".into(),
                default_active: false,
            }],
            persistent_section: persistent_uid,
            sections: vec![SectionBoxDesc {
                section_id: SectionId(1),
                label: "bucket_256m_(0,0,0)".into(),
                bucket_range: 256.0,
                cell_coord: [0, 0, 0],
                aabb_min: [0.0, 0.0, 0.0],
                aabb_max: [20.0, 15.0, 20.0],
                load_range: 232.0,
                unload_range: 264.0,
                always_loaded: true,
                is_manual: true,
                data_layers: vec![1],
                section_uid: sec_uid,
                entity_count: 1,
                estimated_gpu_bytes: 512_000,
            }],
            groups: vec![
                GroupDesc {
                    group_id: 20,
                    center: [10.0, 7.5, 10.0],
                    radius: 30.0,
                    metric: LodMetric::Distance,
                    enter_threshold: 500.0,
                    exit_threshold: 550.0,
                    total_children: 1,
                    proxy_section: Some(SectionId(1)),
                    data_layers: vec![],
                    parent_group_id: None,
                },
                GroupDesc {
                    group_id: 10,
                    center: [10.0, 7.5, 10.0],
                    radius: 15.0,
                    metric: LodMetric::Distance,
                    enter_threshold: 200.0,
                    exit_threshold: 220.0,
                    total_children: 2,
                    proxy_section: Some(SectionId(1)),
                    data_layers: vec![],
                    parent_group_id: Some(20),
                },
            ],
        };

        let raw_manifest = manifest.encode().unwrap();
        assert_eq!(&raw_manifest[..8], WORLD_MANIFEST_MAGIC);
        assert_eq!(WorldManifest::decode(&raw_manifest).unwrap(), manifest);
        assert!(WorldManifest::decode(&raw_manifest[..raw_manifest.len() - 1]).is_err());

        let zstd_manifest = wrap_flxz_raw_zstd(&raw_manifest);
        assert_eq!(
            CookedAsset::detect_kind(&zstd_manifest).unwrap(),
            ResourceKind::WorldManifest
        );
        let decoded_wm = CookedAsset::decode_auto(&zstd_manifest).unwrap();
        assert_eq!(decoded_wm.kind(), ResourceKind::WorldManifest);
        assert_eq!(decoded_wm.dependencies().len(), 2);

        let section = SectionAsset {
            section_id: SectionId(1),
            name: "bucket_256m_(0,0,0)".into(),
            local_offset: Transform::default(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Building".into(),
                    transform: Transform::default(),
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        lod_meshes: vec![],
                        material_overrides: vec![],
                        mesh: mesh_uid,
                        materials: vec![None],
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: 1,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(0),
            ],
            asset_summary: vec![SectionAssetSummary {
                uid: mesh_uid,
                kind: ResourceKind::Mesh,
                estimated_bytes: 512_000,
            }],
        };
        let raw_sec = section.encode().unwrap();
        assert_eq!(&raw_sec[..8], SECTION_ASSET_MAGIC);
        assert_eq!(SectionAsset::decode(&raw_sec).unwrap(), section);
        assert!(SectionAsset::decode(&raw_sec[..raw_sec.len() - 1]).is_err());
        assert!(section.startup_dependencies().is_empty());
        assert_eq!(section.dependencies(), vec![mesh_uid]);

        let zstd_sec = wrap_flxz_raw_zstd(&raw_sec);
        assert_eq!(
            CookedAsset::detect_kind(&zstd_sec).unwrap(),
            ResourceKind::Section
        );
        let decoded_sec = CookedAsset::decode_auto(&zstd_sec).unwrap();
        assert_eq!(decoded_sec.kind(), ResourceKind::Section);

        let legacy_scene = SceneAsset::default();
        let legacy_bytes = legacy_scene.encode().unwrap();
        assert_eq!(
            CookedAsset::detect_kind(&legacy_bytes).unwrap(),
            ResourceKind::Scene
        );
    }

    #[test]
    fn validation_rejects_unsorted_buckets_inverted_thresholds_and_missing_parent_group() {
        let mut settings = WorldPartitionSettings::default();
        settings.buckets.swap(0, 1);
        assert!(settings.validate().is_err());

        let bad_distance_group = GroupDesc {
            group_id: 1,
            center: [0.0; 3],
            radius: 10.0,
            metric: LodMetric::Distance,
            enter_threshold: 220.0,
            exit_threshold: 200.0,
            total_children: 1,
            proxy_section: None,
            data_layers: vec![],
            parent_group_id: None,
        };
        assert!(bad_distance_group.validate().is_err());

        let bad_screen_group = GroupDesc {
            group_id: 2,
            center: [0.0; 3],
            radius: 10.0,
            metric: LodMetric::ScreenSize,
            enter_threshold: 0.08,
            exit_threshold: 0.12,
            total_children: 1,
            proxy_section: None,
            data_layers: vec![],
            parent_group_id: None,
        };
        assert!(bad_screen_group.validate().is_err());

        let orphan_parent = WorldManifest {
            world_uid: AssetUid::deterministic("world", "bad"),
            name: "Bad".into(),
            lighting_path: LightingPath::default(),
            post_process: PostProcessSettings::default(),
            spatial_axes: SpatialAxes::Xz,
            buckets: StreamingBucketConfig::default_buckets(),
            data_layers: vec![],
            persistent_section: AssetUid::deterministic("section", "p"),
            sections: vec![],
            groups: vec![GroupDesc {
                group_id: 1,
                center: [0.0; 3],
                radius: 5.0,
                metric: LodMetric::Distance,
                enter_threshold: 50.0,
                exit_threshold: 60.0,
                total_children: 1,
                proxy_section: None,
                data_layers: vec![],
                parent_group_id: Some(999),
            }],
        };
        assert!(orphan_parent.validate().is_err());
    }
}
