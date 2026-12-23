use falx_build::{
    project::{
        CameraToml, EnvironmentToml, LightToml, MaterialToml, MeshRendererToml, ProjectManifest,
        RenderSettings, SceneTemplate, SceneToml,
    },
    registry::{AssetRegistry, scan_workspace},
};
use falx_runtime::{
    fileloader::{
        cooked::LightKind,
        uid::{AssetUid, builtin_uids},
    },
    foundation::{
        Error, Result,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use std::collections::BTreeMap;

use falx_runtime::ecs::{
    ChildOf, EcsWorld, Entity,
    document::{FalxComponent, Record, registry},
    fields::Hierarchy,
};
use std::cell::RefCell;

/// Only source entities are owned here. The viewport, Play and UI instances have separate worlds.
#[derive(Debug)]
struct AuthoringWorld {
    ecs: EcsWorld,
    header: SceneToml,
    ids: BTreeMap<u32, Entity>,
    order: Vec<u32>,
    pending: bool,
}
impl AuthoringWorld {
    fn new(scene: &SceneToml) -> Result<Self> {
        let mut header = scene.clone();
        header.entities.clear();
        let mut out = Self {
            ecs: EcsWorld::new(),
            header,
            ids: BTreeMap::new(),
            order: vec![],
            pending: false,
        };
        out.apply(scene, None)?;
        Ok(out)
    }
    fn snapshot(&self) -> Result<SceneToml> {
        let mut scene = self.header.clone();
        for id in &self.order {
            scene
                .entities
                .push(Record::capture(&self.ecs, self.ids[id])?);
        }
        Ok(scene)
    }
    fn apply(&mut self, scene: &SceneToml, prev: Option<&SceneToml>) -> Result<()> {
        let old: BTreeMap<_, _> = prev
            .into_iter()
            .flat_map(|s| s.entities.iter().map(|e| (e.id, e)))
            .collect();
        let incoming: BTreeMap<_, _> = scene.entities.iter().map(|e| (e.id, e)).collect();
        let rebuild = old.len() != incoming.len()
            || scene.entities.iter().any(|r| {
                old.get(&r.id).is_none_or(|x| {
                    x.components.get(Hierarchy::KEY) != r.components.get(Hierarchy::KEY)
                })
            });
        if rebuild {
            for e in self.ids.values() {
                self.ecs.entity_mut(*e).remove::<ChildOf>();
            }
            self.ids.retain(|id, e| {
                if incoming.contains_key(id) {
                    true
                } else {
                    self.ecs.despawn(*e);
                    false
                }
            });
            for id in incoming.keys() {
                self.ids
                    .entry(*id)
                    .or_insert_with(|| self.ecs.spawn_empty().id());
            }
        }
        for r in &scene.entities {
            let entity = self.ids[&r.id];
            if let Some(previous) = old.get(&r.id) {
                for k in previous
                    .components
                    .keys()
                    .filter(|k| !r.components.contains_key(*k))
                {
                    (registry().get(k)?.remove)(&mut self.ecs, entity);
                }
                for (key, data) in &r.components {
                    if previous.components.get(key) != Some(data) {
                        (registry().get(key)?.insert)(&mut self.ecs, entity, data)?;
                    }
                }
            } else {
                r.install(&mut self.ecs, entity)?;
            }
            if rebuild && let Some(parent) = r.require::<Hierarchy>()?.parent {
                self.ecs
                    .entity_mut(entity)
                    .insert(ChildOf(self.ids[&parent]));
            }
        }
        self.header.next_id = scene.next_id;
        self.header.name = scene.name.clone();
        self.order = scene.entities.iter().map(|r| r.id).collect();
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
    file_hashes: BTreeMap<String, String>,
    authoring: RefCell<Option<AuthoringWorld>>,
    revision: u64,
}

impl DirectoryProject {
    pub fn new(name: &str) -> Self {
        let name = if name.trim().is_empty() {
            "MyGame"
        } else {
            name.trim()
        };
        let scene_uid = AssetUid::deterministic("falx.default", "/assets/scenes/main");
        let mat_cube_uid = AssetUid::deterministic("falx.default", "/assets/materials/accent");
        let mat_ground_uid = AssetUid::deterministic("falx.default", "/assets/materials/ground");

        let mat_cube = MaterialToml {
            pbr: None,
            uid: mat_cube_uid,
            shader: builtin_uids::lit_shader(),
            base_color: [0.33, 0.66, 0.87, 1.0],
            emissive_factor: [0.0; 3],
            metallic: 0.15,
            roughness: 0.35,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_mode: Default::default(),
            alpha_cutoff: 0.5,
            double_sided: false,
            uv_transform: [1., 1., 0., 0.],
            sheen: 0.,
            translucency: 0.,
            clearcoat: 0.,
            coat_roughness: 0.22,
            emissive_animation: None,
            detail: None,
            transmission: None,
            base_color_texture: None,
            normal_texture: None,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
        };
        let mat_ground = MaterialToml {
            pbr: None,
            uid: mat_ground_uid,
            shader: builtin_uids::lit_shader(),
            base_color: [0.28, 0.31, 0.36, 1.0],
            emissive_factor: [0.0; 3],
            metallic: 0.0,
            roughness: 0.78,
            normal_scale: 1.0,
            occlusion_strength: 1.0,
            alpha_mode: Default::default(),
            alpha_cutoff: 0.5,
            double_sided: false,
            uv_transform: [1., 1., 0., 0.],
            sheen: 0.,
            translucency: 0.,
            clearcoat: 0.,
            coat_roughness: 0.22,
            emissive_animation: None,
            detail: None,
            transmission: None,
            base_color_texture: None,
            normal_texture: None,
            metallic_roughness_texture: None,
            occlusion_texture: None,
            emissive_texture: None,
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
                    mesh_renderer: Some(MeshRendererToml {
                        mesh: builtin_uids::cube_mesh(),
                        materials: vec![Some(mat_cube_uid)],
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
                },
                SceneTemplate {
                    id: 5,
                    parent: None,
                    name: "Ground".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [12.0, 1.0, 12.0],
                    visible: true,
                    mesh_renderer: Some(MeshRendererToml {
                        mesh: builtin_uids::plane_mesh(),
                        materials: vec![Some(mat_ground_uid)],
                        cast_shadow: false,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
                        render_layer_mask: 1,
                    }),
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
        let active_scene = if registry.get(startup).is_some() {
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
            file_hashes: BTreeMap::new(),
            authoring: RefCell::new(None),
            revision: 0,
        };
        proj.collect_scan_hashes();
        proj.refresh_registry_file()?;
        Ok(proj)
    }

    /// Lightweight bootstrap constructor used by the pure-Web editor: accepts the backend's
    /// authoritative `AssetRegistry` plus lightweight text authoring files (`.toml`, `.meta`,
    /// `settings/views.json`) with ZERO raw binary assets (`.png`/`.jpg`/`.hdr`/`.glb`).
    pub fn from_bootstrap(
        registry: AssetRegistry,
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
        let active_scene = if registry.get(startup).is_some() {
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
        registry: AssetRegistry,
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

    pub fn rescan(&mut self) -> Result<Vec<String>> {
        self.flush_scene()?;
        let (registry, created) = scan_workspace(&mut self.files)?;
        self.registry = registry;
        self.collect_scan_hashes();
        self.refresh_registry_file()?;
        Ok(created)
    }

    /// A fresh registry already contains the SHA-256 prefixes of the large
    /// sources. Only sidecars and files outside the registry need hashing.
    fn collect_scan_hashes(&mut self) {
        let hashes: BTreeMap<_, _> = self
            .registry
            .records
            .values()
            .filter(|r| !r.is_builtin)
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
        AuthoringWorld::new(&scene)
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
        before: &SceneToml,
        scene: &SceneToml,
        revision: Option<String>,
    ) -> Result<()> {
        let path = self.active_scene_path()?;
        ensure(scene.uid == self.active_scene, "editing inactive scene")?;
        let live = self
            .authoring
            .get_mut()
            .as_mut()
            .ok_or_else(|| Error("missing edit World".into()))?;
        live.apply(scene, Some(before))?;
        live.pending = true;
        self.revision += 1;
        self.file_hashes.insert(
            path,
            revision.unwrap_or_else(|| format!("edited:{}", self.revision)),
        );
        Ok(())
    }
    /// Only save, export and file operations need a TOML representation.
    pub fn flush_scene(&mut self) -> Result<()> {
        if !self.authoring.get_mut().as_ref().is_some_and(|w| w.pending) {
            return Ok(());
        }
        let path = self.active_scene_path()?;
        let bytes = self.active_scene_toml()?.to_toml_bytes()?;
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
