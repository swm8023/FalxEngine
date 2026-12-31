//! Native animation graph source, dependency validation and Cook.
use crate::registry::{AssetRecord, AssetRegistry, source_to_package_path};
use falx_runtime::{
    animation::{GraphSource, Player, PoseNodeKind, Program, Skeleton},
    fileloader::{
        cooked::{ANIMATION_GRAPH_PLAN_VERSION, AnimationClipAsset, CookedAsset, MeshAsset},
        uid::{AssetUid, ResourceKind},
    },
    foundation::{
        Error, Result,
        binary::{Sha256, hex_encode},
        ensure,
    },
    rig::Rig,
    scene::AssetStore,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

pub(crate) const EXT: &str = ".animgraph.json";

thread_local! {
    static COOKING_GRAPHS: RefCell<Vec<(AssetUid, String)>> = const { RefCell::new(Vec::new()) };
}

struct CookGuard;

impl CookGuard {
    fn enter(uid: AssetUid, path: &str) -> Result<Self> {
        COOKING_GRAPHS.with(|cell| {
            let mut stack = cell.borrow_mut();
            if let Some(pos) = stack.iter().position(|(u, _)| *u == uid) {
                let chain = format_cycle(&stack[pos..], uid, path);
                return Err(Error(format!(
                    "{path}: cyclic SubGraph reference detected: {chain}"
                )));
            }
            stack.push((uid, path.to_owned()));
            Ok(Self)
        })
    }

    fn snapshot() -> Vec<(AssetUid, String)> {
        COOKING_GRAPHS.with(|cell| cell.borrow().clone())
    }
}

impl Drop for CookGuard {
    fn drop(&mut self) {
        COOKING_GRAPHS.with(|cell| {
            cell.borrow_mut().pop();
        });
    }
}

fn format_cycle(chain: &[(AssetUid, String)], closing_uid: AssetUid, closing_path: &str) -> String {
    chain
        .iter()
        .map(|(u, p)| format!("{p} ({u})"))
        .chain(std::iter::once(format!("{closing_path} ({closing_uid})")))
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn parse(path: &str, bytes: &[u8]) -> Result<GraphSource> {
    let source: GraphSource = serde_json::from_slice(bytes)
        .map_err(|e| Error(format!("{path}: invalid animation graph: {e}")))?;
    ensure(!source.uid.is_nil(), &format!("{path}: uid cannot be nil"))?;
    Ok(source)
}

fn sub_graph_uids(source: &GraphSource) -> impl Iterator<Item = AssetUid> + '_ {
    source
        .pose_graph
        .iter()
        .flat_map(|g| g.nodes.iter())
        .filter_map(|n| match &n.kind {
            PoseNodeKind::SubGraph { graph, .. } => Some(*graph),
            _ => None,
        })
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
    !uid.is_nil()
        && parse(path, bytes).is_ok_and(|s| {
            s.skeleton == uid
                || s.clips.iter().any(|c| c.asset == uid)
                || sub_graph_uids(&s).any(|g| g == uid)
        })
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
    if let Some(pose_graph) = &source.pose_graph {
        for node in &pose_graph.nodes {
            if let PoseNodeKind::SubGraph { graph, .. } = &node.kind {
                if graph.is_nil() {
                    return Err(Error(format!(
                        "{path}: subgraph node {:?} has nil graph UID",
                        node.id
                    )));
                }
                if *graph == source.uid {
                    return Err(Error(format!(
                        "{path}: subgraph node {:?} cannot reference itself ({graph})",
                        node.id
                    )));
                }
                if !registry
                    .get(*graph)
                    .is_some_and(|r| r.kind == ResourceKind::AnimationGraph && !r.is_builtin)
                {
                    return Err(Error(format!(
                        "{path}: subgraph node {:?} requires AnimationGraph asset {graph}",
                        node.id
                    )));
                }
            }
        }
    }
    Ok(source)
}

const _: () = assert!(ANIMATION_GRAPH_PLAN_VERSION >= 5);

fn fold_dependency_metadata(
    registry: &AssetRegistry,
    ids: &BTreeSet<AssetUid>,
    meta_hash: &impl Fn(&str) -> Result<String>,
    hash: &mut Sha256,
) -> Result<()> {
    let mut sidecars = BTreeSet::new();
    for &uid in ids {
        let dep = &registry.records[&uid];
        hash.update(uid.as_bytes());
        hash.update(dep.source_hash.as_bytes());
        hash.update(&dep.sub_index.unwrap_or(u32::MAX).to_le_bytes());
        if dep.kind == ResourceKind::AnimationGraph {
            hash.update(meta_hash(&dep.source_file)?.as_bytes());
        }
        if let Some(path) = dep.meta_file.as_deref()
            && sidecars.insert(path)
        {
            hash.update(meta_hash(path)?.as_bytes());
        }
    }
    Ok(())
}

/// A graph's JSON can remain unchanged when a referenced clip shrinks, a subgraph edits,
/// or the skeleton changes. Include import revisions and the dynamic `animgraph<V>:`
/// (`FLXAGR02` binary) plan prefix in both cookers' cache keys.
#[allow(clippy::too_many_arguments)]
fn collect_transitive_rule_deps(
    registry: &AssetRegistry,
    root_path: &str,
    record: &AssetRecord,
    bytes: &[u8],
    read_file: &mut impl FnMut(&str) -> Result<Vec<u8>>,
    stack: &mut Vec<(AssetUid, String)>,
    visited: &mut BTreeSet<AssetUid>,
    graphs: &mut BTreeMap<AssetUid, Vec<u8>>,
    dep_ids: &mut BTreeSet<AssetUid>,
) -> Result<()> {
    let source = checked_source(registry, record, bytes)?;
    dep_ids.insert(source.skeleton);
    dep_ids.extend(source.clips.iter().map(|c| c.asset));
    let children: BTreeSet<AssetUid> = sub_graph_uids(&source).collect();
    for child_uid in children {
        let child_rec = &registry.records[&child_uid];
        if let Some(pos) = stack.iter().position(|(u, _)| *u == child_uid) {
            let chain = format_cycle(&stack[pos..], child_uid, &child_rec.source_file);
            return Err(Error(format!(
                "{root_path}: cyclic SubGraph reference detected: {chain}"
            )));
        }
        if !visited.insert(child_uid) {
            continue;
        }
        let child_bytes = read_file(&child_rec.source_file).map_err(|e| {
            Error(format!(
                "{root_path}: subgraph {} ({child_uid}): {e}",
                child_rec.source_file
            ))
        })?;
        stack.push((child_uid, child_rec.source_file.clone()));
        let res = collect_transitive_rule_deps(
            registry,
            root_path,
            child_rec,
            &child_bytes,
            read_file,
            stack,
            visited,
            graphs,
            dep_ids,
        );
        stack.pop();
        res?;
        graphs.insert(child_uid, child_bytes);
    }
    Ok(())
}

/// Full transitive cache key builder walking every nested `SubGraph` (with cycle rejection)
/// and folding every child graph's bytes, skeleton, clips, and `.meta` hashes into the parent key.
pub(crate) fn rule_hash_recursive(
    registry: &AssetRegistry,
    record: &AssetRecord,
    bytes: &[u8],
    mut read_file: impl FnMut(&str) -> Result<Vec<u8>>,
    meta_hash: impl Fn(&str) -> Result<String>,
) -> Result<String> {
    let mut stack = vec![(record.uid, record.source_file.clone())];
    let mut visited = BTreeSet::from([record.uid]);
    let mut graphs = BTreeMap::new();
    let mut dep_ids = BTreeSet::new();
    collect_transitive_rule_deps(
        registry,
        &record.source_file,
        record,
        bytes,
        &mut read_file,
        &mut stack,
        &mut visited,
        &mut graphs,
        &mut dep_ids,
    )?;

    let mut hash = Sha256::new();
    hash.update(bytes);
    fold_dependency_metadata(registry, &dep_ids, &meta_hash, &mut hash)?;
    for (sub_uid, sub_bytes) in graphs {
        let dep = &registry.records[&sub_uid];
        hash.update(b"subgraph:");
        hash.update(sub_uid.as_bytes());
        hash.update(dep.source_hash.as_bytes());
        hash.update(&(sub_bytes.len() as u64).to_le_bytes());
        hash.update(&sub_bytes);
    }
    Ok(format!(
        "animgraph{ANIMATION_GRAPH_PLAN_VERSION}:{}",
        hex_encode(&hash.finalize()[..16])
    ))
}

fn check_skeleton_compatible(parent: &Skeleton, child_rig: &Rig) -> Result<()> {
    if !child_rig.skins.is_empty() {
        for skin_idx in 0..child_rig.skins.len() {
            parent.remap(child_rig, skin_idx)?;
        }
        return Ok(());
    }
    let order = child_rig.order()?;
    let mut mapped = vec![0usize; child_rig.nodes.len()];
    for i in order {
        let node = &child_rig.nodes[i];
        let mut parts = vec![node.name.as_str()];
        let mut cursor = node.parent;
        while let Some(p) = cursor {
            parts.push(child_rig.nodes[p].name.as_str());
            cursor = child_rig.nodes[p].parent;
        }
        parts.reverse();
        let full_path = parts.join("/");
        let parent_idx = parent.resolve(&full_path)?;
        let expected_parent = node.parent.map(|p| mapped[p]);
        ensure(
            parent.rig.nodes[parent_idx].parent == expected_parent,
            &format!("incompatible parent hierarchy for bone {full_path:?}"),
        )?;
        mapped[i] = parent_idx;
    }
    Ok(())
}

fn load_clips_for_program(
    path: &str,
    program: &Program,
    loaded: &mut BTreeMap<AssetUid, Arc<AnimationClipAsset>>,
    load: &mut impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<Vec<Arc<AnimationClipAsset>>> {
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
    Ok(clips)
}

fn validate_unassigned_masks(path: &str, program: &Program, skeleton: &Skeleton) -> Result<()> {
    for mask in &program.source.masks {
        if !program
            .source
            .slots
            .iter()
            .any(|s| s.mask.as_ref() == Some(&mask.name))
        {
            skeleton
                .mask(mask)
                .map_err(|e| Error(format!("{path}: mask {}: {e}", mask.name)))?;
        }
    }
    Ok(())
}

fn validate_param_maps(
    path: &str,
    node_id: &str,
    parent: &GraphSource,
    child: &GraphSource,
    maps: &[falx_runtime::animation::ParamMap],
) -> Result<()> {
    for pm in maps {
        let src = parent
            .parameters
            .iter()
            .find(|p| p.name == pm.source)
            .ok_or_else(|| {
                Error(format!(
                    "{path}: subgraph node {node_id:?} maps unknown parent parameter {:?}",
                    pm.source
                ))
            })?;
        let dst = child
            .parameters
            .iter()
            .find(|p| p.name == pm.target)
            .ok_or_else(|| {
                Error(format!(
                    "{path}: subgraph node {node_id:?} maps unknown child parameter {:?} on {}",
                    pm.target, child.uid
                ))
            })?;
        if std::mem::discriminant(&src.default) != std::mem::discriminant(&dst.default) {
            return Err(Error(format!(
                "{path}: subgraph node {node_id:?} parameter type mismatch between parent {:?} and child {:?}",
                pm.source, pm.target
            )));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn validate_subgraphs(
    registry: &AssetRegistry,
    root_path: &str,
    root_skeleton_uid: AssetUid,
    root_skeleton: &Skeleton,
    parent: &Program,
    loaded_meshes: &mut BTreeMap<AssetUid, Arc<MeshAsset>>,
    loaded_clips: &mut BTreeMap<AssetUid, Arc<AnimationClipAsset>>,
    loaded_graphs: &mut BTreeMap<AssetUid, Arc<Program>>,
    visiting: &mut Vec<(AssetUid, String)>,
    validated: &mut BTreeSet<AssetUid>,
    load: &mut impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<()> {
    let Some(pose_graph) = &parent.source.pose_graph else {
        return Ok(());
    };
    for node in &pose_graph.nodes {
        let PoseNodeKind::SubGraph {
            graph: sub_uid,
            parameters,
            ..
        } = &node.kind
        else {
            continue;
        };
        let sub_path = registry
            .get(*sub_uid)
            .map_or("<unregistered>", |r| r.source_file.as_str());
        if let Some(pos) = visiting.iter().position(|(u, _)| u == sub_uid) {
            let chain = format_cycle(&visiting[pos..], *sub_uid, sub_path);
            return Err(Error(format!(
                "{root_path}: cyclic SubGraph reference detected: {chain}"
            )));
        }
        let sub_program = if let Some(cached) = loaded_graphs.get(sub_uid) {
            Arc::clone(cached)
        } else {
            let CookedAsset::AnimationGraph(sub_prog) = load(*sub_uid)
                .map_err(|e| Error(format!("{root_path}: subgraph {sub_path} ({sub_uid}): {e}")))?
            else {
                return Err(Error(format!(
                    "{root_path}: expected animation graph {sub_uid}"
                )));
            };
            let arc = Arc::new(sub_prog);
            loaded_graphs.insert(*sub_uid, Arc::clone(&arc));
            arc
        };

        validate_param_maps(
            root_path,
            &node.id,
            &parent.source,
            &sub_program.source,
            parameters,
        )?;

        if !validated.insert(*sub_uid) {
            continue;
        }

        if sub_program.source.skeleton != root_skeleton_uid && !sub_program.source.skeleton.is_nil()
        {
            let sub_skel = sub_program.source.skeleton;
            let sub_mesh = if let Some(cached) = loaded_meshes.get(&sub_skel) {
                Arc::clone(cached)
            } else {
                let CookedAsset::Mesh(mesh) = load(sub_skel).map_err(|e| {
                    Error(format!(
                        "{root_path}: subgraph {sub_path} skeleton {sub_skel}: {e}"
                    ))
                })?
                else {
                    return Err(Error(format!(
                        "{root_path}: subgraph {sub_path}: expected mesh {sub_skel}"
                    )));
                };
                let arc = Arc::new(mesh);
                loaded_meshes.insert(sub_skel, Arc::clone(&arc));
                arc
            };
            let sub_binding = sub_mesh.binding.as_ref().ok_or_else(|| {
                Error(format!(
                    "{root_path}: subgraph {sub_path}: mesh {sub_skel} has no Rig"
                ))
            })?;
            if let Some(reason) = &sub_binding.rig.diagnostic {
                return Err(Error(format!(
                    "{root_path}: subgraph {sub_path}: invalid Rig {sub_skel}: {reason}"
                )));
            }
            check_skeleton_compatible(root_skeleton, &sub_binding.rig).map_err(|e| {
                Error(format!(
                    "{root_path}: subgraph {sub_path} ({sub_uid}) has incompatible skeleton {sub_skel}: {e}"
                ))
            })?;
        }

        let _ = load_clips_for_program(root_path, &sub_program, loaded_clips, load)?;
        validate_unassigned_masks(root_path, &sub_program, root_skeleton)?;

        visiting.push((*sub_uid, sub_path.to_owned()));
        let nested = validate_subgraphs(
            registry,
            root_path,
            root_skeleton_uid,
            root_skeleton,
            &sub_program,
            loaded_meshes,
            loaded_clips,
            loaded_graphs,
            visiting,
            validated,
            load,
        );
        visiting.pop();
        nested?;
    }
    Ok(())
}

pub(crate) fn cook(
    registry: &AssetRegistry,
    record: &AssetRecord,
    bytes: &[u8],
    mut load: impl FnMut(AssetUid) -> Result<CookedAsset>,
) -> Result<CookedAsset> {
    let path = &record.source_file;
    let _guard = CookGuard::enter(record.uid, path)?;
    // Reject wrong kinds and self-references before recursively loading any resource.
    let source = checked_source(registry, record, bytes)?;
    let program = Arc::new(Program::compile(source).map_err(|e| Error(format!("{path}: {e}")))?);
    let skeleton = program.source.skeleton;
    let CookedAsset::Mesh(mesh) =
        load(skeleton).map_err(|e| Error(format!("{path}: skeleton {skeleton}: {e}")))?
    else {
        return Err(Error(format!("{path}: expected mesh {skeleton}")));
    };
    let binding = mesh
        .binding
        .as_ref()
        .ok_or_else(|| Error(format!("{path}: mesh {skeleton} has no Rig")))?;
    if let Some(reason) = &binding.rig.diagnostic {
        return Err(Error(format!("{path}: invalid Rig {skeleton}: {reason}")));
    }
    let root_skeleton = Skeleton::new(&binding.rig).map_err(|e| Error(format!("{path}: {e}")))?;
    // The player binds only the masks selected by slots. Also validate unassigned
    // authored masks here so a stale bone cannot hide until a later edit.
    validate_unassigned_masks(path, &program, &root_skeleton)?;

    let mut loaded_meshes = BTreeMap::from([(skeleton, Arc::new(mesh))]);
    let mut loaded_clips = BTreeMap::new();
    let _ = load_clips_for_program(path, &program, &mut loaded_clips, &mut load)?;

    let mut loaded_graphs = BTreeMap::new();
    let mut visiting = CookGuard::snapshot();
    let mut validated = BTreeSet::from([record.uid]);
    validate_subgraphs(
        registry,
        path,
        skeleton,
        &root_skeleton,
        &program,
        &mut loaded_meshes,
        &mut loaded_clips,
        &mut loaded_graphs,
        &mut visiting,
        &mut validated,
        &mut load,
    )?;

    // Use playback's own full binding checks (clips, masks, sockets, IK, SubGraphs,
    // and parameter mapping types) before publishing a cache entry or packaging the plan.
    let store = AssetStore::default();
    for (uid, mesh_arc) in loaded_meshes {
        store.upsert_mesh(uid, mesh_arc);
    }
    for (uid, clip_arc) in loaded_clips {
        store.upsert_animation(uid, clip_arc);
    }
    for (uid, graph_arc) in loaded_graphs {
        store.upsert_cooked_owned(
            uid,
            CookedAsset::AnimationGraph(Arc::unwrap_or_clone(graph_arc)),
        );
    }
    let player = Player::from_store(Arc::clone(&program), &store)
        .map_err(|e| Error(format!("{path}: {e}")))?;
    drop(player);

    Ok(CookedAsset::AnimationGraph(Arc::unwrap_or_clone(program)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cook::{DiskCooker, LazyCooker},
        import_gltf::{build_sample_glb, builtin_cube_mesh},
        meta::CookPlatform,
        registry::{find_referencers, scan_workspace},
        store::MemoryWorkspaceStore,
    };
    use serde_json::json;

    fn clip_toml(uid: AssetUid, name: &str, bone: &str, end_x: f32) -> Vec<u8> {
        format!(
            "uid = \"{uid}\"\nname = \"{name}\"\nduration = 1.0\n[[tracks]]\ntarget_node = \"{bone}\"\nproperty = \"translation\"\ntimes = [0.0, 1.0]\nvalues = [[0.0, 0.0, 0.0, 0.0], [{end_x}, 0.0, 0.0, 0.0]]\n"
        )
        .into_bytes()
    }

    fn graph_json(
        uid: AssetUid,
        skeleton: AssetUid,
        clip: AssetUid,
        subgraphs: &[AssetUid],
    ) -> Vec<u8> {
        let mut nodes = vec![json!({"id": "base", "position": [0.0, 0.0], "kind": "machine"})];
        let mut prev = "base".to_owned();
        for (i, sub) in subgraphs.iter().enumerate() {
            let id = format!("sub_{i}");
            nodes.push(json!({
                "id": id,
                "position": [(i + 1) as f32 * 200.0, 0.0],
                "kind": "sub_graph",
                "graph": sub,
                "input": prev,
            }));
            prev = id;
        }
        nodes.push(json!({
            "id": "out",
            "position": [(subgraphs.len() + 1) as f32 * 200.0, 0.0],
            "kind": "output",
            "input": prev,
        }));
        serde_json::to_vec(&json!({
            "uid": uid,
            "skeleton": skeleton,
            "clips": [{"name": "Idle", "asset": clip, "end": 1.0}],
            "states": [{"name": "Idle", "pose": {"kind": "clip", "clip": "Idle"}}],
            "initial": "Idle",
            "pose_graph": {"nodes": nodes},
        }))
        .unwrap()
    }

    fn workspace_with_subgraphs() -> (
        BTreeMap<String, Vec<u8>>,
        AssetUid,
        AssetUid,
        AssetUid,
        AssetUid,
        AssetUid,
        AssetUid,
    ) {
        let mesh = build_sample_glb(&[("Root", &builtin_cube_mesh(), None)], &[], None);
        let clip_a = AssetUid::deterministic("sub-test", "clip_a");
        let clip_b = AssetUid::deterministic("sub-test", "clip_b");
        let clip_c = AssetUid::deterministic("sub-test", "clip_c");
        let mut files = BTreeMap::from([
            ("assets/body.glb".to_owned(), mesh),
            (
                "assets/clip_a.anim.toml".to_owned(),
                clip_toml(clip_a, "A", "Root", 1.0),
            ),
            (
                "assets/clip_b.anim.toml".to_owned(),
                clip_toml(clip_b, "B", "Root", 2.0),
            ),
            (
                "assets/clip_c.anim.toml".to_owned(),
                clip_toml(clip_c, "C", "Root", 3.0),
            ),
        ]);
        let (reg, _) = scan_workspace(&mut files).unwrap();
        let rig = reg.resolve_path("/assets/body.root").unwrap();
        let g_a = AssetUid::deterministic("sub-test", "graph_a");
        let g_b = AssetUid::deterministic("sub-test", "graph_b");
        let g_c = AssetUid::deterministic("sub-test", "graph_c");
        files.insert(
            "assets/c.animgraph.json".into(),
            graph_json(g_c, rig, clip_c, &[]),
        );
        files.insert(
            "assets/b.animgraph.json".into(),
            graph_json(g_b, rig, clip_b, &[g_c]),
        );
        files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(g_a, rig, clip_a, &[g_b]),
        );
        (files, g_a, g_b, g_c, rig, clip_a, clip_c)
    }

    #[test]
    fn references_and_checked_source_validate_subgraph_links() {
        let (mut files, g_a, g_b, g_c, rig, clip_a, _) = workspace_with_subgraphs();
        let bytes_a = files["assets/a.animgraph.json"].clone();
        assert!(references("assets/a.animgraph.json", &bytes_a, rig));
        assert!(references("assets/a.animgraph.json", &bytes_a, clip_a));
        assert!(references("assets/a.animgraph.json", &bytes_a, g_b));
        assert!(!references("assets/a.animgraph.json", &bytes_a, g_c));
        assert!(!references(
            "assets/a.animgraph.json",
            &bytes_a,
            AssetUid::NIL
        ));
        assert!(
            find_referencers(&files, g_b)
                .iter()
                .any(|p| p == "assets/a.animgraph.json")
        );

        // Self-reference is rejected by checked_source.
        files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(g_a, rig, clip_a, &[g_a]),
        );
        let (reg, _) = scan_workspace(&mut files).unwrap();
        let err = checked_source(
            &reg,
            reg.get(g_a).unwrap(),
            &files["assets/a.animgraph.json"],
        )
        .unwrap_err();
        assert!(err.to_string().contains("cannot reference itself"), "{err}");

        // SubGraph pointing to a non-AnimationGraph asset is rejected.
        files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(g_a, rig, clip_a, &[clip_a]),
        );
        let (reg, _) = scan_workspace(&mut files).unwrap();
        let err = checked_source(
            &reg,
            reg.get(g_a).unwrap(),
            &files["assets/a.animgraph.json"],
        )
        .unwrap_err();
        assert!(
            err.to_string().contains("requires AnimationGraph asset"),
            "{err}"
        );
    }

    #[test]
    fn recursive_cook_and_rule_hash_handle_transitive_subgraphs_diamonds_and_cycles() {
        let (mut files, g_a, g_b, g_c, rig, clip_a, clip_c) = workspace_with_subgraphs();
        let (reg, _) = scan_workspace(&mut files).unwrap();
        let store = MemoryWorkspaceStore::from_files(files.clone());

        // Transitive chain A -> B -> C cooks cleanly on both LazyCooker and DiskCooker.
        let cooked_lazy = LazyCooker::new(&mut files, &reg)
            .cook_uid(g_a, CookPlatform::Web)
            .unwrap();
        let cooked_disk = DiskCooker::new(&store, &reg)
            .cook_uid(g_a, CookPlatform::Web)
            .unwrap();
        assert_eq!(cooked_lazy.encode().unwrap(), cooked_disk.encode().unwrap());

        // Recursive rule hash changes when leaf C's clip changes.
        let hash_before = rule_hash_recursive(
            &reg,
            reg.get(g_a).unwrap(),
            &files["assets/a.animgraph.json"],
            |p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            },
            |p| {
                Ok(hex_encode(
                    &falx_runtime::foundation::binary::sha256(&files[p])[..16],
                ))
            },
        )
        .unwrap();
        assert!(hash_before.starts_with(&format!("animgraph{ANIMATION_GRAPH_PLAN_VERSION}:")));

        files.insert(
            "assets/clip_c.anim.toml".into(),
            clip_toml(clip_c, "C", "Root", 9.0),
        );
        let (reg_updated, _) = scan_workspace(&mut files).unwrap();
        let hash_after = rule_hash_recursive(
            &reg_updated,
            reg_updated.get(g_a).unwrap(),
            &files["assets/a.animgraph.json"],
            |p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            },
            |p| {
                Ok(hex_encode(
                    &falx_runtime::foundation::binary::sha256(&files[p])[..16],
                ))
            },
        )
        .unwrap();
        assert_ne!(hash_before, hash_after);

        // Diamond DAG (A -> [B, C], B -> C) cooks cleanly with no false cycle error.
        files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(g_a, rig, clip_a, &[g_b, g_c]),
        );
        let (reg_diamond, _) = scan_workspace(&mut files).unwrap();
        LazyCooker::new(&mut files, &reg_diamond)
            .cook_uid(g_a, CookPlatform::Web)
            .unwrap();

        // Cycle A -> B -> C -> A is rejected by both rule_hash_recursive and cook (even with B/C cached).
        files.insert(
            "assets/c.animgraph.json".into(),
            graph_json(g_c, rig, clip_c, &[g_a]),
        );
        files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(g_a, rig, clip_a, &[g_b]),
        );
        let (reg_cycle, _) = scan_workspace(&mut files).unwrap();
        let rule_err = rule_hash_recursive(
            &reg_cycle,
            reg_cycle.get(g_a).unwrap(),
            &files["assets/a.animgraph.json"],
            |p| {
                files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            },
            |p| {
                Ok(hex_encode(
                    &falx_runtime::foundation::binary::sha256(&files[p])[..16],
                ))
            },
        )
        .unwrap_err();
        assert!(
            rule_err.to_string().contains("cyclic SubGraph"),
            "{rule_err}"
        );

        let cook_err = LazyCooker::new(&mut files, &reg_cycle)
            .cook_uid(g_a, CookPlatform::Web)
            .unwrap_err();
        assert!(
            cook_err.to_string().contains("cyclic SubGraph"),
            "{cook_err}"
        );
        assert!(
            cook_err.to_string().contains("assets/a.animgraph.json"),
            "{cook_err}"
        );

        // Cycle A -> B -> A when B was ALREADY cached before A was edited to point to B.
        let (mut cycle_files, cyc_a, cyc_b, _, cyc_rig, cyc_clip_a, _) = workspace_with_subgraphs();
        let cyc_clip_b = AssetUid::deterministic("sub-test", "clip_b");
        cycle_files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(cyc_a, cyc_rig, cyc_clip_a, &[]),
        );
        cycle_files.insert(
            "assets/b.animgraph.json".into(),
            graph_json(cyc_b, cyc_rig, cyc_clip_b, &[cyc_a]),
        );
        let (reg_pre, _) = scan_workspace(&mut cycle_files).unwrap();
        // B -> A is valid initially; cook B so B is stored in cache.
        LazyCooker::new(&mut cycle_files, &reg_pre)
            .cook_uid(cyc_b, CookPlatform::Web)
            .unwrap();
        // Now edit A -> B creating cycle A -> B -> A while B is cached.
        cycle_files.insert(
            "assets/a.animgraph.json".into(),
            graph_json(cyc_a, cyc_rig, cyc_clip_a, &[cyc_b]),
        );
        let (reg_cached_cycle, _) = scan_workspace(&mut cycle_files).unwrap();
        let cached_cycle_err = LazyCooker::new(&mut cycle_files, &reg_cached_cycle)
            .cook_uid(cyc_a, CookPlatform::Web)
            .unwrap_err();
        assert!(
            cached_cycle_err.to_string().contains("cyclic SubGraph"),
            "{cached_cycle_err}"
        );

        // Incompatible child skeleton in transitive leaf C is rejected during cook.
        let (mut bad_files, bad_a, _, bad_c, _, _, _) = workspace_with_subgraphs();
        let other_mesh = build_sample_glb(&[("SpiderRoot", &builtin_cube_mesh(), None)], &[], None);
        let spider_clip = AssetUid::deterministic("sub-test", "spider_clip");
        bad_files.insert("assets/spider.glb".into(), other_mesh);
        bad_files.insert(
            "assets/spider_clip.anim.toml".into(),
            clip_toml(spider_clip, "Spider", "SpiderRoot", 1.0),
        );
        let (reg_spider, _) = scan_workspace(&mut bad_files).unwrap();
        let spider_rig = reg_spider
            .resolve_path("/assets/spider.spiderroot")
            .unwrap();
        bad_files.insert(
            "assets/c.animgraph.json".into(),
            graph_json(bad_c, spider_rig, spider_clip, &[]),
        );
        let (reg_mismatch, _) = scan_workspace(&mut bad_files).unwrap();
        let mismatch_err = LazyCooker::new(&mut bad_files, &reg_mismatch)
            .cook_uid(bad_a, CookPlatform::Web)
            .unwrap_err();
        assert!(
            mismatch_err.to_string().contains("incompatible skeleton"),
            "{mismatch_err}"
        );
    }
}
