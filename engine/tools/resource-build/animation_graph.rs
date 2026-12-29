//! Native animation graph source, dependency validation and Cook.
use crate::{
    registry::{AssetRecord, AssetRegistry, scan_store_with_options, source_to_package_path},
    store::WorkspaceStore,
};
use falx_runtime::{
    animation::{GraphSource, Player, Program},
    fileloader::{
        cooked::{ANIMATION_GRAPH_PLAN_VERSION, CookedAsset},
        uid::{AssetUid, ResourceKind},
    },
    foundation::{
        Error, Result,
        binary::{Sha256, hex_encode},
        ensure,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) const EXT: &str = ".animgraph.json";

fn parse(path: &str, bytes: &[u8]) -> Result<GraphSource> {
    let source: GraphSource = serde_json::from_slice(bytes)
        .map_err(|e| Error(format!("{path}: invalid animation graph: {e}")))?;
    ensure(!source.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
    Ok(source)
}

pub(crate) fn register(
    registry: &mut AssetRegistry,
    path: &str,
    bytes: &[u8],
    source_hash: String,
) -> Result<()> {
    let uid = parse(path, bytes)?.uid;
    ensure(
        registry.get(uid).is_none(),
        &format!("{path}: duplicate graph UID {uid}"),
    )?;
    registry.insert(AssetRecord {
        uid,
        package_path: source_to_package_path(path, EXT)?,
        kind: ResourceKind::AnimationGraph,
        source_file: path.into(),
        meta_file: None,
        sub_name: None,
        sub_index: None,
        source_hash,
        is_builtin: false,
    })
}

pub(crate) fn references(path: &str, bytes: &[u8], uid: AssetUid) -> bool {
    parse(path, bytes).is_ok_and(|s| s.skeleton == uid || s.clips.iter().any(|c| c.asset == uid))
}

// Single-record callers such as the project server have no in-memory registry
// parameter. Prefer the scan index and allow an uncached read-only workspace.
pub(crate) fn store_registry(store: &dyn WorkspaceStore) -> Result<AssetRegistry> {
    if let Ok(data) = store.read_file(".falx/registry.json")
        && let Ok(index) = AssetRegistry::from_json_bytes(&data)
    {
        return Ok(index);
    }
    Ok(scan_store_with_options(store, false, false)?.0)
}

fn checked_source(
    registry: &AssetRegistry,
    record: &AssetRecord,
    bytes: &[u8],
) -> Result<GraphSource> {
    let path = &record.source_file;
    let source = parse(path, bytes)?;
    ensure(
        source.uid == record.uid,
        &format!("{path}: graph UID changed, rescan the project"),
    )?;
    let skeleton = source.skeleton;
    if !registry.get(skeleton).is_some_and(|r| {
        r.kind == ResourceKind::Mesh
            && !r.is_builtin
            && r.sub_name.as_deref().is_some_and(|name| !name.is_empty())
    }) {
        return Err(Error(format!(
            "{path}: expected a Mesh geometry sub-asset for skeleton {skeleton}"
        )));
    }
    for clip in &source.clips {
        if !registry
            .get(clip.asset)
            .is_some_and(|r| r.kind == ResourceKind::AnimationClip)
        {
            return Err(Error(format!(
                "{path}: clip {:?} requires AnimationClip asset {}",
                clip.name, clip.asset
            )));
        }
    }
    Ok(source)
}

/// A graph's JSON can remain unchanged when a referenced clip shrinks or
/// the skeleton changes. Include import revisions in both cookers' cache keys.
pub(crate) fn rule_hash(
    registry: &AssetRegistry,
    record: &AssetRecord,
    bytes: &[u8],
    meta_hash: impl Fn(&str) -> Result<String>,
) -> Result<String> {
    let source = checked_source(registry, record, bytes)?;
    let mut hash = Sha256::new();
    hash.update(bytes);
    let mut sidecars = BTreeSet::new();
    let ids: BTreeSet<_> = std::iter::once(source.skeleton)
        .chain(source.clips.iter().map(|c| c.asset))
        .collect();
    for uid in ids {
        let dep = &registry.records[&uid];
        hash.update(uid.as_bytes());
        hash.update(dep.source_hash.as_bytes());
        hash.update(&dep.sub_index.unwrap_or(u32::MAX).to_le_bytes());
        if let Some(path) = dep.meta_file.as_deref()
            && sidecars.insert(path)
        {
            hash.update(meta_hash(path)?.as_bytes());
        }
    }
    Ok(format!(
        "animgraph{ANIMATION_GRAPH_PLAN_VERSION}:{}",
        hex_encode(&hash.finalize()[..16])
    ))
}

pub(crate) fn cook(
    registry: &AssetRegistry,
    record: &AssetRecord,
    bytes: &[u8],
    mut load: impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<CookedAsset> {
    // Reject wrong kinds before recursively loading any resource, including self-references.
    let source = checked_source(registry, record, bytes)?;
    let path = &record.source_file;
    let program = Arc::new(Program::compile(source).map_err(|e| Error(format!("{path}: {e}")))?);
    let skeleton = program.source.skeleton;
    let CookedAsset::Mesh(mesh) =
        load(skeleton).map_err(|e| Error(format!("{path}: skeleton {skeleton}: {e}")))?
    else {
        return Err(Error(format!("{path}: expected mesh {skeleton}")));
    };
    let binding = mesh
        .binding
        .ok_or_else(|| Error(format!("{path}: mesh {skeleton} has no Rig")))?;
    if let Some(reason) = &binding.rig.diagnostic {
        return Err(Error(format!("{path}: invalid Rig {skeleton}: {reason}")));
    }
    let mut loaded = BTreeMap::new();
    let mut clips = Vec::with_capacity(program.source.clips.len());
    for clip in &program.source.clips {
        let uid = clip.asset;
        if let std::collections::btree_map::Entry::Vacant(slot) = loaded.entry(uid) {
            let CookedAsset::AnimationClip(asset) =
                load(uid).map_err(|e| Error(format!("{path}: clip {} ({uid}): {e}", clip.name)))?
            else {
                return Err(Error(format!("{path}: expected animation clip {uid}")));
            };
            slot.insert(Arc::new(asset));
        }
        clips.push(Arc::clone(&loaded[&uid]));
    }
    // Use playback's own clip, mask, socket and IK binding checks before
    // publishing a cache entry or packaging the plan.
    let player = Player::new(Arc::clone(&program), &binding.rig, clips)
        .map_err(|e| Error(format!("{path}: {e}")))?;
    // The player binds only the masks selected by slots. Also validate unassigned
    // authored masks here so a stale bone cannot hide until a later edit.
    for mask in &program.source.masks {
        if !program
            .source
            .slots
            .iter()
            .any(|s| s.mask.as_ref() == Some(&mask.name))
        {
            player
                .skeleton()
                .mask(mask)
                .map_err(|e| Error(format!("{path}: mask {}: {e}", mask.name)))?;
        }
    }
    drop(player);
    Ok(CookedAsset::AnimationGraph(Arc::unwrap_or_clone(program)))
}
