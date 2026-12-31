//! Animation catalog and on-demand TRS decoding use the same channel and path rules.
use super::{
    ImportedGltfNode, accessor_slice, read_f32_accessor, read_vec3_accessor, read_vec4_accessor,
    sanitize_sub_name,
};
use crate::meta::AnimationInfo;
use falx_runtime::{
    fileloader::cooked::{AnimationClipAsset, TrackProperty, TransformTrack},
    foundation::{
        Error, Result,
        binary::{Sha256, hex_encode},
        ensure,
    },
    rig::Interpolation,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

fn motions(json: &Value) -> impl Iterator<Item = (usize, &Value)> {
    json["animations"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, a)| {
            a["channels"].as_array().into_iter().flatten().any(|c| {
                matches!(
                    c["target"]["path"].as_str(),
                    Some("translation" | "rotation" | "scale" | "weights")
                )
            })
        })
}

fn node_morph_target_names(json: &Value, node_index: usize) -> Vec<String> {
    let Some(mesh_idx) = json["nodes"]
        .get(node_index)
        .and_then(|n| n["mesh"].as_u64())
        .and_then(|n| usize::try_from(n).ok())
    else {
        return Vec::new();
    };
    let Some(mesh_json) = json["meshes"].get(mesh_idx) else {
        return Vec::new();
    };
    let target_count = mesh_json["primitives"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["targets"].as_array().map(Vec::len))
        .max()
        .unwrap_or(0);
    if target_count == 0 {
        return Vec::new();
    }
    let raw_names = mesh_json["extras"]["targetNames"].as_array();
    (0..target_count)
        .map(|ti| {
            raw_names
                .and_then(|arr| arr.get(ti))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("target_{ti}"))
        })
        .collect()
}

fn clip_name(i: usize, a: &Value) -> String {
    let fallback = format!("anim_{i}");
    sanitize_sub_name(a["name"].as_str().unwrap_or(&fallback), &fallback)
}

struct Targets<'a> {
    nodes: &'a [ImportedGltfNode],
    by_name: BTreeMap<&'a str, Vec<usize>>,
    resolved: BTreeMap<usize, String>,
}

impl<'a> Targets<'a> {
    fn new(nodes: &'a [ImportedGltfNode]) -> Self {
        let mut by_name = BTreeMap::<&str, Vec<usize>>::new();
        for (i, n) in nodes.iter().enumerate() {
            by_name.entry(&n.name).or_default().push(i);
        }
        Self {
            nodes,
            by_name,
            resolved: BTreeMap::new(),
        }
    }

    fn path(&self, i: usize) -> Result<String> {
        let mut parts = Vec::new();
        let mut current = Some(i);
        while let Some(id) = current {
            ensure(
                parts.len() < self.nodes.len(),
                "cyclic animation node hierarchy",
            )?;
            let node = &self.nodes[id];
            if node.name.contains('/') {
                return Err(Error(format!(
                    "node {id}: '/' in animation target {:?}",
                    node.name
                )));
            }
            parts.push(node.name.as_str());
            current = node.parent;
        }
        parts.reverse();
        let path = parts.join("/");
        ensure(
            path.len() <= 512,
            "animation target path exceeds cooked limit of 512 bytes",
        )?;
        Ok(path)
    }

    fn resolve(&mut self, i: usize) -> Result<String> {
        if let Some(path) = self.resolved.get(&i) {
            return Ok(path.clone());
        }
        let node = self
            .nodes
            .get(i)
            .ok_or_else(|| Error(format!("invalid animation node {i}")))?;
        let path = self.path(i)?;
        for &other in &self.by_name[node.name.as_str()] {
            // A root and its child can share a label. The indexed model preview
            // can still address each one, and their complete paths differ.
            if other != i && self.path(other)? == path {
                return Err(Error(format!(
                    "ambiguous animation target {path:?}: nodes {i} and {other}"
                )));
            }
        }
        self.resolved.insert(i, path.clone());
        Ok(path)
    }
}

struct Channel {
    node: u32,
    path: String,
    property: TrackProperty,
    interpolation: Interpolation,
    input: usize,
    output: usize,
    morph_names: Vec<String>,
}

fn channels(
    json: &Value,
    anim: &Value,
    targets: &mut Targets<'_>,
    accessors: &[Value],
) -> Result<Vec<Channel>> {
    let index = |v: &Value| {
        v.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error("invalid animation channel index".into()))
    };
    let mut seen = BTreeSet::new();
    let mut tracks = Vec::new();
    for ch in anim["channels"].as_array().into_iter().flatten() {
        let property = match ch["target"]["path"].as_str() {
            Some("translation") => TrackProperty::Translation,
            Some("scale") => TrackProperty::Scale,
            Some("rotation") => TrackProperty::RotationQuat,
            Some("weights") => TrackProperty::MorphWeight,
            Some(_) => continue,
            None => return Err(Error("missing animation target path".into())),
        };
        let node = index(&ch["target"]["node"])?;
        let path = targets.resolve(node)?;
        if !seen.insert((node, property as u8)) {
            return Err(Error(format!("duplicate {property:?} channel on {path}")));
        }
        let sampler = &anim["samplers"][index(&ch["sampler"])?];
        let interpolation = match sampler["interpolation"].as_str().unwrap_or("LINEAR") {
            "LINEAR" => Interpolation::Linear,
            "STEP" => Interpolation::Step,
            "CUBICSPLINE" => Interpolation::Cubic,
            other => return Err(Error(format!("{path}: invalid interpolation {other:?}"))),
        };
        let input = index(&sampler["input"])?;
        let output = index(&sampler["output"])?;
        let count = accessors
            .get(input)
            .and_then(|a| a["count"].as_u64())
            .unwrap_or(0);
        let keys = if interpolation == Interpolation::Cubic {
            3
        } else {
            1
        };
        let morph_names = if property == TrackProperty::MorphWeight {
            let mut names = node_morph_target_names(json, node);
            let out_count = accessors
                .get(output)
                .and_then(|a| a["count"].as_u64())
                .unwrap_or(0);
            let denom = count.saturating_mul(keys);
            if names.is_empty() && denom > 0 && out_count.is_multiple_of(denom) {
                let inferred = (out_count / denom) as usize;
                names = (0..inferred).map(|ti| format!("target_{ti}")).collect();
            }
            ensure(
                !names.is_empty()
                    && (1..=100_000).contains(&count)
                    && accessors[input]["type"] == "SCALAR"
                    && accessors.get(output).is_some_and(|a| {
                        a["type"] == "SCALAR"
                            && a["count"].as_u64() == Some(denom * names.len() as u64)
                    }),
                &format!("{path}: invalid morph weights animation accessor or target count"),
            )?;
            names
        } else {
            let kind = if property == TrackProperty::RotationQuat {
                "VEC4"
            } else {
                "VEC3"
            };
            ensure(
                (1..=100_000).contains(&count)
                    && accessors[input]["type"] == "SCALAR"
                    && accessors.get(output).is_some_and(|a| {
                        a["type"] == kind && a["count"].as_u64() == Some(count * keys)
                    }),
                &format!("{path}: invalid animation accessor type or key count"),
            )?;
            Vec::new()
        };
        tracks.push(Channel {
            node: node as u32,
            path,
            property,
            interpolation,
            input,
            output,
            morph_names,
        });
    }
    Ok(tracks)
}

/// Hash only the bytes belonging to the accessor. Repacking buffer views or reordering
/// channels must leave a clip recognizable. No key arrays are decoded by the catalog.
fn hash_accessor(
    hash: &mut Sha256,
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    id: usize,
    width: usize,
) -> Result<f32> {
    let (data, count, stride, component) = accessor_slice(buffers, views, accessors, id)?;
    let stride = if stride == 0 { width } else { stride };
    ensure(
        component == 5126 && stride >= width,
        "invalid animation float accessor",
    )?;
    let end = count
        .checked_sub(1)
        .and_then(|n| n.checked_mul(stride))
        .and_then(|n| n.checked_add(width))
        .filter(|&n| n <= data.len())
        .ok_or_else(|| Error(format!("truncated animation accessor {id}")))?;
    hash.update(&(count as u64).to_le_bytes());
    if stride == width {
        hash.update(&data[..end]);
    } else {
        for item in data[..end].chunks(stride) {
            hash.update(&item[..width]);
        }
    }
    Ok(f32::from_le_bytes(data[end - 4..end].try_into().unwrap()))
}

pub(super) fn catalog(
    json: &Value,
    nodes: &[ImportedGltfNode],
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
) -> Result<(Vec<String>, Vec<AnimationInfo>)> {
    let mut targets = Targets::new(nodes);
    let mut names = Vec::new();
    let mut entries = Vec::new();
    for (i, a) in motions(json) {
        let name = clip_name(i, a);
        let source_name = a["name"].as_str().filter(|s| !s.trim().is_empty());
        let mut info = AnimationInfo {
            name: source_name.unwrap_or(&name).to_owned(),
            unnamed: source_name.is_none(),
            track_hash: None,
            duration: 0.,
            tracks: 0,
            keyframes: 0,
        };
        // Keep the rest of a model inspectable if one embedded clip points
        // outside its node table. Do not assign it a content identity. Opening
        // or cooking that clip still runs the strict channel validation below.
        let embedded = json["meshes"].as_array().is_some_and(|m| !m.is_empty());
        if embedded
            && a["channels"].as_array().into_iter().flatten().any(|ch| {
                ch["target"]["node"]
                    .as_u64()
                    .is_some_and(|n| n >= nodes.len() as u64)
            })
        {
            entries.push(info);
            names.push(name);
            continue;
        }
        let mut hashes = Vec::new();
        for ch in channels(json, a, &mut targets, accessors)
            .map_err(|e| Error(format!("animation {}: {e}", info.name)))?
        {
            let mut hash = Sha256::new();
            hash.update(ch.path.as_bytes());
            hash.update(&[ch.property as u8, ch.interpolation as u8]);
            let last = hash_accessor(&mut hash, buffers, views, accessors, ch.input, 4)?;
            let width = match ch.property {
                TrackProperty::RotationQuat => 16,
                TrackProperty::MorphWeight => 4,
                _ => 12,
            };
            hash_accessor(&mut hash, buffers, views, accessors, ch.output, width)?;
            hashes.push(hash.finalize());
            let key_count = accessors[ch.input]["count"].as_u64().unwrap() as usize;
            if ch.property == TrackProperty::MorphWeight {
                let n = ch.morph_names.len().max(1);
                info.tracks += n;
                info.keyframes += key_count * n;
            } else {
                info.tracks += 1;
                info.keyframes += key_count;
            }
            info.duration = info.duration.max(last);
        }
        hashes.sort_unstable();
        let mut hash = Sha256::new();
        for channel in hashes {
            hash.update(&channel);
        }
        info.track_hash = Some(hex_encode(&hash.finalize()[..16]));
        entries.push(info);
        names.push(name);
    }
    Ok((names, entries))
}

pub(super) fn clip(
    json: &Value,
    nodes: &[ImportedGltfNode],
    buffers: &[Vec<u8>],
    views: &[Value],
    accessors: &[Value],
    index: usize,
    scale: f32,
) -> Result<AnimationClipAsset> {
    let (i, anim) = motions(json)
        .nth(index)
        .ok_or_else(|| Error("missing animation".into()))?;
    let mut clip = AnimationClipAsset {
        name: clip_name(i, anim),
        duration: 0.,
        looping: true,
        tracks: Vec::new(),
        compressed: None,
    };
    for ch in channels(json, anim, &mut Targets::new(nodes), accessors)? {
        #[cfg(test)]
        super::CURVES.with(|v| v.set(v.get() + 1));
        let times = read_f32_accessor(buffers, views, accessors, ch.input)?;
        clip.duration = clip.duration.max(*times.last().unwrap());
        if ch.property == TrackProperty::MorphWeight {
            let flat = read_f32_accessor(buffers, views, accessors, ch.output)?;
            let target_count = ch.morph_names.len();
            let stride = if ch.interpolation == Interpolation::Cubic {
                3
            } else {
                1
            };
            let kcount = times.len();
            ensure(
                flat.len() == kcount * stride * target_count,
                "morph weights output length mismatch",
            )?;
            for (ti, target_name) in ch.morph_names.into_iter().enumerate() {
                let mut values = Vec::with_capacity(kcount * stride);
                for k in 0..kcount {
                    for s in 0..stride {
                        let w = flat[(k * stride + s) * target_count + ti];
                        values.push([w, 0.0, 0.0, 0.0]);
                    }
                }
                clip.tracks.push(TransformTrack {
                    node_index: None,
                    interpolation: ch.interpolation,
                    target_node: target_name,
                    property: TrackProperty::MorphWeight,
                    times: times.clone(),
                    values,
                });
            }
            continue;
        }
        let values = if ch.property == TrackProperty::RotationQuat {
            read_vec4_accessor(buffers, views, accessors, ch.output)?
        } else {
            let factor = if ch.property == TrackProperty::Translation {
                scale
            } else {
                1.
            };
            read_vec3_accessor(buffers, views, accessors, ch.output)?
                .into_iter()
                .map(|v| [v[0] * factor, v[1] * factor, v[2] * factor, 0.])
                .collect()
        };
        clip.tracks.push(TransformTrack {
            node_index: Some(ch.node),
            interpolation: ch.interpolation,
            target_node: ch.path,
            property: ch.property,
            times,
            values,
        });
    }
    clip.validate()?;
    Ok(clip)
}

#[test]
fn model_catalog_preserves_an_indexed_root_and_defers_a_broken_sibling_clip() {
    let mut doc = serde_json::json!({
        "meshes":[{}],
        "nodes":[{"name":"joint","children":[1]},{"name":"joint"}],
        "animations":[{"name":"bad","channels":[{"target":{"node":99,"path":"translation"}}]}]
    });
    let nodes = super::read_nodes(&doc, 1.).unwrap();
    let mut paths = Targets::new(&nodes);
    assert_eq!(paths.resolve(0).unwrap(), "joint");
    assert_eq!(paths.resolve(1).unwrap(), "joint/joint");
    let (_, clips) = catalog(&doc, &nodes, &[], &[], &[]).unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0].track_hash, None);
    assert!(clip(&doc, &nodes, &[], &[], &[], 0, 1.).is_err());
    doc["meshes"] = serde_json::json!([]);
    assert!(catalog(&doc, &nodes, &[], &[], &[]).is_err());
}
