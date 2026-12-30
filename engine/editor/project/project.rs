use falx_build::{
    material_v2::{MATERIAL_TOML_SCHEMA_V2, MaterialTomlV2},
    mesh_source::{encode_model, geometry_model, model_path, project_scene},
    project::{
        CameraToml, EnvironmentToml, LightToml, MeshRendererToml, ProjectManifest, RenderSettings,
        SceneTemplate, SceneToml,
    },
    registry::{AssetRegistry, scan_workspace},
};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, LightKind, SceneAsset},
        material_v2::{MaterialRenderStateOverrides, ParamValue},
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use std::collections::{BTreeMap, BTreeSet};

use falx_runtime::{
    ecs::{ChildOf, EcsWorld, Entity, Resource, Schedule, schedule::InternedScheduleLabel},
    fileloader::ecs_asset::{FalxComponent, Record},
    scene::components::{Hierarchy, MeshDefinition, registry},
};
use std::cell::RefCell;

pub(crate) fn new_renderer(
    mesh: AssetUid,
    main_material: Option<AssetUid>,
    cast_shadow: bool,
) -> MeshRendererToml {
    let mut renderer = MeshRendererToml {
        mesh,
        material_overrides: vec![],
        cast_shadow,
        receive_shadow: true,
        render_layer_mask: 1,
    };
    renderer.set_material("main", None, main_material);
    renderer
}

fn index_models(registry: &mut AssetRegistry, files: &BTreeMap<String, Vec<u8>>) -> Result<()> {
    for (path, bytes) in files {
        if path.ends_with(".mesh.toml") {
            registry.add_model(path, bytes)?;
        }
    }
    Ok(())
}

fn builtin_model(uid: AssetUid) -> Result<MeshDefinition> {
    let CookedAsset::Mesh(mesh) = falx_build::cook::cook_builtin(uid)? else {
        return Err(Error(format!("expected builtin mesh {uid}")));
    };
    geometry_model(uid, &mesh.geometry_info())
}

#[cfg(test)]
thread_local! {
    // Full source captures, scene clones, TOML serializations, World rebuilds.
    pub(crate) static SCENE_WORK: std::cell::Cell<[usize;4]> = const {std::cell::Cell::new([0;4])};
}
#[cfg(test)]
pub(crate) fn count_scene_work(stage: usize) {
    let mut counts = SCENE_WORK.get();
    counts[stage] += 1;
    SCENE_WORK.set(counts);
}

/// Only source entities are owned here. The viewport, Play and UI instances have separate worlds.
#[derive(Debug)]
struct AuthoringWorld {
    ecs: EcsWorld,
    edit_schedule: InternedScheduleLabel,
    header: SceneToml,
    ids: BTreeMap<u32, Entity>,
    order: Vec<u32>,
    pending: bool,
}
impl AuthoringWorld {
    fn new(mut scene: SceneToml) -> Result<Self> {
        #[cfg(test)]
        count_scene_work(3);
        let rows = std::mem::take(&mut scene.entities);
        let mut ecs = EcsWorld::new();
        let mut schedule = Schedule::default();
        schedule.add_systems(apply_authoring_edits);
        let edit_schedule = schedule.label();
        ecs.add_schedule(schedule);
        let mut out = Self {
            ecs,
            edit_schedule,
            header: scene,
            ids: BTreeMap::new(),
            order: vec![],
            pending: false,
        };
        out.sync_records(rows, Vec::new())?;
        Ok(out)
    }
    fn snapshot(&self) -> Result<SceneToml> {
        #[cfg(test)]
        count_scene_work(0);
        let mut scene = self.header.clone();
        for id in &self.order {
            scene
                .entities
                .push(Record::capture(&self.ecs, self.ids[id])?);
        }
        Ok(scene)
    }
    // Move the two sets of records through the schedule. Return the prior
    // records to the undo stack without copying the component trees.
    fn sync_records(&mut self, rows: Vec<Record>, previous: Vec<Record>) -> Result<Vec<Record>> {
        self.ecs.insert_resource(AuthoringEdits {
            ids: std::mem::take(&mut self.ids),
            rows,
            previous,
            result: None,
        });
        self.ecs.run_schedule(self.edit_schedule);
        let edits = self.ecs.remove_resource::<AuthoringEdits>().unwrap();
        self.ids = edits.ids;
        edits.result.expect("authoring system ran")?;
        self.order.clear();
        self.order.extend(edits.rows.iter().map(|r| r.id));
        Ok(edits.previous)
    }
}

#[derive(Resource)]
struct AuthoringEdits {
    ids: BTreeMap<u32, Entity>,
    previous: Vec<Record>,
    rows: Vec<Record>,
    result: Option<Result<()>>,
}

fn apply_authoring_edits(ecs: &mut EcsWorld) {
    ecs.resource_scope::<AuthoringEdits, _>(|ecs, mut edits| {
        edits.result = Some(edits.apply(ecs));
    });
}

impl AuthoringEdits {
    fn apply(&mut self, ecs: &mut EcsWorld) -> Result<()> {
        let old: BTreeMap<_, _> = self.previous.iter().map(|e| (e.id, e)).collect();
        let incoming: BTreeMap<_, _> = self.rows.iter().map(|e| (e.id, e)).collect();
        let rebuild = old.len() != incoming.len()
            || self.rows.iter().any(|r| {
                old.get(&r.id).is_none_or(|x| {
                    x.components.get(Hierarchy::KEY) != r.components.get(Hierarchy::KEY)
                })
            });
        if rebuild {
            for e in self.ids.values() {
                ecs.entity_mut(*e).remove::<ChildOf>();
            }
            self.ids.retain(|id, e| {
                if incoming.contains_key(id) {
                    true
                } else {
                    ecs.despawn(*e);
                    false
                }
            });
            for id in incoming.keys() {
                self.ids
                    .entry(*id)
                    .or_insert_with(|| ecs.spawn_empty().id());
            }
        }
        for r in &self.rows {
            let entity = self.ids[&r.id];
            if let Some(previous) = old.get(&r.id) {
                for k in previous
                    .components
                    .keys()
                    .filter(|k| !r.components.contains_key(*k))
                {
                    (registry().get(k)?.remove)(ecs, entity);
                }
                for (key, data) in &r.components {
                    if previous.components.get(key) != Some(data) {
                        (registry().get(key)?.insert)(ecs, entity, data)?;
                    }
                }
            } else {
                r.install(ecs, entity)?;
            }
            if rebuild && let Some(parent) = r.require::<Hierarchy>()?.parent {
                ecs.entity_mut(entity).insert(ChildOf(self.ids[&parent]));
            }
        }
        Ok(())
    }
}

/// Directory-based Falx authoring project (`project.toml` + free `assets/` + `gameplay/` + `settings/` + `.falx/`).
/// Replaces legacy single-file `project.falx` snapshots.
#[derive(Debug)]
pub struct DirectoryProject {
    pub manifest: ProjectManifest,
    pub settings: RenderSettings,
    pub files: BTreeMap<String, Vec<u8>>,
    pub registry: AssetRegistry,
    pub active_scene: AssetUid,
    partial: bool,
    file_hashes: BTreeMap<String, String>,
    authoring: RefCell<Option<AuthoringWorld>>,
    revision: u64,
}

impl DirectoryProject {
    /// A bootstrap contains only a slice of the server's asset registry.
    pub(crate) fn is_partial(&self) -> bool {
        self.partial
    }

    pub fn new(name: &str) -> Self {
        let name = if name.trim().is_empty() {
            "MyGame"
        } else {
            name.trim()
        };
        let scene_uid = AssetUid::deterministic("falx.default", "/assets/scenes/main");
        let mat_cube_uid = AssetUid::deterministic("falx.default", "/assets/materials/accent");
        let mat_ground_uid = AssetUid::deterministic("falx.default", "/assets/materials/ground");

        let mat_cube = MaterialTomlV2 {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid: mat_cube_uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([
                (
                    "base_color".into(),
                    ParamValue::Vec4([0.33, 0.66, 0.87, 1.0]),
                ),
                ("metallic".into(), ParamValue::F32(0.15)),
                ("roughness".into(), ParamValue::F32(0.35)),
            ]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let mat_ground = MaterialTomlV2 {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid: mat_ground_uid,
            shader: Some(builtin_uids::lit_shader()),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([
                (
                    "base_color".into(),
                    ParamValue::Vec4([0.28, 0.31, 0.36, 1.0]),
                ),
                ("metallic".into(), ParamValue::F32(0.0)),
                ("roughness".into(), ParamValue::F32(0.78)),
            ]),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let scene = SceneToml::new(
            scene_uid,
            "Main Scene".into(),
            vec![
                SceneTemplate {
                    id: 1,
                    parent: None,
                    name: "Sun Light".into(),
                    position: [0.0, 6.0, 0.0],
                    rotation: [-0.85, 0.55, 0.0],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: Some(LightToml {
                        kind: LightKind::Directional,
                        color: [1.0, 0.96, 0.9],
                        intensity: 3.4,
                        range: 30.0,
                        inner_cone: 0.4,
                        outer_cone: 0.6,
                        cast_shadow: true,
                        shadow_bias: 0.0025,
                        source_radius: 0.,
                        rect_size: [1., 1.],
                        baked_diffuse: 0.,
                        flicker: 0.,
                    }),
                    camera: None,
                    environment: None,
                    animator: None,
                },
                SceneTemplate {
                    id: 2,
                    parent: None,
                    name: "Environment".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: Some(EnvironmentToml {
                        ibl: None,
                        skybox_intensity: 1.0,
                        ibl_intensity: 1.0,
                        ambient_color: [0.18, 0.22, 0.28],
                        ambient_intensity: 0.35,
                        probe: None,
                    }),
                    animator: None,
                },
                SceneTemplate {
                    id: 3,
                    parent: None,
                    name: "MainCamera".into(),
                    position: [4.2, 3.1, 6.4],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: Some(CameraToml {
                        eye: [4.2, 3.1, 6.4],
                        look_at: [0.0, 0.5, 0.0],
                        fov_y: std::f32::consts::FRAC_PI_4,
                        near: 0.1,
                        far: 200.0,
                        is_main: true,
                        exposure: 1.0,
                    }),
                    environment: None,
                    animator: None,
                },
                SceneTemplate {
                    id: 4,
                    parent: None,
                    name: "Cube".into(),
                    position: [0.0, 0.5, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: Some(new_renderer(
                        builtin_uids::cube_mesh(),
                        Some(mat_cube_uid),
                        true,
                    )),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                },
                SceneTemplate {
                    id: 5,
                    parent: None,
                    name: "Ground".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [12.0, 1.0, 12.0],
                    visible: true,
                    mesh_renderer: Some(new_renderer(
                        builtin_uids::plane_mesh(),
                        Some(mat_ground_uid),
                        false,
                    )),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                },
            ],
        );
        let manifest = ProjectManifest {
            name: name.to_owned(),
            engine_version: falx_build::project::ENGINE_PROJECT_VERSION.into(),
            entry_scene: scene_uid,
            editor_startup_scene: None,
            default_environment: None,
            default_font: None,
        };
        let settings = RenderSettings::default();
        let mut files = BTreeMap::new();
        files.insert("project.toml".into(), manifest.to_toml_bytes().unwrap());
        files.insert(
            "settings/render.toml".into(),
            settings.to_toml_bytes().unwrap(),
        );
        files.insert(
            "gameplay/.gitkeep".into(),
            b"# Place Rust gameplay files here. Each .rs file must define a public Behavior implementing Default and GameplayHost.\n".to_vec(),
        );
        files.insert(
            "assets/materials/accent.material.toml".into(),
            mat_cube.to_toml_bytes().unwrap(),
        );
        files.insert(
            "assets/materials/ground.material.toml".into(),
            mat_ground.to_toml_bytes().unwrap(),
        );
        files.insert(
            "assets/scenes/main.scene.toml".into(),
            scene.to_toml_bytes().unwrap(),
        );
        for uid in [
            builtin_uids::cube_mesh(),
            builtin_uids::plane_mesh(),
            builtin_uids::sphere_mesh(),
        ] {
            let model = builtin_model(uid).expect("valid builtin model");
            files.insert(
                model_path(uid),
                encode_model(&model).expect("builtin model"),
            );
        }
        Self::from_files(files).expect("default project valid")
    }

    pub fn from_files(mut files: BTreeMap<String, Vec<u8>>) -> Result<Self> {
        let manifest_bytes = files
            .get("project.toml")
            .ok_or_else(|| Error("project directory missing project.toml".into()))?;
        let manifest = ProjectManifest::parse(manifest_bytes)?;
        let settings = if let Some(sb) = files.get("settings/render.toml") {
            RenderSettings::parse(sb)?
        } else {
            RenderSettings::default()
        };
        let (registry, _) = scan_workspace(&mut files)?;
        ensure(
            registry.get(manifest.entry_scene).is_some(),
            &format!(
                "project.toml entry_scene {} not found under assets/",
                manifest.entry_scene
            ),
        )?;
        let startup = manifest.effective_editor_startup_scene();
        let active_scene = if registry
            .get(startup)
            .is_some_and(|r| r.kind == ResourceKind::Scene)
        {
            startup
        } else {
            manifest.entry_scene
        };
        let mut proj = Self {
            manifest,
            settings,
            files,
            registry,
            active_scene,
            partial: false,
            file_hashes: BTreeMap::new(),
            authoring: RefCell::new(None),
            revision: 0,
        };
        proj.collect_scan_hashes();
        proj.refresh_registry_file()?;
        Ok(proj)
    }

    /// Open the requested root document and its slice of the server index.
    pub fn from_bootstrap(
        mut registry: AssetRegistry,
        files: BTreeMap<String, Vec<u8>>,
    ) -> Result<Self> {
        let manifest_bytes = files
            .get("project.toml")
            .ok_or_else(|| Error("project bootstrap missing project.toml".into()))?;
        let manifest = ProjectManifest::parse(manifest_bytes)?;
        let settings = if let Some(sb) = files.get("settings/render.toml") {
            RenderSettings::parse(sb)?
        } else {
            RenderSettings::default()
        };
        ensure(
            registry.get(manifest.entry_scene).is_some(),
            &format!(
                "project.toml entry_scene {} not found in registry",
                manifest.entry_scene
            ),
        )?;
        let startup = manifest.effective_editor_startup_scene();
        let active_scene = if registry
            .get(startup)
            .is_some_and(|r| r.kind == ResourceKind::Scene)
        {
            startup
        } else {
            manifest.entry_scene
        };
        index_models(&mut registry, &files)?;
        let mut proj = Self {
            manifest,
            settings,
            files,
            registry,
            active_scene,
            partial: true,
            file_hashes: BTreeMap::new(),
            authoring: RefCell::new(None),
            revision: 0,
        };
        proj.refresh_file_hashes();
        proj.refresh_registry_file()?;
        Ok(proj)
    }

    /// Synchronizes the project's registry and optional lightweight text files from the backend
    /// after server-side operations (rescan, upload import, move, delete, sub-asset extract).
    pub fn sync_from_backend(
        &mut self,
        mut registry: AssetRegistry,
        files: Option<BTreeMap<String, Vec<u8>>>,
    ) -> Result<()> {
        if let Some(files) = files {
            // Bootstrap may fail at any point (including a render setting or an
            // invalid replacement scene). Keep the active World intact until
            // every incoming file needed for the switch has been validated.
            let mut next = Self::from_bootstrap(registry, files)?;
            if next.registry.get(self.active_scene).is_some() {
                next.active_scene = self.active_scene;
            }
            next.active_scene_toml()?;
            next.revision = self.revision;
            *self = next;
            return Ok(());
        }
        self.flush_scene()?;
        index_models(&mut registry, &self.files)?;
        self.registry = registry;
        if self.registry.get(self.active_scene).is_none()
            && self.registry.get(self.manifest.entry_scene).is_some()
        {
            self.active_scene = self.manifest.entry_scene;
        }
        self.refresh_file_hashes();
        self.refresh_registry_file()?;
        Ok(())
    }

    /// Apply one query or mutation result. Missing keys mean unread, not deleted.
    /// Return only paths whose baseline the editor should acknowledge.
    pub fn merge_backend(
        &mut self,
        mut delta: AssetRegistry,
        removed: &[AssetUid],
        incoming: BTreeMap<String, Vec<u8>>,
        pending: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        let mut next = self.registry.clone();
        // A late catalog page can contain an older source hash or a record
        // whose creation was undone after the last save.
        delta
            .records
            .retain(|_, r| !r.kind.is_volume() || !pending.contains(&r.source_file));
        let mut old_paths = BTreeSet::new();
        for &uid in removed {
            if next.models.remove(&uid).is_some() {
                next.model_hashes.remove(&uid);
                old_paths.insert(model_path(uid));
            }
        }
        next.models.extend(delta.models);
        next.model_hashes.extend(delta.model_hashes);
        if !delta.volume.is_empty() {
            next.volume = delta.volume;
        }
        // Release old names before installing replacements (including path swaps).
        for id in removed.iter().chain(delta.records.keys()) {
            if let Some(old) = next.records.remove(id) {
                next.path_to_uid.remove(old.package_path.as_str());
                old_paths.insert(old.source_file);
                old_paths.extend(old.meta_file);
            }
        }
        for record in delta.records.into_values() {
            next.insert(record)?;
        }
        ensure(
            !removed.contains(&self.active_scene) || next.get(self.active_scene).is_some(),
            "cannot remove the active scene",
        )?;
        for rec in next.records.values() {
            old_paths.remove(&rec.source_file);
            if let Some(meta) = &rec.meta_file {
                old_paths.remove(meta);
            }
        }
        ensure(
            old_paths.is_disjoint(pending),
            "无法移动或删除有未保存修改的文件",
        )?;
        let incoming: BTreeMap<_, _> = incoming
            .into_iter()
            .filter(|(path, _)| !pending.contains(path))
            .collect();
        index_models(&mut next, &incoming)?;
        let manifest = incoming
            .get("project.toml")
            .map(|bytes| ProjectManifest::parse(bytes))
            .transpose()?;
        let settings = incoming
            .get("settings/render.toml")
            .map(|bytes| RenderSettings::parse(bytes))
            .transpose()?;
        // A nested Map may have been opened by UID without fetching its source.
        if let Some(scene) = next.get(self.active_scene).map(|rec| &rec.source_file)
            && let Some(bytes) = incoming.get(scene)
        {
            let source = SceneToml::parse(scene, bytes)?;
            ensure(
                source.uid == self.active_scene,
                "scene UID does not match registry",
            )?;
            source.editor_scene()?;
        }
        self.registry = next;
        if let Some(manifest) = manifest {
            self.manifest = manifest;
        }
        if let Some(settings) = settings {
            self.settings = settings;
        }
        for path in &old_paths {
            self.remove_file(path);
        }
        for (path, bytes) in incoming {
            if self.files.get(&path) != Some(&bytes) {
                self.set_file(path.clone(), bytes);
            }
            old_paths.insert(path);
        }
        self.refresh_registry_file()?;
        Ok(old_paths)
    }

    pub fn rescan(&mut self) -> Result<Vec<String>> {
        self.flush_scene()?;
        if self.partial {
            // Local create/edit operations may only re-index owned source documents.
            // Scanning a partial checkout would invent sidecars and lose remote UIDs.
            let mut sources: BTreeMap<_, _> = self
                .files
                .iter()
                .filter(|(path, _)| path.starts_with("assets/") && path.ends_with(".toml"))
                .map(|(path, bytes)| (path.clone(), bytes.clone()))
                .collect();
            let (delta, _) = scan_workspace(&mut sources)?;
            self.merge_backend(delta, &[], BTreeMap::new(), &BTreeSet::new())?;
            self.refresh_file_hashes();
            return Ok(vec![]);
        }
        let (registry, created) = scan_workspace(&mut self.files)?;
        crate::service::volume::validate_project(&registry, |path| {
            self.files
                .get(path)
                .cloned()
                .ok_or_else(|| Error(format!("missing {path}")))
        })?;
        self.registry = registry;
        self.collect_scan_hashes();
        self.refresh_registry_file()?;
        Ok(created)
    }

    /// A fresh registry already contains the SHA-256 prefixes of the large
    /// sources. Materials and HDR environments with probes have dependency
    /// hashes, which must not be used as the digest of the individual file.
    fn collect_scan_hashes(&mut self) {
        let hashes: BTreeMap<_, _> = self
            .registry
            .records
            .values()
            .filter(|r| {
                !r.is_builtin
                    && r.kind != ResourceKind::Material
                    && !(r.kind == ResourceKind::Ibl
                        && falx_build::ibl::companion_paths(&r.source_file)
                            .iter()
                            .any(|p| self.files.contains_key(p)))
            })
            .map(|r| (r.source_file.as_str(), &r.source_hash))
            .collect();
        self.file_hashes = self
            .files
            .iter()
            .filter(|(path, _)| !path.starts_with(".falx/"))
            .map(|(path, bytes)| {
                let digest = hashes
                    .get(path.as_str())
                    .map_or_else(|| hex_encode(&sha256(bytes)[..16]), |hash| (*hash).clone());
                (path.clone(), digest)
            })
            .collect();
    }

    pub fn refresh_file_hashes(&mut self) {
        self.file_hashes = self
            .files
            .iter()
            .filter(|(k, _)| !k.starts_with(".falx/"))
            .map(|(k, v)| (k.clone(), hex_encode(&sha256(v)[..16])))
            .collect();
    }

    pub fn set_file(&mut self, path: String, bytes: Vec<u8>) {
        if path.ends_with(".scene.toml") && self.active_scene_path().is_ok_and(|p| p == path) {
            *self.authoring.get_mut() = None;
        }
        if !path.starts_with(".falx/") {
            let hash = hex_encode(&sha256(&bytes)[..16]);
            self.file_hashes.insert(path.clone(), hash);
        }
        self.files.insert(path, bytes);
    }

    pub fn remove_file(&mut self, path: &str) -> Option<Vec<u8>> {
        self.file_hashes.remove(path);
        self.files.remove(path)
    }

    pub fn file_hash(&self, path: &str) -> Option<&str> {
        self.file_hashes.get(path).map(String::as_str)
    }

    /// Updates a single native TOML asset file (`.scene.toml`, `.material.toml`, etc.) in place,
    /// refreshing only its cached file hash and single `AssetRegistry` record without rescanning
    /// the entire workspace.
    pub fn update_native_asset_file(
        &mut self,
        uid: AssetUid,
        path: String,
        bytes: Vec<u8>,
    ) -> Result<()> {
        let hash = hex_encode(&sha256(&bytes)[..16]);
        self.file_hashes.insert(path.clone(), hash.clone());
        self.files.insert(path, bytes);
        if let Some(rec) = self.registry.records.get_mut(&uid) {
            rec.source_hash = hash;
        }
        self.refresh_registry_file()?;
        Ok(())
    }

    pub fn refresh_registry_file(&mut self) -> Result<()> {
        let bytes = self.registry.to_json_bytes()?;
        self.files.insert(".falx/registry.json".into(), bytes);
        Ok(())
    }

    pub fn active_scene_path(&self) -> Result<String> {
        self.registry
            .get(self.active_scene)
            .map(|r| r.source_file.clone())
            .ok_or_else(|| {
                Error(format!(
                    "active scene {} missing from registry",
                    self.active_scene
                ))
            })
    }

    fn load_authoring(&self, uid: AssetUid) -> Result<AuthoringWorld> {
        let path = &self
            .registry
            .get(uid)
            .ok_or_else(|| Error(format!("scene {uid} missing")))?
            .source_file;
        let bytes = self
            .files
            .get(path)
            .ok_or_else(|| Error(format!("missing scene file {path}")))?;
        let scene = SceneToml::parse(path, bytes)?;
        ensure(scene.uid == uid, "scene UID does not match registry")?;
        scene.editor_scene()?;
        AuthoringWorld::new(scene)
    }
    pub fn switch_scene(&mut self, uid: AssetUid) -> Result<()> {
        if uid == self.active_scene {
            return self.active_scene_toml().map(|_| ());
        }
        let next = self.load_authoring(uid)?;
        self.flush_scene()?;
        self.active_scene = uid;
        *self.authoring.get_mut() = Some(next);
        Ok(())
    }
    /// Full projects already index model files. Partial projects receive just the
    /// model documents referenced by an open scene or requested by the editor.
    pub(crate) fn model(&self, uid: AssetUid) -> Result<Option<MeshDefinition>> {
        if let Some(model) = self.registry.model(uid) {
            return Ok(Some(model.clone()));
        }
        if self.partial
            && [
                builtin_uids::cube_mesh(),
                builtin_uids::plane_mesh(),
                builtin_uids::sphere_mesh(),
            ]
            .contains(&uid)
        {
            return builtin_model(uid).map(Some);
        }
        Ok(None)
    }

    /// Only the display copy is resolved to draw geometry. AuthoringWorld, undo
    /// snapshots, and the persisted scene always retain logical model UIDs.
    pub(crate) fn preview_scene(&self) -> Result<SceneAsset> {
        let mut scene = self.active_scene_toml()?.editor_scene()?;
        project_scene(&mut scene, |uid| self.model(uid))?;
        Ok(scene)
    }

    pub fn active_scene_toml(&self) -> Result<SceneToml> {
        let mut live = self.authoring.borrow_mut();
        if live
            .as_ref()
            .is_none_or(|w| w.header.uid != self.active_scene)
        {
            *live = Some(self.load_authoring(self.active_scene)?);
        }
        live.as_ref().unwrap().snapshot()
    }
    pub(crate) fn apply_scene(
        &mut self,
        mut before: SceneToml,
        mut scene: SceneToml,
        revision: Option<String>,
    ) -> Result<SceneToml> {
        let path = self.active_scene_path()?;
        ensure(scene.uid == self.active_scene, "editing inactive scene")?;
        let live = self
            .authoring
            .get_mut()
            .as_mut()
            .ok_or_else(|| Error("missing edit World".into()))?;
        before.entities = live.sync_records(
            std::mem::take(&mut scene.entities),
            std::mem::take(&mut before.entities),
        )?;
        live.header = scene;
        live.pending = true;
        self.revision += 1;
        self.file_hashes.insert(
            path,
            revision.unwrap_or_else(|| format!("edited:{}", self.revision)),
        );
        Ok(before)
    }
    /// Only save, export and file operations need a TOML representation.
    pub fn flush_scene(&mut self) -> Result<()> {
        if !self.authoring.get_mut().as_ref().is_some_and(|w| w.pending) {
            return Ok(());
        }
        let path = self.active_scene_path()?;
        #[cfg(test)]
        count_scene_work(2);
        let scene = self.active_scene_toml()?;
        let mut index = self.registry.clone();
        index.index_volume_scene(&scene)?;
        let bytes = if !self.partial && !index.volume_scenes.is_empty() {
            scene.to_toml_bytes_with_registry(&index, |p| {
                self.files
                    .get(p)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing {p}")))
            })?
        } else {
            scene.to_toml_bytes()?
        };
        self.registry.volume_scenes = index.volume_scenes;
        self.update_native_asset_file(self.active_scene, path, bytes)?;
        self.authoring.get_mut().as_mut().unwrap().pending = false;
        Ok(())
    }
    /// Authoring file content hashes (excluding `.falx/` derived artifacts) used for dirty tracking
    /// and incremental backend persistence. Backed by the incremental `file_hashes` cache.
    pub fn authoring_hashes(&self) -> BTreeMap<String, String> {
        self.file_hashes.clone()
    }

    /// Encodes all authoring files (excluding `.falx/cache/` and `.falx/thumbnails/`) into a standard stored-ZIP archive.
    pub fn to_zip_bytes(&mut self) -> Result<Vec<u8>> {
        self.flush_scene()?;
        let files: Vec<(&str, &[u8])> = self
            .files
            .iter()
            .filter(|(k, _)| !k.starts_with(".falx/cache/") && !k.starts_with(".falx/thumbnails/"))
            .map(|(k, v)| (k.as_str(), v.as_slice()))
            .collect();
        Ok(encode_stored_zip(&files))
    }

    /// Imports a directory project from a standard stored-ZIP archive.
    pub fn from_zip_bytes(bytes: &[u8]) -> Result<Self> {
        let files = decode_stored_zip(bytes)?;
        Self::from_files(files)
    }
}

pub fn json_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// Pure-Rust zero-dependency ZIP writer (Store method 0) compatible with native and Wasm32.
pub fn encode_stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for &(name, data) in files {
        let offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let size = data.len() as u32;
        let name_b = name.as_bytes();
        // Local file header
        out.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        out.extend_from_slice(&20_u16.to_le_bytes());
        out.extend_from_slice(&0x0800_u16.to_le_bytes()); // UTF-8
        out.extend_from_slice(&0_u16.to_le_bytes()); // Stored
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0_u16.to_le_bytes());
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);
        // Central directory header
        central.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&20_u16.to_le_bytes());
        central.extend_from_slice(&0x0800_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u16.to_le_bytes());
        central.extend_from_slice(&0_u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    // EOCD
    out.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&(files.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0_u16.to_le_bytes());
    out
}

pub fn decode_stored_zip(bytes: &[u8]) -> Result<BTreeMap<String, Vec<u8>>> {
    let mut files = BTreeMap::new();
    let mut pos = 0_usize;
    while pos + 4 <= bytes.len() {
        let sig = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
        if sig == 0x0201_4b50 || sig == 0x0605_4b50 {
            break;
        }
        ensure(
            sig == 0x0403_4b50 && pos + 30 <= bytes.len(),
            "invalid zip archive",
        )?;
        let method = u16::from_le_bytes(bytes[pos + 8..pos + 10].try_into().unwrap());
        ensure(method == 0, "project zip must use stored entries")?;
        let size = u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(bytes[pos + 26..pos + 28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(bytes[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let name_start = pos + 30;
        let data_start = name_start + name_len + extra_len;
        let data_end = data_start
            .checked_add(size)
            .ok_or_else(|| Error("zip entry overflow".into()))?;
        ensure(data_end <= bytes.len(), "truncated zip entry")?;
        let name = std::str::from_utf8(&bytes[name_start..name_start + name_len])
            .map_err(|_| Error("invalid UTF-8 zip path".into()))?
            .replace('\\', "/");
        if !name.ends_with('/') {
            falx_runtime::filesystem::validate_path(&name)?;
            files.insert(name, bytes[data_start..data_end].to_vec());
        }
        pos = data_end;
    }
    ensure(!files.is_empty(), "empty zip archive")?;
    Ok(files)
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod partial_tests {
    use super::*;

    #[test]
    fn volume_rescan_replaces_gameplay_descriptions_even_when_last_type_disappears() {
        let mut project = DirectoryProject::new("volume");
        let path = "gameplay/forest.rs";
        for version in [1, 2] {
            let source = format!(
                r#"// @volume Forest {{"key":{{"native":"game.forest"}},"version":{version},"fields":[]}}
#[falx(profile, key = "game.forest", version = {version})]
pub struct Forest {{}}
"#
            );
            project.set_file(path.into(), source.into_bytes());
            project.rescan().unwrap();
            assert_eq!(project.registry.volume.definitions.len(), 1);
            assert_eq!(project.registry.volume.definitions[0].version, version);
        }
        let mut partial =
            DirectoryProject::from_bootstrap(project.registry.clone(), project.files.clone())
                .unwrap();
        partial.rescan().unwrap();
        assert_eq!(partial.registry.volume.definitions.len(), 1);
        project.remove_file(path);
        project.rescan().unwrap();
        assert!(project.registry.volume.is_empty());
    }

    #[test]
    fn snapshot_reads_live_camera_and_omits_preview_output() {
        use falx_runtime::{
            foundation::{PipelineId, TargetId},
            scene::Camera,
        };
        let mut project = DirectoryProject::new("camera snapshot");
        let initial = project.active_scene_toml().unwrap();
        let camera = |scene: &SceneToml| {
            scene
                .entities
                .iter()
                .find(|r| r.id == 3)
                .unwrap()
                .require::<CameraToml>()
                .unwrap()
        };
        let mut expected = camera(&initial);
        expected.exposure = 1.75;
        // Change the live ECS value through a System, bypassing the file editing API.
        let live = project.authoring.get_mut().as_mut().unwrap();
        let entity = live.ids[&3];
        let mut preview = Schedule::default();
        preview.add_systems(move |world: &mut EcsWorld| {
            let mut camera = world.get_mut::<Camera>(entity).unwrap();
            camera.pipeline = PipelineId(77);
            camera.target = TargetId(92);
            camera.exposure = 1.75;
        });
        preview.run(&mut live.ecs);
        live.pending = true;
        let snapshot = project.active_scene_toml().unwrap();
        assert_eq!(camera(&snapshot), expected);
        let row = snapshot.entities.iter().find(|r| r.id == 3).unwrap();
        assert!(row.components[CameraToml::KEY].get("pipeline").is_none());
        assert!(row.components[CameraToml::KEY].get("target").is_none());
        project.flush_scene().unwrap();
        let reopened = DirectoryProject::from_files(project.files).unwrap();
        assert_eq!(camera(&reopened.active_scene_toml().unwrap()), expected);
        let live = reopened.authoring.borrow();
        let live = live.as_ref().unwrap();
        let restored = live.ecs.get::<Camera>(live.ids[&3]).unwrap();
        assert_ne!(restored.pipeline, PipelineId(77));
        assert_ne!(restored.target, TargetId(92));
    }

    #[test]
    fn partial_document_merge_preserves_local_operations_and_unread_assets() {
        let mut seed = DirectoryProject::new("partial");
        let path = seed.active_scene_path().unwrap();
        let material_path = "assets/materials/ground.material.toml";
        let material = seed.files.remove(material_path).unwrap();
        let mut project = DirectoryProject::from_bootstrap(seed.registry, seed.files).unwrap();
        let before = project.files[&path].clone();
        let original = project.active_scene_toml().unwrap();
        let mut edited = original.clone();
        edited.name = "Local".into();
        project.apply_scene(original, edited, None).unwrap();
        let pending = BTreeSet::from([path.clone()]);
        let loaded = project
            .merge_backend(
                AssetRegistry::default(),
                &[],
                BTreeMap::from([
                    (path.clone(), before),
                    (material_path.to_string(), material),
                ]),
                &pending,
            )
            .unwrap();
        assert!(loaded.contains(material_path));
        assert!(!loaded.contains(&path));
        assert_eq!(project.active_scene_toml().unwrap().name, "Local");
        let count = project.registry.records.len();
        assert!(
            project
                .merge_backend(
                    AssetRegistry::default(),
                    &[project.active_scene],
                    BTreeMap::new(),
                    &pending,
                )
                .is_err()
        );
        assert_eq!(project.registry.records.len(), count);
        project.rescan().unwrap();
        assert_eq!(project.active_scene_toml().unwrap().name, "Local");
        assert_eq!(project.registry.records.len(), count);
    }

    #[test]
    fn non_scene_editor_startup_uses_game_entry() {
        let mut seed = DirectoryProject::new("fallback");
        let entry = seed.manifest.entry_scene;
        seed.manifest.editor_startup_scene = Some(builtin_uids::lit_shader());
        seed.files.insert(
            "project.toml".into(),
            seed.manifest.to_toml_bytes().unwrap(),
        );
        let proj = DirectoryProject::from_bootstrap(seed.registry, seed.files).unwrap();
        assert_eq!(proj.active_scene, entry);
    }
}
