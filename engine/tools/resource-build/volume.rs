//! Authoring and validation shared by editor, lazy Cook and release builds.
use crate::registry::{AssetRecord, AssetRegistry, source_to_package_path};
pub use falx_runtime::fileloader::volume::{VolumeAsset, VolumeRegistry, VolumeSource};
use falx_runtime::{
    fileloader::{
        cooked::CookedAsset,
        uid::{AssetUid, ResourceKind},
    },
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
    volume::CompiledTable,
};
use std::collections::BTreeMap;

mod scene;
pub use scene::*;
mod gameplay;
pub use gameplay::GameplayProfiles;
mod references;
pub use references::*;

pub const TYPE_EXT: &str = ".volume-type.toml";
pub const PROFILE_EXT: &str = ".volume.toml";

pub fn kind(lower_path: &str) -> Option<ResourceKind> {
    if lower_path.ends_with(TYPE_EXT) {
        Some(ResourceKind::VolumeType)
    } else if lower_path.ends_with(PROFILE_EXT) {
        Some(ResourceKind::VolumeProfile)
    } else {
        None
    }
}

/// Preserve editing order, explicit defaults and disabled inputs. Cross-file
/// validation is performed by compile_sources against the caller's snapshot.
pub fn parse_source(path: &str, bytes: &[u8]) -> Result<VolumeSource> {
    let source = match kind(&path.to_ascii_lowercase()) {
        Some(ResourceKind::VolumeType) => toml::from_slice(bytes).map(VolumeSource::Definition),
        Some(ResourceKind::VolumeProfile) => toml::from_slice(bytes).map(VolumeSource::Profile),
        _ => {
            return Err(Error(format!(
                "{path}: expected {TYPE_EXT} or {PROFILE_EXT}"
            )));
        }
    }
    .map_err(|e| Error(format!("{path}: {e}")))?;
    source.uid().map_err(|e| Error(format!("{path}: {e}")))?;
    Ok(source)
}

pub fn to_toml_bytes(source: &VolumeSource) -> Result<Vec<u8>> {
    source.uid()?;
    match source {
        VolumeSource::Definition(d) => crate::compact_toml::to_compact_toml_bytes_raw(d),
        VolumeSource::Profile(p) => crate::compact_toml::to_compact_toml_bytes_raw(p),
    }
}

pub(crate) fn register(
    registry: &mut AssetRegistry,
    path: &str,
    bytes: &[u8],
    source_hash: String,
) -> Result<()> {
    let source = parse_source(path, bytes)?;
    let ext = if source.kind() == ResourceKind::VolumeType {
        TYPE_EXT
    } else {
        PROFILE_EXT
    };
    registry.insert(AssetRecord {
        uid: source.uid()?,
        package_path: source_to_package_path(path, &path[path.len() - ext.len()..])?,
        kind: source.kind(),
        source_file: path.into(),
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash,
        is_builtin: false,
    })
}

pub(crate) fn references(path: &str, bytes: &[u8], uid: AssetUid) -> bool {
    parse_source(path, bytes).is_ok_and(|s| s.references(&VolumeRegistry::default()).contains(&uid))
}

pub struct CompiledVolumes {
    pub table: CompiledTable,
    /// Direct typed dependencies are retained on each asset, including the
    /// edges from a dynamic definition to its default resources.
    pub assets: BTreeMap<AssetUid, VolumeAsset>,
}

/// Hosts may supply just their Gameplay descriptions, or a complete set
/// including the engine definitions. A divergent duplicate must still fail
/// the same layout checks as it would when mounted.
pub fn native_registry(registry: &AssetRegistry) -> VolumeRegistry {
    let mut native = VolumeRegistry::builtins();
    let builtins = native.definitions.len();
    for definition in &registry.volume.definitions {
        if !native.definitions[..builtins].contains(definition) {
            native.definitions.push(definition.clone());
        }
    }
    for group in &registry.volume.groups {
        if !native.groups.contains(group) {
            native.groups.push(group.clone());
        }
    }
    native
}

/// Load only requested sources and their Volume dependencies. Non-Volume
/// resources are checked by index and traversed by the existing package walker.
pub fn compile_sources(
    registry: &AssetRegistry,
    roots: &[AssetUid],
    read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<CompiledVolumes> {
    let native = native_registry(registry);
    let assets = collect_sources(registry, &native, roots, read)?;
    let table = native.compile(assets.values().map(|a| &a.source))?;
    Ok(CompiledVolumes { table, assets })
}

fn collect_sources(
    registry: &AssetRegistry,
    native: &VolumeRegistry,
    roots: &[AssetUid],
    mut read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<BTreeMap<AssetUid, VolumeAsset>> {
    let mut assets = BTreeMap::new();
    let mut queue = roots.to_vec();
    while let Some(uid) = queue.pop() {
        if assets.contains_key(&uid) {
            continue;
        }
        let record = registry
            .get(uid)
            .ok_or_else(|| Error(format!("unregistered volume UID {uid}")))?;
        let path = &record.source_file;
        let bytes = read(path).map_err(|e| Error(format!("volume {uid} at {path}: {e}")))?;
        let source = parse_source(path, &bytes).map_err(|e| Error(format!("volume {uid}: {e}")))?;
        ensure(
            source.uid()? == uid && source.kind() == record.kind,
            &format!(
                "{path}: expected {:?} {uid}, got {:?} {}, rescan project",
                record.kind,
                source.kind(),
                source.uid()?
            ),
        )?;
        let dependencies = source
            .resolve_dependencies(native, |id| registry.get(id).map(|r| r.kind))
            .map_err(|e| Error(format!("{path}: {e}")))?;
        queue.extend(
            dependencies
                .iter()
                .filter_map(|(&id, kind)| kind.is_volume().then_some(id)),
        );
        let asset = VolumeAsset {
            source,
            dependencies,
        };
        asset.validate()?;
        assets.insert(uid, asset);
    }
    Ok(assets)
}

/// A definition edit must invalidate every referring profile even without a
/// rescan or a revision bump. Do not compile tracks on a lazy cache hit.
pub fn rule_hash(
    registry: &AssetRegistry,
    record: &AssetRecord,
    read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<String> {
    let native = native_registry(registry);
    let assets = collect_sources(registry, &native, &[record.uid], read)?;
    let bytes = serde_json::to_vec(&(&native, assets)).map_err(|e| Error(e.to_string()))?;
    Ok(format!("volume1:{}", hex_encode(&sha256(&bytes)[..16])))
}

pub fn cook(
    registry: &AssetRegistry,
    record: &AssetRecord,
    read: impl FnMut(&str) -> Result<Vec<u8>>,
) -> Result<CookedAsset> {
    let mut result = compile_sources(registry, &[record.uid], read)?;
    Ok(CookedAsset::Volume(
        result.assets.remove(&record.uid).unwrap(),
    ))
}

#[cfg(test)]
mod tests;
