//! Clip identity is independent of both the glTF ordinal and the display/package slug.
use super::{
    AssetMeta, AssetRecord, AssetRegistry, AssetUid, PackagePath, ResourceKind, SubAssetMeta,
};
use crate::{
    import_gltf::ImportedGltf,
    meta::{AnimationInfo, ModelMeta},
};
use falx_runtime::foundation::{
    Error, Result,
    binary::{hex_encode, sha256},
    ensure,
};
use std::collections::{BTreeMap, BTreeSet};

/// A glTF's binary key buffers can change independently of the JSON document.
pub(super) fn source_hash(
    path: &str,
    mut hash: String,
    bytes: &[u8],
    lookup: impl Fn(&str) -> Result<String>,
) -> Result<String> {
    let json: serde_json::Value = serde_json::from_slice(bytes)
        .map_err(|e| Error(format!("{path}: invalid glTF JSON: {e}")))?;
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    for uri in json["buffers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["uri"].as_str())
        .filter(|u| !u.starts_with("data:"))
    {
        let buffer = lookup(&format!("{parent}/{uri}"))?;
        hash = hex_encode(&sha256(format!("{hash}:{buffer}").as_bytes())[..16]);
    }
    Ok(hash)
}

fn authored_name(info: &AnimationInfo) -> Option<&str> {
    (!info.unnamed).then_some(info.name.as_str())
}

fn named_track(info: &AnimationInfo) -> Option<(Option<&str>, &str)> {
    Some((authored_name(info), info.track_hash.as_deref()?))
}

/// Match unique keys on both sides, excluding all identities already paired in an earlier pass.
fn pair_unique<K: Ord>(
    old_keys: impl Iterator<Item = Option<K>>,
    new_keys: impl Iterator<Item = Option<K>>,
    pairs: &mut [Option<usize>],
) {
    let used: BTreeSet<_> = pairs.iter().flatten().copied().collect();
    let mut old = BTreeMap::new();
    let mut new = BTreeMap::new();
    for (i, key) in old_keys.enumerate() {
        if let Some(key) = key
            && !used.contains(&i)
        {
            old.entry(key).and_modify(|v| *v = None).or_insert(Some(i));
        }
    }
    for (i, key) in new_keys.enumerate() {
        if let Some(key) = key
            && pairs[i].is_none()
        {
            new.entry(key).and_modify(|v| *v = None).or_insert(Some(i));
        }
    }
    for (key, i) in new {
        if let (Some(i), Some(&Some(j))) = (i, old.get(&key)) {
            pairs[i] = Some(j);
        }
    }
}

pub(super) fn reconcile(
    uid: AssetUid,
    model: &ModelMeta,
    imported: &ImportedGltf,
    subs: &mut [SubAssetMeta],
) -> Result<()> {
    let clips = &imported.info.animations;
    ensure(
        clips.len() == imported.animation_names.len(),
        "incomplete animation catalog",
    )?;
    let previous: Vec<_> = model
        .sub_assets
        .iter()
        .filter(|s| s.kind == ResourceKind::AnimationClip)
        .collect();
    let standalone = imported.meshes.is_empty();
    if !model.sub_assets.is_empty() && standalone != previous.iter().any(|s| s.uid == uid) {
        return Err(Error(
            "reimport would change the root UID between Mesh and AnimationClip".into(),
        ));
    }
    let mut identities = BTreeMap::new();
    for (i, clip) in clips.iter().enumerate() {
        if let Some(other) = identities.insert((authored_name(clip), &clip.track_hash), i) {
            return Err(Error(format!(
                "ambiguous animation {:?} at indices {other} and {i}: identical tracks, give each clip a unique name",
                clip.name
            )));
        }
    }
    let mut pairs = vec![None; clips.len()];
    if let Some(info) = &model.info {
        let mut indices = BTreeSet::new();
        let old = previous
            .iter()
            .map(|s| {
                info.animations
                    .get(s.source_index as usize)
                    .filter(|_| indices.insert(s.source_index))
                    .ok_or_else(|| {
                        Error(format!(
                            "invalid previous clip index {} for {}",
                            s.source_index, s.sub_name
                        ))
                    })
            })
            .collect::<Result<Vec<_>>>()?;
        // Unique names survive key edits. Resolve collisions within each name
        // before considering renames: other takes may reuse the same tracks.
        pair_unique(
            old.iter().map(|a| authored_name(a)),
            clips.iter().map(authored_name),
            &mut pairs,
        );
        pair_unique(
            old.iter().map(|a| named_track(a)),
            clips.iter().map(named_track),
            &mut pairs,
        );
        pair_unique(
            old.iter().map(|a| a.track_hash.as_deref()),
            clips.iter().map(|a| a.track_hash.as_deref()),
            &mut pairs,
        );
    } else {
        // Early sidecars have no catalog. A suffixed collision or an ordinal fallback
        // is not enough evidence to bind a legacy UID to a new clip.
        pair_unique(
            previous.iter().map(|s| Some(s.sub_name.as_str())),
            imported
                .animation_names
                .iter()
                .zip(clips)
                .map(|(name, info)| (!info.unnamed).then_some(name.as_str())),
            &mut pairs,
        );
    }
    let used: BTreeSet<_> = pairs.iter().flatten().copied().collect();
    if let Some((i, _)) = pairs.iter().enumerate().find(|(_, p)| p.is_none())
        && let Some((_, missing)) = previous.iter().enumerate().find(|(j, _)| !used.contains(j))
    {
        return Err(Error(format!(
            "ambiguous animation reimport: lost {:?} ({}), found {:?}. Rename and edit keys in separate imports",
            missing.sub_name, missing.uid, clips[i].name,
        )));
    }
    let mut assigned = BTreeSet::new();
    for sub in subs
        .iter_mut()
        .filter(|s| s.kind == ResourceKind::AnimationClip)
    {
        let i = sub.source_index as usize;
        if let Some(j) = pairs[i] {
            sub.uid = previous[j].uid;
            sub.extracted_to = previous[j].extracted_to;
        } else if standalone && previous.is_empty() && i == 0 {
            // The source itself is loadable, movable and deletable by this stable UID.
            sub.uid = uid;
        } else if previous.iter().any(|s| s.uid == sub.uid) {
            // The original occupant of this slug and ordinal moved elsewhere.
            sub.uid = AssetUid::deterministic(
                &uid.to_canonical(),
                &format!(
                    "clip:{i}:{}:{}",
                    clips[i].name,
                    clips[i].track_hash.as_deref().unwrap_or_default()
                ),
            );
        }
        ensure(
            assigned.insert(sub.uid),
            "ambiguous animation UID after reimport",
        )?;
    }
    ensure(
        !standalone || assigned.contains(&uid),
        "reimport removed the primary animation",
    )?;
    Ok(())
}

/// Models with geometry keep their existing primary mesh alias. A motion-only
/// source uses its primary clip directly, even after that clip changes ordinal.
pub(super) fn register_model(
    registry: &mut AssetRegistry,
    meta: &AssetMeta,
    pkg: PackagePath,
    source_file: String,
    meta_file: String,
    source_hash: String,
) -> Result<()> {
    let subs = meta
        .model
        .as_ref()
        .map_or(&[][..], |m| m.sub_assets.as_slice());
    let primary = subs
        .iter()
        .find(|sub| sub.kind == ResourceKind::AnimationClip && sub.uid == meta.uid);
    let root = AssetRecord {
        uid: meta.uid,
        package_path: pkg,
        kind: primary.map_or(ResourceKind::Mesh, |s| s.kind),
        source_file,
        meta_file: Some(meta_file),
        sub_name: None,
        sub_index: Some(primary.map_or(0, |s| s.source_index)),
        source_hash,
        is_builtin: false,
    };
    registry.insert(root.clone())?;
    for sub in subs {
        if primary.is_some() && sub.uid == meta.uid {
            continue;
        }
        registry.insert(AssetRecord {
            uid: sub.uid,
            package_path: root.package_path.with_sub(&sub.sub_name)?,
            kind: sub.kind,
            sub_name: Some(sub.sub_name.clone()),
            sub_index: Some(sub.source_index),
            ..root.clone()
        })?;
    }
    Ok(())
}
