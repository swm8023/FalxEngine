//! First application read after Cook. OS page cache is deliberately left alone.
use super::city::{self, metro};
use falx_runtime::fileloader::{
    cooked::CookedAsset,
    uid::{AssetUid, ResourceKind},
};
use falx_runtime::fileloader::{
    cooked::decompress_fcook_if_zstd,
    world_format::cell_codec::{MAP_VERSION, Purpose},
};
use std::time::{Duration, Instant};
use std::{fs, path::Path};

#[derive(Default)]
pub(super) struct Files {
    dir: std::path::PathBuf,
    read: Duration,
    unpack: Duration,
    decode: Duration,
    bytes: usize,
    raw: usize,
    maps: usize,
    cells: usize,
    details: usize,
}
impl Files {
    pub fn new(root: &Path) -> Self {
        Self {
            dir: root.join("build/verification/ecs-v2-h-validation/maps"),
            ..Default::default()
        }
    }
    pub fn load(&mut self, id: AssetUid, kind: ResourceKind) -> CookedAsset {
        let start = Instant::now();
        let bytes = fs::read(self.dir.join(id.to_canonical()))
            .unwrap_or_else(|e| panic!("run falx-build city_cook first: {id} {e}"));
        self.read += start.elapsed();
        let start = Instant::now();
        let raw = decompress_fcook_if_zstd(&bytes).unwrap();
        self.unpack += start.elapsed();
        self.bytes += bytes.len();
        self.raw += raw.len();
        let start = Instant::now();
        let asset = CookedAsset::decode(kind, &raw).unwrap();
        self.decode += start.elapsed();
        match &asset {
            CookedAsset::Map(m) => {
                assert_eq!(m.revision.len(), 64);
                assert_eq!(m.purpose, Purpose::Play);
                assert_eq!(m.platform, "pc");
                assert_eq!(m.manifest.groups.len(), 65);
                self.maps += 1;
            }
            CookedAsset::MapCell(c) => {
                use falx_runtime::fileloader::world_format::columns::{
                    CellColumns, scene_registry,
                };
                assert_eq!(c.uid(), id);
                let file =
                    CellColumns::decode("city", c.raw(), &scene_registry().unwrap()).unwrap();
                assert!(
                    file.batches
                        .iter()
                        .all(|b| b.columns.iter().any(|c| c.key == "falx.mesh_renderer"))
                );
                let rows = file.batches.iter().map(|b| b.ids.len()).sum::<usize>();
                if rows == metro::PER_BLOCK as usize {
                    let table = |key: &str| file.shared.iter().find(|t| t.key == key).unwrap().rows;
                    assert_eq!(table("models"), 264);
                    assert_eq!(table("rules"), 1);
                    assert_eq!(
                        file.batches
                            .iter()
                            .filter(|b| b.columns.iter().any(|c| c.key == "falx.lod"))
                            .map(|b| b.ids.len())
                            .sum::<usize>(),
                        metro::BUILDINGS as usize
                    );
                    self.details += 1;
                }
                self.cells += 1;
            }
            CookedAsset::Mesh(_) | CookedAsset::Material(_) => {}
            _ => panic!("unexpected or unversioned {kind:?}"),
        }
        if matches!(kind, ResourceKind::WorldManifest | ResourceKind::Cell) {
            assert_eq!(raw[8..12], MAP_VERSION.to_le_bytes());
        }
        asset
    }
    pub fn report(&self) {
        assert_eq!(self.maps, city::LEVELS as usize);
        assert!(self.details > 0);
        println!(
            "files maps={} cells={} details={} bytes={} raw={} read={:?} unpack={:?} decode={:?}",
            self.maps,
            self.cells,
            self.details,
            self.bytes,
            self.raw,
            self.read,
            self.unpack,
            self.decode
        );
    }
}
