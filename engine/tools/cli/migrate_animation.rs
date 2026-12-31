//! One-time idempotent `.animgraph.json` migration tool (`falx-cli migrate-animation`).

use crate::Result;
use falx_runtime::animation::{
    GraphSource, PoseGraph, PoseNode, PoseNodeKind, Program, SpineWeight,
};
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const ANIMGRAPH_EXT: &str = ".animgraph.json";
const COLUMN_STEP: f32 = 254.0;
const SKIP_DIRS: &[&str] = &[
    ".git",
    ".falx",
    ".worktree",
    "target",
    "build",
    "dist",
    "node_modules",
];

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub scanned: usize,
    pub migrated: usize,
    pub unchanged: usize,
    pub migrated_paths: Vec<String>,
}

/// Builds the canonical explicit V2 pose graph matching the legacy linear order:
/// `machine -> slot_0 -> ... -> slot_n -> ik (if any) -> output`.
pub fn default_pose_graph(source: &GraphSource) -> PoseGraph {
    let mut nodes = Vec::with_capacity(2 + source.slots.len() + usize::from(!source.ik.is_empty()));
    nodes.push(PoseNode {
        id: "machine".to_owned(),
        position: [0.0, 0.0],
        kind: PoseNodeKind::Machine { machine: None },
    });
    let mut prev = "machine".to_owned();
    for (i, slot) in source.slots.iter().enumerate() {
        let id = format!("slot_{i}");
        nodes.push(PoseNode {
            id: id.clone(),
            position: [nodes.len() as f32 * COLUMN_STEP, 0.0],
            kind: PoseNodeKind::Slot {
                input: prev,
                slot: slot.name.clone(),
            },
        });
        prev = id;
    }
    if !source.ik.is_empty() {
        let id = "ik".to_owned();
        nodes.push(PoseNode {
            id: id.clone(),
            position: [nodes.len() as f32 * COLUMN_STEP, 0.0],
            kind: PoseNodeKind::Ik {
                input: prev,
                constraints: Vec::new(),
            },
        });
        prev = id;
    }
    nodes.push(PoseNode {
        id: "output".to_owned(),
        position: [nodes.len() as f32 * COLUMN_STEP, 0.0],
        kind: PoseNodeKind::Output { input: prev },
    });
    PoseGraph { nodes }
}

/// Normalizes a parsed `GraphSource` into canonical V2 form in place:
/// - Materializes an explicit `pose_graph` when omitted.
/// - Promotes legacy single `Gait::spine` into `Gait::spines` (`weight = 1.0`) when `spines` is empty.
pub fn normalize_v2(source: &mut GraphSource) {
    if source.pose_graph.is_none() {
        source.pose_graph = Some(default_pose_graph(source));
    }
    if let Some(graph) = &mut source.pose_graph {
        for node in &mut graph.nodes {
            if let PoseNodeKind::Gait { spine, spines, .. } = &mut node.kind
                && spines.is_empty()
                && !spine.trim().is_empty()
            {
                spines.push(SpineWeight {
                    bone: std::mem::take(spine),
                    weight: 1.0,
                });
            }
        }
    }
}

fn is_animgraph_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(ANIMGRAPH_EXT))
}

fn collect_animgraphs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if SKIP_DIRS.contains(&name_str.as_ref()) {
                continue;
            }
            collect_animgraphs(&path, out)?;
        } else if file_type.is_file() && is_animgraph_file(&path) {
            out.push(path);
        }
    }
    Ok(())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("animgraph");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{file_name}.falx-migrate-{}-{seq}.tmp",
        std::process::id()
    ));
    let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
    let write_res = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let res = write_res.and_then(|_| fs::rename(&tmp, path));
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res?;
    Ok(())
}

fn display_path(base: Option<&Path>, path: &Path) -> String {
    let shown = base
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    shown.to_string_lossy().replace('\\', "/")
}

fn migrate_file(path: &Path, display: &str, dry_run: bool) -> Result<bool> {
    let original = fs::read(path)?;
    let mut source: GraphSource = serde_json::from_slice(&original)
        .map_err(|e| format!("{display}: invalid animation graph JSON: {e}"))?;
    normalize_v2(&mut source);
    Program::compile(source.clone())
        .map_err(|e| format!("{display}: animation graph validation failed: {e}"))?;
    let mut formatted = serde_json::to_string_pretty(&source)
        .map_err(|e| format!("{display}: failed to serialize animation graph JSON: {e}"))?;
    formatted.push('\n');
    if formatted.as_bytes() == original.as_slice() {
        return Ok(false);
    }
    if !dry_run {
        write_atomic(path, formatted.as_bytes())?;
    }
    Ok(true)
}

/// Migrates either a single `.animgraph.json` file or every `.animgraph.json`
/// under a project/directory root. Materializes an explicit default `pose_graph`
/// when absent, validates compilation with `Program::compile`, formats
/// deterministically, and atomically writes only modified files (unless `dry_run`).
pub fn migrate_animation_target(target: &Path, dry_run: bool) -> Result<MigrationReport> {
    if !target.exists() {
        return Err(format!("migration target not found: {}", target.display()).into());
    }
    let (base, files) = if target.is_file() {
        if !is_animgraph_file(target) {
            return Err(format!(
                "expected a {ANIMGRAPH_EXT} file or directory: {}",
                target.display()
            )
            .into());
        }
        (None, vec![target.to_path_buf()])
    } else if target.is_dir() {
        let mut found = Vec::new();
        collect_animgraphs(target, &mut found)?;
        found.sort();
        (Some(target), found)
    } else {
        return Err(format!(
            "migration target is neither a file nor a directory: {}",
            target.display()
        )
        .into());
    };

    let mut report = MigrationReport::default();
    for path in files {
        report.scanned += 1;
        let shown = display_path(base, &path);
        if migrate_file(&path, &shown, dry_run)? {
            report.migrated += 1;
            report.migrated_paths.push(shown);
        } else {
            report.unchanged += 1;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::fileloader::uid::AssetUid;
    use serde_json::json;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "falx-migrate-anim-{label}-{}-{stamp}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn legacy_graph_json(
        name: &str,
        slots: &[&str],
        with_ik: bool,
        with_pose_graph: bool,
    ) -> Vec<u8> {
        let uid = AssetUid::deterministic("test", name);
        let skel = AssetUid::deterministic("test", &format!("{name}_skel"));
        let clip = AssetUid::deterministic("test", &format!("{name}_clip"));
        let slot_defs: Vec<_> = slots.iter().map(|s| json!({"name": s})).collect();
        let ik_defs = if with_ik {
            json!([{"kind":"aim","name":"Look","bone":"Root/Head","axis":[0,0,1],"direction":[1,0,0],"weight":0.75}])
        } else {
            json!([])
        };
        let mut doc = json!({
            "uid": uid,
            "skeleton": skel,
            "clips": [{"name": "Idle", "asset": clip, "end": 1.0}],
            "states": [{"name": "Idle", "pose": {"kind": "clip", "clip": "Idle"}}],
            "initial": "Idle",
            "slots": slot_defs,
            "ik": ik_defs
        });
        if with_pose_graph {
            doc["pose_graph"] = json!({
                "nodes": [
                    {"id": "custom_base", "position": [10.0, 20.0], "kind": "machine"},
                    {"id": "custom_out", "position": [210.0, 20.0], "kind": "output", "input": "custom_base"}
                ]
            });
        }
        serde_json::to_vec(&doc).unwrap()
    }

    #[test]
    fn migrate_single_file_materializes_slots_and_ik_and_is_idempotent() {
        let temp = TempDir::new("single");
        let file = temp.0.join("hero.animgraph.json");
        let original = legacy_graph_json("hero", &["Upper", "Additive"], true, false);
        fs::write(&file, &original).unwrap();

        // Dry run reports migration without modifying disk.
        let dry = migrate_animation_target(&file, true).unwrap();
        assert_eq!(dry.scanned, 1);
        assert_eq!(dry.migrated, 1);
        assert_eq!(dry.unchanged, 0);
        assert_eq!(fs::read(&file).unwrap(), original);

        // Real run writes explicit pose_graph, compiles, and round-trips through FLXAGR02.
        let first = migrate_animation_target(&file, false).unwrap();
        assert_eq!(first.scanned, 1);
        assert_eq!(first.migrated, 1);
        assert_eq!(first.unchanged, 0);

        let migrated_bytes = fs::read(&file).unwrap();
        assert!(migrated_bytes.ends_with(b"\n"));
        let source: GraphSource = serde_json::from_slice(&migrated_bytes).unwrap();
        let graph = source.pose_graph.as_ref().expect("explicit pose_graph");
        let ids: Vec<_> = graph.nodes.iter().map(|n| n.id.as_str()).collect();
        assert_eq!(ids, ["machine", "slot_0", "slot_1", "ik", "output"]);
        assert_eq!(graph.nodes[0].position, [0.0, 0.0]);
        assert_eq!(graph.nodes[1].position, [COLUMN_STEP, 0.0]);
        assert_eq!(graph.nodes[2].position, [COLUMN_STEP * 2.0, 0.0]);
        assert_eq!(graph.nodes[3].position, [COLUMN_STEP * 3.0, 0.0]);
        assert_eq!(graph.nodes[4].position, [COLUMN_STEP * 4.0, 0.0]);
        assert_eq!(graph.nodes[0].kind, PoseNodeKind::Machine { machine: None });
        assert_eq!(
            graph.nodes[1].kind,
            PoseNodeKind::Slot {
                input: "machine".into(),
                slot: "Upper".into()
            }
        );
        assert_eq!(
            graph.nodes[2].kind,
            PoseNodeKind::Slot {
                input: "slot_0".into(),
                slot: "Additive".into()
            }
        );
        assert_eq!(
            graph.nodes[3].kind,
            PoseNodeKind::Ik {
                input: "slot_1".into(),
                constraints: Vec::new(),
            }
        );
        assert_eq!(
            graph.nodes[4].kind,
            PoseNodeKind::Output { input: "ik".into() }
        );

        let program = Program::compile(source).unwrap();
        let encoded = program.encode_binary().unwrap();
        let decoded = Program::decode_binary(&encoded).unwrap();
        assert_eq!(decoded, program);
        decoded.verify_compiled().unwrap();

        // Second run is a zero-write no-op.
        let second = migrate_animation_target(&file, false).unwrap();
        assert_eq!(second.scanned, 1);
        assert_eq!(second.migrated, 0);
        assert_eq!(second.unchanged, 1);
        assert!(second.migrated_paths.is_empty());
        assert_eq!(fs::read(&file).unwrap(), migrated_bytes);
    }

    #[test]
    fn migrate_omits_ik_when_absent_and_preserves_authored_pose_graph() {
        let temp = TempDir::new("no_ik");
        let no_ik = temp.0.join("simple.animgraph.json");
        fs::write(
            &no_ik,
            legacy_graph_json("simple", &["Upper"], false, false),
        )
        .unwrap();

        let authored = temp.0.join("authored.animgraph.json");
        fs::write(&authored, legacy_graph_json("authored", &[], false, true)).unwrap();

        let report = migrate_animation_target(&temp.0, false).unwrap();
        assert_eq!(report.scanned, 2);
        assert_eq!(report.migrated, 2);

        let simple: GraphSource = serde_json::from_slice(&fs::read(&no_ik).unwrap()).unwrap();
        let simple_ids: Vec<_> = simple
            .pose_graph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(simple_ids, ["machine", "slot_0", "output"]);

        let kept: GraphSource = serde_json::from_slice(&fs::read(&authored).unwrap()).unwrap();
        let kept_ids: Vec<_> = kept
            .pose_graph
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .map(|n| n.id.as_str())
            .collect();
        assert_eq!(kept_ids, ["custom_base", "custom_out"]);

        // Re-running over directory is idempotent.
        let second = migrate_animation_target(&temp.0, false).unwrap();
        assert_eq!(second.scanned, 2);
        assert_eq!(second.migrated, 0);
        assert_eq!(second.unchanged, 2);
    }

    #[test]
    fn migrate_directory_skips_excluded_directories_and_rejects_bad_targets() {
        let temp = TempDir::new("skip_dirs");
        let valid_dir = temp.0.join("assets/characters");
        fs::create_dir_all(&valid_dir).unwrap();
        fs::write(
            valid_dir.join("npc.animgraph.json"),
            legacy_graph_json("npc", &[], false, false),
        )
        .unwrap();
        fs::write(valid_dir.join("readme.json"), b"{\"ignored\": true}").unwrap();

        // Place intentionally unparseable .animgraph.json files inside skipped directories.
        for skipped in SKIP_DIRS {
            let dir = temp.0.join(skipped);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("ignored.animgraph.json"), b"{not valid json").unwrap();
        }

        let report = migrate_animation_target(&temp.0, false).unwrap();
        assert_eq!(report.scanned, 1);
        assert_eq!(report.migrated, 1);
        assert_eq!(
            report.migrated_paths,
            vec!["assets/characters/npc.animgraph.json"]
        );

        // Reject missing path and wrong file extension.
        assert!(migrate_animation_target(&temp.0.join("missing"), false).is_err());
        assert!(migrate_animation_target(&valid_dir.join("readme.json"), false).is_err());

        // Reject broken graph without overwriting original bytes.
        let broken = valid_dir.join("broken.animgraph.json");
        let broken_bytes = serde_json::to_vec(&json!({
            "uid": AssetUid::deterministic("test", "broken"),
            "clips": [],
            "states": [{"name": "Idle", "pose": {"kind": "clip", "clip": "Missing"}}],
            "initial": "Idle"
        }))
        .unwrap();
        fs::write(&broken, &broken_bytes).unwrap();
        assert!(migrate_animation_target(&broken, false).is_err());
        assert_eq!(fs::read(&broken).unwrap(), broken_bytes);
    }

    #[test]
    fn migrate_normalizes_legacy_gait_spine_to_v2_spines_idempotently() {
        let temp = TempDir::new("gait_spine");
        let file = temp.0.join("runner.animgraph.json");
        let uid = AssetUid::deterministic("test", "runner");
        let skel = AssetUid::deterministic("test", "runner_skel");
        let clip = AssetUid::deterministic("test", "runner_clip");
        let doc = json!({
            "uid": uid,
            "skeleton": skel,
            "clips": [{"name": "Run", "asset": clip, "end": 1.0}],
            "states": [{"name": "Run", "pose": {"kind": "clip", "clip": "Run"}}],
            "initial": "Run",
            "pose_graph": {
                "nodes": [
                    {"id": "machine", "position": [0.0, 0.0], "kind": "machine"},
                    {
                        "id": "gait",
                        "position": [254.0, 0.0],
                        "kind": "gait",
                        "input": "machine",
                        "pelvis": "Pelvis",
                        "spine": "Spine",
                        "legs": [{
                            "thigh": "ThighL",
                            "shin": "ShinL",
                            "ankle": "AnkleL",
                            "pole": [0.0, 0.0, 1.0],
                            "sole_height": 0.05
                        }],
                        "stride": 1.0,
                        "yaw": 0.0
                    },
                    {"id": "output", "position": [508.0, 0.0], "kind": "output", "input": "gait"}
                ]
            }
        });
        fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();

        let first = migrate_animation_target(&file, false).unwrap();
        assert_eq!(first.scanned, 1);
        assert_eq!(first.migrated, 1);
        assert_eq!(first.unchanged, 0);

        let migrated_bytes = fs::read(&file).unwrap();
        let migrated: GraphSource = serde_json::from_slice(&migrated_bytes).unwrap();
        let gait = &migrated.pose_graph.as_ref().unwrap().nodes[1].kind;
        match gait {
            PoseNodeKind::Gait { spine, spines, .. } => {
                assert!(spine.is_empty());
                assert_eq!(
                    spines,
                    &[SpineWeight {
                        bone: "Spine".into(),
                        weight: 1.0,
                    }]
                );
            }
            other => panic!("expected Gait node, got {other:?}"),
        }

        // Second run is a byte-identical no-op.
        let second = migrate_animation_target(&file, false).unwrap();
        assert_eq!(second.scanned, 1);
        assert_eq!(second.migrated, 0);
        assert_eq!(second.unchanged, 1);
        assert_eq!(fs::read(&file).unwrap(), migrated_bytes);

        // Multi-spine V2 gait graph is preserved untouched.
        let multi = temp.0.join("quadruped.animgraph.json");
        let multi_doc = json!({
            "uid": AssetUid::deterministic("test", "quadruped"),
            "skeleton": skel,
            "clips": [{"name": "Run", "asset": clip, "end": 1.0}],
            "states": [{"name": "Run", "pose": {"kind": "clip", "clip": "Run"}}],
            "initial": "Run",
            "pose_graph": {
                "nodes": [
                    {"id": "machine", "position": [0.0, 0.0], "kind": "machine"},
                    {
                        "id": "gait",
                        "position": [254.0, 0.0],
                        "kind": "gait",
                        "input": "machine",
                        "pelvis": "Pelvis",
                        "spines": [
                            {"bone": "Spine1", "weight": 0.4},
                            {"bone": "Spine2", "weight": 0.6}
                        ],
                        "legs": [{
                            "thigh": "ThighL",
                            "shin": "ShinL",
                            "ankle": "AnkleL",
                            "pole": [0.0, 0.0, 1.0],
                            "sole_height": 0.05
                        }],
                        "stride": 1.0,
                        "yaw": 0.0
                    },
                    {"id": "output", "position": [508.0, 0.0], "kind": "output", "input": "gait"}
                ]
            }
        });
        fs::write(&multi, serde_json::to_vec(&multi_doc).unwrap()).unwrap();
        let multi_first = migrate_animation_target(&multi, false).unwrap();
        assert_eq!(multi_first.migrated, 1);
        let parsed_multi: GraphSource = serde_json::from_slice(&fs::read(&multi).unwrap()).unwrap();
        match &parsed_multi.pose_graph.as_ref().unwrap().nodes[1].kind {
            PoseNodeKind::Gait { spine, spines, .. } => {
                assert!(spine.is_empty());
                assert_eq!(
                    spines,
                    &[
                        SpineWeight {
                            bone: "Spine1".into(),
                            weight: 0.4,
                        },
                        SpineWeight {
                            bone: "Spine2".into(),
                            weight: 0.6,
                        },
                    ]
                );
            }
            other => panic!("expected Gait node, got {other:?}"),
        }
        let multi_second = migrate_animation_target(&multi, false).unwrap();
        assert_eq!(multi_second.migrated, 0);
        assert_eq!(multi_second.unchanged, 1);
    }
}
