//! Offline cross-skeleton animation retargeting CLI command (`falx-cli retarget`).

use falx_build::{
    cook::cook_record_uncached,
    import_gltf::import_gltf,
    meta::{AssetMeta, CookPlatform},
    project::AnimationToml,
    registry::{AssetRecord, AssetRegistry, scan_store_with_options},
    store::{DiskWorkspaceStore, WorkspaceStore},
};
use falx_runtime::{
    animation::retarget::{IkRig, RetargetProfile, RetargetReport, retarget_clip},
    fileloader::{
        cooked::{AnimationClipAsset, CookedAsset, MeshAsset, decompress_fcook_if_zstd},
        uid::{AssetUid, PackagePath, ResourceKind},
    },
    foundation::{Error as RuntimeError, Result as RuntimeResult},
    rig::Rig,
};
use std::{
    error::Error,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetargetOptions {
    pub profile: PathBuf,
    pub input: PathBuf,
    pub output: PathBuf,
    pub source_mesh: Option<PathBuf>,
    pub target_mesh: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub clip_index: usize,
    pub json: bool,
}

/// Executes offline cross-skeleton retargeting and writes a standard `.anim.toml` asset.
pub fn run_retarget(options: &RetargetOptions) -> Result<(), Box<dyn Error>> {
    let (uid, retargeted, report) = execute_retarget(options)?;
    if options.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Retargeted {:?} -> {} (uid={}, frames={}, tracks={}, pelvis_ratio={:.3}, root_scale={:.3}, max_ee_error={:.4})",
            retargeted.name,
            options.output.display(),
            uid,
            report.frames_sampled,
            retargeted.tracks.len(),
            report.pelvis_height_ratio,
            report.effective_root_scale,
            report.max_end_effector_error,
        );
        for chain in &report.chain_reports {
            println!(
                "  chain {}: max_error={:.4}, mean_error={:.4}",
                chain.chain_name, chain.max_end_effector_error, chain.mean_end_effector_error
            );
        }
    }
    Ok(())
}

fn execute_retarget(
    options: &RetargetOptions,
) -> Result<(AssetUid, AnimationClipAsset, RetargetReport), Box<dyn Error>> {
    let profile_text = fs::read_to_string(&options.profile).map_err(|e| {
        format!(
            "failed to read retarget profile {}: {e}",
            options.profile.display()
        )
    })?;
    let profile = RetargetProfile::from_json(&profile_text)?;

    let src_ik_path = resolve_relative(&options.profile, &profile.source_rig);
    let tgt_ik_path = resolve_relative(&options.profile, &profile.target_rig);
    let src_ik_text = fs::read_to_string(&src_ik_path).map_err(|e| {
        format!(
            "failed to read source IkRig {}: {e}",
            src_ik_path.display()
        )
    })?;
    let tgt_ik_text = fs::read_to_string(&tgt_ik_path).map_err(|e| {
        format!(
            "failed to read target IkRig {}: {e}",
            tgt_ik_path.display()
        )
    })?;
    let src_ik = IkRig::from_json(&src_ik_text)?;
    let tgt_ik = IkRig::from_json(&tgt_ik_text)?;

    let mut project_ctx: Option<ProjectContext> = None;
    let source_rig = load_rig(
        "source",
        options.source_mesh.as_deref(),
        &src_ik,
        options.project.as_deref(),
        &mut project_ctx,
    )?;
    let target_rig = load_rig(
        "target",
        options.target_mesh.as_deref(),
        &tgt_ik,
        options.project.as_deref(),
        &mut project_ctx,
    )?;

    let input_clip = load_input_clip(&options.input, options.clip_index)?;
    let (retargeted, report) =
        retarget_clip(&source_rig, &src_ik, &target_rig, &tgt_ik, &profile, &input_clip)?;

    let output_key = options.output.to_string_lossy().replace('\\', "/");
    let uid = AssetUid::deterministic("retarget", &output_key);
    if let Some(parent) = options.output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let toml_bytes = AnimationToml::from_cooked(uid, &retargeted).to_toml_bytes()?;
    fs::write(&options.output, toml_bytes)?;

    Ok((uid, retargeted, report))
}

struct ProjectContext {
    store: Box<dyn WorkspaceStore>,
    registry: AssetRegistry,
}

impl ProjectContext {
    fn open(project_path: &Path) -> Result<Self, Box<dyn Error>> {
        if project_path.is_dir() {
            let store = DiskWorkspaceStore::new(project_path)?;
            let (registry, _) = scan_store_with_options(&store, false, false)?;
            Ok(Self {
                store: Box::new(store),
                registry,
            })
        } else {
            let loaded = crate::project_assets::load_project_store(project_path)?;
            Ok(Self {
                store: loaded.store,
                registry: loaded.registry,
            })
        }
    }

    fn load_rig_by_uid(&self, uid: AssetUid) -> Result<Rig, Box<dyn Error>> {
        let record = self
            .registry
            .get(uid)
            .ok_or_else(|| format!("skeleton AssetUid {uid} not found in project registry"))?;
        if record.kind != ResourceKind::Mesh {
            return Err(format!(
                "skeleton AssetUid {uid} resolved to {:?}, expected Mesh",
                record.kind
            )
            .into());
        }
        let cooked = cook_record_uncached(self.store.as_ref(), record, CookPlatform::Pc)?;
        match cooked {
            CookedAsset::Mesh(mesh) => extract_mesh_rig(mesh, &uid.to_canonical()),
            other => Err(format!(
                "cooking skeleton {uid} produced {:?}, expected Mesh",
                other.kind()
            )
            .into()),
        }
    }
}

fn resolve_relative(base_file: &Path, raw: &str) -> PathBuf {
    let candidate = Path::new(raw);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        match base_file.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir.join(candidate),
            _ => candidate.to_path_buf(),
        }
    }
}

fn has_gltf_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("glb") || ext.eq_ignore_ascii_case("gltf")
        })
}

fn is_anim_toml(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().ends_with(".anim.toml"))
}

fn extract_mesh_rig(mesh: MeshAsset, label: &str) -> Result<Rig, Box<dyn Error>> {
    let binding = mesh
        .binding
        .ok_or_else(|| format!("{label}: mesh has no rig binding"))?;
    if binding.rig.nodes.is_empty() {
        return match &binding.rig.diagnostic {
            Some(diag) => Err(format!("{label}: mesh rig error: {diag}").into()),
            None => Err(format!("{label}: mesh rig has no bones").into()),
        };
    }
    Ok(binding.rig)
}

fn load_rig_from_mesh_path(mesh_path: &Path) -> Result<Rig, Box<dyn Error>> {
    let bytes = fs::read(mesh_path)
        .map_err(|e| format!("failed to read mesh {}: {e}", mesh_path.display()))?;
    if has_gltf_extension(mesh_path) {
        let base_dir = mesh_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let source_name = mesh_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("mesh.glb");
        let imported = import_gltf(source_name, &bytes, 1.0, false, &|rel| {
            fs::read(base_dir.join(rel)).ok()
        })?;
        let mut diagnostic = None;
        for entry in imported.meshes {
            if let Some(binding) = entry.mesh.binding {
                if !binding.rig.nodes.is_empty() {
                    return Ok(binding.rig);
                }
                if diagnostic.is_none() {
                    diagnostic = binding.rig.diagnostic;
                }
            }
        }
        if let Some(msg) = diagnostic {
            return Err(format!("{}: glTF rig error: {msg}", mesh_path.display()).into());
        }
        return Err(format!("{}: glTF contains no rigged mesh", mesh_path.display()).into());
    }

    let raw = decompress_fcook_if_zstd(&bytes)?;
    let mesh = MeshAsset::decode(raw.as_ref())?;
    extract_mesh_rig(mesh, &mesh_path.display().to_string())
}

fn load_rig(
    role: &str,
    explicit_mesh: Option<&Path>,
    ik: &IkRig,
    project: Option<&Path>,
    project_ctx: &mut Option<ProjectContext>,
) -> Result<Rig, Box<dyn Error>> {
    if let Some(mesh_path) = explicit_mesh {
        return load_rig_from_mesh_path(mesh_path);
    }
    if !ik.skeleton.is_nil()
        && let Some(project_path) = project
    {
        let ctx = match project_ctx {
            Some(ctx) => ctx,
            None => project_ctx.insert(ProjectContext::open(project_path)?),
        };
        return ctx.load_rig_by_uid(ik.skeleton);
    }
    Err(format!(
        "cannot load {role} skeleton: pass --{role}-mesh <path> or --project <dir> with non-nil IkRig.skeleton"
    )
    .into())
}

/// Minimal read-only `WorkspaceStore` allowing standalone `.glb`/`.gltf` clip extraction
/// via `falx_build::cook::cook_record_uncached` without requiring a full project directory.
struct StandaloneGltfStore {
    source_key: String,
    source_bytes: Vec<u8>,
    meta_key: String,
    meta_bytes: Vec<u8>,
    base_dir: PathBuf,
}

impl WorkspaceStore for StandaloneGltfStore {
    fn list_files(&self) -> RuntimeResult<Vec<String>> {
        Ok(vec![self.source_key.clone(), self.meta_key.clone()])
    }

    fn exists(&self, rel_path: &str) -> bool {
        rel_path == self.source_key
            || rel_path == self.meta_key
            || self.base_dir.join(rel_path).is_file()
    }

    fn file_len(&self, rel_path: &str) -> RuntimeResult<u64> {
        if rel_path == self.source_key {
            Ok(self.source_bytes.len() as u64)
        } else if rel_path == self.meta_key {
            Ok(self.meta_bytes.len() as u64)
        } else {
            Ok(fs::metadata(self.base_dir.join(rel_path))?.len())
        }
    }

    fn read_file(&self, rel_path: &str) -> RuntimeResult<Vec<u8>> {
        if rel_path == self.source_key {
            Ok(self.source_bytes.clone())
        } else if rel_path == self.meta_key {
            Ok(self.meta_bytes.clone())
        } else {
            Ok(fs::read(self.base_dir.join(rel_path))?)
        }
    }

    fn write_file_atomic(&self, _rel_path: &str, _bytes: &[u8]) -> RuntimeResult<()> {
        Err(RuntimeError("read-only standalone glTF store".into()))
    }

    fn remove_file(&self, _rel_path: &str) -> RuntimeResult<()> {
        Err(RuntimeError("read-only standalone glTF store".into()))
    }

    fn file_hash_prefix(&self, _rel_path: &str) -> RuntimeResult<String> {
        Ok(String::new())
    }
}

fn load_input_clip(path: &Path, clip_index: usize) -> Result<AnimationClipAsset, Box<dyn Error>> {
    let bytes =
        fs::read(path).map_err(|e| format!("failed to read input clip {}: {e}", path.display()))?;
    if is_anim_toml(path) {
        let display = path.display().to_string();
        let parsed = AnimationToml::parse(&display, &bytes)?;
        return Ok(parsed.to_cooked()?);
    }
    if has_gltf_extension(path) {
        let base_dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let source_key = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("input.glb")
            .to_owned();
        let meta_key = format!("{source_key}.meta");
        let uid = AssetUid::deterministic("falx.retarget.input", &source_key);
        let meta_bytes = AssetMeta::new_model(uid, Vec::new()).to_toml_bytes()?;
        let sub_index = u32::try_from(clip_index).map_err(|_| "clip_index exceeds u32")?;
        let store = StandaloneGltfStore {
            source_key: source_key.clone(),
            source_bytes: bytes,
            meta_key: meta_key.clone(),
            meta_bytes,
            base_dir,
        };
        let record = AssetRecord {
            uid,
            package_path: PackagePath::parse("/assets/retarget_input")?,
            kind: ResourceKind::AnimationClip,
            source_file: source_key,
            meta_file: Some(meta_key),
            sub_name: None,
            sub_index: Some(sub_index),
            source_hash: String::new(),
            is_builtin: false,
        };
        let cooked = cook_record_uncached(&store, &record, CookPlatform::Pc)?;
        return match cooked {
            CookedAsset::AnimationClip(clip) => Ok(clip),
            other => Err(format!(
                "{}: expected AnimationClip, got {:?}",
                path.display(),
                other.kind()
            )
            .into()),
        };
    }

    let raw = decompress_fcook_if_zstd(&bytes)?;
    Ok(AnimationClipAsset::decode(raw.as_ref())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::import_gltf::builtin_cube_mesh;
    use falx_runtime::{
        animation::retarget::{
            ChainMapping, IKRIG_VERSION, RETARGET_PROFILE_VERSION, RetargetChain, RootScaleMode,
        },
        fileloader::cooked::{TrackProperty, TransformTrack},
        rig::{Binding, Interpolation, Node, Skin},
    };
    use std::{
        collections::BTreeMap,
        sync::atomic::{AtomicU64, Ordering},
        time::{SystemTime, UNIX_EPOCH},
    };

    static TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let stamp = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let seq = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "falx-retarget-cli-{label}-{}-{stamp}-{seq}",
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

    fn identity_mat4() -> [f32; 16] {
        [
            1.0, 0.0, 0.0, 0.0, //
            0.0, 1.0, 0.0, 0.0, //
            0.0, 0.0, 1.0, 0.0, //
            0.0, 0.0, 0.0, 1.0,
        ]
    }

    fn rot_x(angle: f32) -> [f32; 4] {
        let (s, c) = (angle * 0.5).sin_cos();
        [s, 0.0, 0.0, c]
    }

    fn node(name: &str, parent: Option<usize>, translation: [f32; 3]) -> Node {
        Node {
            name: name.into(),
            parent,
            mesh: None,
            skin: None,
            translation,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    fn rigged_mesh_bytes(nodes: Vec<Node>) -> Vec<u8> {
        let joints: Vec<usize> = (0..nodes.len()).collect();
        let rig = Rig {
            skins: vec![Skin {
                inverse: vec![identity_mat4(); joints.len()],
                joints,
                skeleton: Some(0),
            }],
            roots: vec![0],
            nodes,
            diagnostic: None,
        };
        let mut mesh = builtin_cube_mesh();
        mesh.binding = Some(Box::new(Binding {
            rig,
            weights: Vec::new(),
        }));
        mesh.encode().unwrap()
    }

    #[test]
    fn cli_retarget_roundtrip_writes_valid_anim_toml() {
        let temp = TempDir::new("roundtrip");

        // Source rig (pelvis at 0.80 m) vs target rig (pelvis at 1.20 m, ratio = 1.5x).
        let src_mesh_path = temp.0.join("src_mesh.fcook");
        let tgt_mesh_path = temp.0.join("tgt_mesh.fcook");
        fs::write(
            &src_mesh_path,
            rigged_mesh_bytes(vec![
                node("src_root", None, [0.0, 0.0, 0.0]),
                node("src_hips", Some(0), [0.0, 0.80, 0.0]),
                node("src_l_thigh", Some(1), [0.10, 0.0, 0.0]),
                node("src_l_shin", Some(2), [0.0, -0.40, 0.0]),
                node("src_l_foot", Some(3), [0.0, -0.40, 0.0]),
            ]),
        )
        .unwrap();
        fs::write(
            &tgt_mesh_path,
            rigged_mesh_bytes(vec![
                node("tgt_root", None, [0.0, 0.0, 0.0]),
                node("tgt_hips", Some(0), [0.0, 1.20, 0.0]),
                node("tgt_l_thigh", Some(1), [0.14, 0.0, 0.0]),
                node("tgt_l_shin", Some(2), [0.0, -0.64, 0.0]),
                node("tgt_l_foot", Some(3), [0.0, -0.56, 0.0]),
            ]),
        )
        .unwrap();

        let src_ik = IkRig {
            version: IKRIG_VERSION,
            name: "src_rig".into(),
            skeleton: AssetUid::NIL,
            root_bone: "src_root".into(),
            pelvis_bone: "src_hips".into(),
            reference_pose_offsets: BTreeMap::new(),
            chains: vec![RetargetChain {
                name: "LeftLeg".into(),
                start_bone: "src_l_thigh".into(),
                end_bone: "src_l_foot".into(),
                ik_blend: 1.0,
                pole_hint: Some([0.0, 0.0, 1.0]),
            }],
        };
        let tgt_ik = IkRig {
            version: IKRIG_VERSION,
            name: "tgt_rig".into(),
            skeleton: AssetUid::NIL,
            root_bone: "tgt_root".into(),
            pelvis_bone: "tgt_hips".into(),
            reference_pose_offsets: BTreeMap::new(),
            chains: vec![RetargetChain {
                name: "LeftLeg".into(),
                start_bone: "tgt_l_thigh".into(),
                end_bone: "tgt_l_foot".into(),
                ik_blend: 1.0,
                pole_hint: Some([0.0, 0.0, 1.0]),
            }],
        };
        let profile = RetargetProfile {
            version: RETARGET_PROFILE_VERSION,
            name: "src_to_tgt".into(),
            source_rig: "src.ikrig.json".into(),
            target_rig: "tgt.ikrig.json".into(),
            sample_rate: 30.0,
            root_scale_mode: RootScaleMode::GloballyScaled,
            stride_scale: 1.0,
            chain_mappings: vec![ChainMapping {
                source_chain: "LeftLeg".into(),
                target_chain: "LeftLeg".into(),
                ik_blend: Some(1.0),
                rotation_alpha: 1.0,
            }],
        };

        let profile_dir = temp.0.join("profiles");
        fs::create_dir_all(&profile_dir).unwrap();
        let profile_path = profile_dir.join("walk.retarget.json");
        fs::write(profile_dir.join("src.ikrig.json"), src_ik.to_json().unwrap()).unwrap();
        fs::write(profile_dir.join("tgt.ikrig.json"), tgt_ik.to_json().unwrap()).unwrap();
        fs::write(&profile_path, profile.to_json().unwrap()).unwrap();

        let input_clip = AnimationClipAsset {
            name: "step".into(),
            duration: 0.5,
            looping: true,
            tracks: vec![
                TransformTrack {
                    node_index: Some(0),
                    interpolation: Interpolation::Linear,
                    target_node: "src_root".into(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 0.5],
                    values: vec![[0.0, 0.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]],
                },
                TransformTrack {
                    node_index: Some(2),
                    interpolation: Interpolation::Linear,
                    target_node: "src_l_thigh".into(),
                    property: TrackProperty::RotationQuat,
                    times: vec![0.0, 0.5],
                    values: vec![rot_x(-0.3), rot_x(0.2)],
                },
                TransformTrack {
                    node_index: Some(3),
                    interpolation: Interpolation::Linear,
                    target_node: "src_l_shin".into(),
                    property: TrackProperty::RotationQuat,
                    times: vec![0.0, 0.5],
                    values: vec![rot_x(0.4), rot_x(0.2)],
                },
            ],
            compressed: None,
        };
        let input_path = temp.0.join("step.anim.toml");
        let input_uid = AssetUid::deterministic("test", "step");
        fs::write(
            &input_path,
            AnimationToml::from_cooked(input_uid, &input_clip)
                .to_toml_bytes()
                .unwrap(),
        )
        .unwrap();

        let output_path = temp.0.join("out/nested/step_tall.anim.toml");
        let options = RetargetOptions {
            profile: profile_path,
            input: input_path,
            output: output_path.clone(),
            source_mesh: Some(src_mesh_path),
            target_mesh: Some(tgt_mesh_path),
            project: None,
            clip_index: 0,
            json: true,
        };

        run_retarget(&options).unwrap();

        let written_bytes = fs::read(&output_path).unwrap();
        let parsed = AnimationToml::parse("step_tall.anim.toml", &written_bytes).unwrap();
        let expected_key = output_path.to_string_lossy().replace('\\', "/");
        assert_eq!(parsed.uid, AssetUid::deterministic("retarget", &expected_key));
        assert_eq!(parsed.name, "step");
        assert!((parsed.duration - 0.5).abs() < 1e-6);
        assert!(parsed.looping);

        let cooked = parsed.to_cooked().unwrap();
        cooked.validate().unwrap();
        assert!(
            cooked
                .tracks
                .iter()
                .any(|t| t.target_node == "tgt_root" && t.property == TrackProperty::Translation)
        );
        assert!(cooked.tracks.iter().any(|t| {
            t.target_node == "tgt_root/tgt_hips/tgt_l_thigh/tgt_l_shin/tgt_l_foot"
                && t.property == TrackProperty::RotationQuat
        }));

        // Target root forward travel should scale by 1.20 / 0.80 = 1.5x.
        let root_trans = cooked
            .tracks
            .iter()
            .find(|t| t.target_node == "tgt_root" && t.property == TrackProperty::Translation)
            .unwrap();
        let last_z = root_trans.values.last().unwrap()[2];
        assert!((last_z - 1.5).abs() < 1e-4, "expected root z=1.5, got {last_z}");

        // Also exercise the non-JSON human summary output mode.
        let mut human_options = options;
        human_options.json = false;
        run_retarget(&human_options).unwrap();
    }
}
