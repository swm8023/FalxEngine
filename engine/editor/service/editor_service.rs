use crate::asset_ops;
use crate::project::DirectoryProject;
use falx_build::{
    meta::{CookPlatform, TextureMeta},
    project::{
        AnimatorToml, CameraToml, EnvironmentToml, LightToml, MaterialToml, MeshRendererToml,
        SceneEntityToml,
    },
};
use falx_runtime::{
    fileloader::{
        cooked::{CookedAsset, LightKind},
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{
        CameraPose, Error, Result, Transform,
        binary::{hex_encode, sha256},
        ensure,
    },
};
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};

#[derive(Clone, Debug, Serialize)]
pub struct PendingFileSync {
    pub writes: Vec<String>,
    pub deletes: Vec<String>,
}

pub struct Editor {
    pub project: DirectoryProject,
    undo: VecDeque<DirectoryProject>,
    redo: Vec<DirectoryProject>,
    saved_hashes: BTreeMap<String, String>,
}

impl Editor {
    pub fn new(project: DirectoryProject) -> Self {
        Self {
            project,
            undo: VecDeque::new(),
            redo: Vec::new(),
            saved_hashes: BTreeMap::new(),
        }
    }

    pub fn dirty(&self) -> bool {
        self.project.authoring_hashes() != self.saved_hashes
    }

    pub fn acknowledge_save(&mut self) {
        self.saved_hashes = self.project.authoring_hashes();
    }

    /// Computes incremental file writes and deletes relative to last acknowledged save snapshot.
    pub fn pending_file_sync(&self) -> PendingFileSync {
        let current = self.project.authoring_hashes();
        let mut writes = Vec::new();
        for (path, hash) in &current {
            if self.saved_hashes.get(path) != Some(hash) {
                writes.push(path.clone());
            }
        }
        let mut deletes = Vec::new();
        for path in self.saved_hashes.keys() {
            if !current.contains_key(path) {
                deletes.push(path.clone());
            }
        }
        PendingFileSync { writes, deletes }
    }

    pub fn transaction<T>(
        &mut self,
        change: impl FnOnce(&mut DirectoryProject) -> Result<T>,
    ) -> Result<T> {
        let mut next = self.project.clone();
        let result = change(&mut next)?;
        let before_hashes = self.project.authoring_hashes();
        let after_hashes = next.authoring_hashes();
        if before_hashes != after_hashes || self.project.active_scene != next.active_scene {
            if self.undo.len() == 64 {
                self.undo.pop_front();
            }
            self.undo
                .push_back(std::mem::replace(&mut self.project, next));
            self.redo.clear();
        } else {
            self.project = next;
        }
        Ok(result)
    }

    pub fn undo(&mut self) {
        if let Some(prev) = self.undo.pop_back() {
            self.redo.push(std::mem::replace(&mut self.project, prev));
        }
    }

    pub fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo
                .push_back(std::mem::replace(&mut self.project, next));
        }
    }

    pub fn add_entity(
        &mut self,
        kind: &str,
        parent: Option<u32>,
        asset_uid: Option<AssetUid>,
    ) -> Result<u32> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            if let Some(pid) = parent {
                ensure(
                    scene.entities.iter().any(|e| e.id == pid),
                    "parent entity not found",
                )?;
            }
            let id = scene
                .entities
                .iter()
                .map(|e| e.id)
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or_else(|| Error("entity id exhausted".into()))?;

            let mut entity = SceneEntityToml {
                id,
                parent,
                name: format!("Entity {id}"),
                position: [0.0, 0.5, 0.0],
                rotation: [0.0; 3],
                scale: [1.0; 3],
                visible: true,
                mesh_renderer: None,
                light: None,
                camera: None,
                environment: None,
                animator: None,
            };

            match kind {
                "cube" => {
                    entity.name = format!("Cube {id}");
                    entity.mesh_renderer = Some(MeshRendererToml {
                        mesh: builtin_uids::cube_mesh(),
                        materials: vec![Some(builtin_uids::default_material())],
                        cast_shadow: true,
                        receive_shadow: true,
                    });
                }
                "plane" => {
                    entity.name = format!("Plane {id}");
                    entity.position = [0.0, 0.0, 0.0];
                    entity.scale = [6.0, 1.0, 6.0];
                    entity.mesh_renderer = Some(MeshRendererToml {
                        mesh: builtin_uids::plane_mesh(),
                        materials: vec![Some(builtin_uids::default_material())],
                        cast_shadow: false,
                        receive_shadow: true,
                    });
                }
                "sphere" => {
                    entity.name = format!("Sphere {id}");
                    entity.mesh_renderer = Some(MeshRendererToml {
                        mesh: builtin_uids::sphere_mesh(),
                        materials: vec![Some(builtin_uids::default_material())],
                        cast_shadow: true,
                        receive_shadow: true,
                    });
                }
                "mesh" => {
                    let uid =
                        asset_uid.ok_or_else(|| Error("mesh entity requires asset uid".into()))?;
                    let rec = p
                        .registry
                        .get(uid)
                        .ok_or_else(|| Error("mesh asset not found".into()))?;
                    let label = rec
                        .package_path
                        .as_str()
                        .rsplit('/')
                        .next()
                        .unwrap_or("Model");
                    entity.name = format!("{label} {id}");
                    entity.position = [0.0, 0.0, 0.0];
                    entity.mesh_renderer = Some(MeshRendererToml {
                        mesh: uid,
                        materials: Vec::new(),
                        cast_shadow: true,
                        receive_shadow: true,
                    });
                }
                "directional_light" => {
                    entity.name = format!("Directional Light {id}");
                    entity.position = [0.0, 5.0, 0.0];
                    entity.rotation = [-0.8, 0.5, 0.0];
                    entity.light = Some(LightToml {
                        kind: LightKind::Directional,
                        color: [1.0, 0.96, 0.9],
                        intensity: 3.0,
                        range: 30.0,
                        inner_cone: 0.4,
                        outer_cone: 0.6,
                        cast_shadow: true,
                        shadow_bias: 0.0025,
                    });
                }
                "point_light" => {
                    entity.name = format!("Point Light {id}");
                    entity.position = [2.0, 2.5, 2.0];
                    entity.light = Some(LightToml {
                        kind: LightKind::Point,
                        color: [1.0, 0.85, 0.65],
                        intensity: 6.0,
                        range: 12.0,
                        inner_cone: 0.4,
                        outer_cone: 0.6,
                        cast_shadow: false,
                        shadow_bias: 0.002,
                    });
                }
                "spot_light" => {
                    entity.name = format!("Spot Light {id}");
                    entity.position = [-2.0, 3.5, 2.0];
                    entity.rotation = [-0.9, -0.5, 0.0];
                    entity.light = Some(LightToml {
                        kind: LightKind::Spot,
                        color: [0.8, 0.9, 1.0],
                        intensity: 10.0,
                        range: 18.0,
                        inner_cone: 0.35,
                        outer_cone: 0.65,
                        cast_shadow: false,
                        shadow_bias: 0.002,
                    });
                }
                "empty" => {
                    entity.name = format!("Group {id}");
                    entity.position = [0.0; 3];
                }
                other => return Err(Error(format!("unknown entity kind {other}"))),
            }

            scene.entities.push(entity);
            p.write_active_scene(&scene)?;
            Ok(id)
        })
    }

    pub fn remove_entity(&mut self, id: u32) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            ensure(
                scene.entities.iter().any(|e| e.id == id),
                "entity not found",
            )?;
            // Cascade delete descendants
            let mut to_remove = vec![id];
            let mut i = 0;
            while i < to_remove.len() {
                let cur = to_remove[i];
                i += 1;
                for e in &scene.entities {
                    if e.parent == Some(cur) && !to_remove.contains(&e.id) {
                        to_remove.push(e.id);
                    }
                }
            }
            scene.entities.retain(|e| !to_remove.contains(&e.id));
            p.write_active_scene(&scene)
        })
    }

    pub fn duplicate_entity(&mut self, id: u32) -> Result<u32> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            ensure(
                scene.entities.iter().any(|e| e.id == id),
                "entity not found",
            )?;
            // Collect subtree in parent-before-child BFS order
            let mut order = vec![id];
            let mut cursor = 0;
            while cursor < order.len() {
                let cur = order[cursor];
                cursor += 1;
                for e in &scene.entities {
                    if e.parent == Some(cur) && !order.contains(&e.id) {
                        order.push(e.id);
                    }
                }
            }
            let mut next_id = scene.entities.iter().map(|e| e.id).max().unwrap_or(0);
            let mut id_map = BTreeMap::new();
            for &old_id in &order {
                next_id = next_id
                    .checked_add(1)
                    .ok_or_else(|| Error("entity id exhausted".into()))?;
                id_map.insert(old_id, next_id);
            }
            let mut clones = Vec::with_capacity(order.len());
            for &old_id in &order {
                let mut cloned = scene
                    .entities
                    .iter()
                    .find(|e| e.id == old_id)
                    .cloned()
                    .ok_or_else(|| Error("entity not found".into()))?;
                cloned.id = id_map[&old_id];
                if old_id == id {
                    cloned.name = format!("{} (Copy)", cloned.name);
                    cloned.position[0] += 0.5;
                } else {
                    cloned.parent = cloned.parent.and_then(|pid| id_map.get(&pid).copied());
                }
                clones.push(cloned);
            }
            let new_root_id = id_map[&id];
            scene.entities.extend(clones);
            p.write_active_scene(&scene)?;
            Ok(new_root_id)
        })
    }

    pub fn reparent_entity(&mut self, id: u32, new_parent: Option<u32>) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            ensure(
                scene.entities.iter().any(|e| e.id == id),
                "entity not found",
            )?;
            if let Some(mut cursor) = new_parent {
                ensure(cursor != id, "cannot parent entity to itself")?;
                for _ in 0..scene.entities.len() {
                    let node = scene
                        .entities
                        .iter()
                        .find(|e| e.id == cursor)
                        .ok_or_else(|| Error("parent entity not found".into()))?;
                    if node.parent == Some(id) {
                        return Err(Error("hierarchy cycle detected".into()));
                    }
                    match node.parent {
                        Some(next) => cursor = next,
                        None => break,
                    }
                }
            }
            let e = scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?;
            e.parent = new_parent;
            p.write_active_scene(&scene)
        })
    }

    pub fn rename_entity(&mut self, id: u32, name: String) -> Result<()> {
        self.transaction(|p| {
            ensure(
                !name.trim().is_empty() && name.len() <= 128,
                "invalid entity name",
            )?;
            let mut scene = p.active_scene_toml()?;
            scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?
                .name = name;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_transform(&mut self, id: u32, transform: Transform) -> Result<()> {
        self.transaction(|p| {
            ensure(transform.valid(), "invalid transform")?;
            let mut scene = p.active_scene_toml()?;
            let e = scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?;
            e.position = transform.translation;
            e.rotation = transform.rotation;
            e.scale = transform.scale;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_visibility(&mut self, id: u32, visible: bool) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?
                .visible = visible;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_entity_material(
        &mut self,
        id: u32,
        slot: usize,
        material: Option<AssetUid>,
    ) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            let e = scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?;
            let mr = e
                .mesh_renderer
                .as_mut()
                .ok_or_else(|| Error("entity has no MeshRenderer".into()))?;
            if mr.materials.len() <= slot {
                mr.materials.resize(slot + 1, None);
            }
            mr.materials[slot] = material;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_entity_shadows(&mut self, id: u32, cast: bool, receive: bool) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            let e = scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?;
            let mr = e
                .mesh_renderer
                .as_mut()
                .ok_or_else(|| Error("entity has no MeshRenderer".into()))?;
            mr.cast_shadow = cast;
            mr.receive_shadow = receive;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_entity_light(&mut self, id: u32, light: LightToml) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?
                .light = Some(light);
            p.write_active_scene(&scene)
        })
    }

    pub fn set_entity_environment(&mut self, id: u32, env: EnvironmentToml) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?
                .environment = Some(env);
            p.write_active_scene(&scene)
        })
    }

    pub fn set_entity_animator(&mut self, id: u32, anim: Option<AnimatorToml>) -> Result<()> {
        self.transaction(|p| {
            let mut scene = p.active_scene_toml()?;
            scene
                .entities
                .iter_mut()
                .find(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?
                .animator = anim;
            p.write_active_scene(&scene)
        })
    }

    pub fn set_main_camera(&mut self, pose: CameraPose) -> Result<()> {
        self.transaction(|p| {
            ensure(pose.valid(), "invalid camera pose")?;
            let mut scene = p.active_scene_toml()?;
            let cam_idx = scene
                .entities
                .iter()
                .position(|e| e.camera.as_ref().is_some_and(|c| c.is_main))
                .or_else(|| scene.entities.iter().position(|e| e.camera.is_some()));
            if let Some(idx) = cam_idx {
                let cam = scene.entities[idx].camera.as_mut().unwrap();
                cam.eye = pose.eye;
                cam.look_at = pose.look_at;
                cam.fov_y = pose.fov_y;
                cam.near = pose.near;
                cam.far = pose.far;
            } else {
                let id = scene.entities.iter().map(|e| e.id).max().unwrap_or(0) + 1;
                scene.entities.push(SceneEntityToml {
                    id,
                    parent: None,
                    name: "MainCamera".into(),
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: Some(CameraToml {
                        eye: pose.eye,
                        look_at: pose.look_at,
                        fov_y: pose.fov_y,
                        near: pose.near,
                        far: pose.far,
                        is_main: true,
                        exposure: 1.0,
                    }),
                    environment: None,
                    animator: None,
                });
            }
            p.write_active_scene(&scene)
        })
    }

    pub fn switch_scene(&mut self, scene_uid: AssetUid) -> Result<()> {
        let rec = self
            .project
            .registry
            .get(scene_uid)
            .ok_or_else(|| Error("scene asset not found".into()))?;
        ensure(rec.kind == ResourceKind::Scene, "asset is not a scene")?;
        self.project.active_scene = scene_uid;
        Ok(())
    }

    pub fn import_asset(
        &mut self,
        folder: &str,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<AssetUid> {
        self.transaction(|p| asset_ops::import_external_asset(p, folder, filename, bytes))
    }

    pub fn create_material(&mut self, folder: &str, name: &str) -> Result<AssetUid> {
        self.transaction(|p| asset_ops::create_material_asset(p, folder, name))
    }

    pub fn create_scene(&mut self, folder: &str, name: &str) -> Result<AssetUid> {
        self.transaction(|p| asset_ops::create_scene_asset(p, folder, name))
    }

    pub fn move_asset(&mut self, uid: AssetUid, new_rel_path: &str) -> Result<String> {
        self.transaction(|p| asset_ops::move_or_rename_asset(p, uid, new_rel_path))
    }

    pub fn delete_asset(&mut self, uid: AssetUid, force: bool) -> Result<Vec<String>> {
        self.transaction(|p| asset_ops::delete_asset(p, uid, force))
    }

    pub fn update_material(&mut self, uid: AssetUid, updated: MaterialToml) -> Result<CookedAsset> {
        self.transaction(|p| asset_ops::update_material_asset(p, uid, updated))
    }

    pub fn update_texture_meta(
        &mut self,
        uid: AssetUid,
        updated: TextureMeta,
        platform: CookPlatform,
    ) -> Result<CookedAsset> {
        self.transaction(|p| asset_ops::update_texture_meta(p, uid, updated, platform))
    }

    pub fn override_model_slot(
        &mut self,
        model_uid: AssetUid,
        slot_key: &str,
        mat_uid: Option<AssetUid>,
        platform: CookPlatform,
    ) -> Result<CookedAsset> {
        self.transaction(|p| {
            asset_ops::override_model_material_slot(p, model_uid, slot_key, mat_uid, platform)
        })
    }

    pub fn extract_model_sub_asset(
        &mut self,
        model_uid: AssetUid,
        sub_name: &str,
        target_folder: &str,
    ) -> Result<AssetUid> {
        self.transaction(|p| {
            asset_ops::extract_model_sub_asset(p, model_uid, sub_name, target_folder)
        })
    }

    pub fn state_json(&self) -> String {
        let scene = self.project.active_scene_toml().ok();
        let assets: Vec<serde_json::Value> = self
            .project
            .registry
            .records
            .values()
            .map(|r| {
                let mut hash_input = Vec::new();
                if let Some(src) = self.project.files.get(&r.source_file) {
                    hash_input.extend_from_slice(src);
                }
                if let Some(meta_path) = &r.meta_file
                    && let Some(meta_bytes) = self.project.files.get(meta_path)
                {
                    hash_input.push(0xff);
                    hash_input.extend_from_slice(meta_bytes);
                }
                if let Some(sub) = &r.sub_name {
                    hash_input.push(0xfe);
                    hash_input.extend_from_slice(sub.as_bytes());
                }
                let content_hash = if hash_input.is_empty() {
                    hex_encode(&sha256(r.uid.to_canonical().as_bytes())[..8])
                } else {
                    hex_encode(&sha256(&hash_input)[..8])
                };
                serde_json::json!({
                    "uid": r.uid.to_canonical(),
                    "packagePath": r.package_path.as_str(),
                    "kind": format!("{:?}", r.kind),
                    "sourceFile": r.source_file,
                    "hasMeta": r.meta_file.is_some(),
                    "subName": r.sub_name,
                    "builtin": r.is_builtin,
                    "contentHash": content_hash,
                })
            })
            .collect();
        let sync = self.pending_file_sync();
        let val = serde_json::json!({
            "name": self.project.manifest.name,
            "dirty": self.dirty(),
            "undo": !self.undo.is_empty(),
            "redo": !self.redo.is_empty(),
            "activeScene": self.project.active_scene.to_canonical(),
            "entryScene": self.project.manifest.entry_scene.to_canonical(),
            "scene": scene,
            "assets": assets,
            "pendingWrites": sync.writes,
            "pendingDeletes": sync.deletes,
        });
        serde_json::to_string(&val).unwrap_or_else(|_| "{}".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::import_gltf::{build_sample_glb, builtin_cube_mesh};
    use falx_runtime::fileloader::cooked::CookedPixelFormat;

    fn tiny_png(rgba: [u8; 4]) -> Vec<u8> {
        // Build a valid 4x4 PNG using falx-build's texture test format or minimal PNG bytes.
        // We construct a valid uncompressed 4x4 RGBA PNG directly via CRC + Adler32.
        let mut raw_scanlines = Vec::new();
        for _y in 0..4 {
            raw_scanlines.push(0_u8);
            for _x in 0..4 {
                raw_scanlines.extend_from_slice(&rgba);
            }
        }
        // Zlib stored block wrapper
        let len = raw_scanlines.len() as u16;
        let mut zlib = vec![0x78, 0x01, 0x01];
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw_scanlines);
        let (mut s1, mut s2) = (1_u32, 0_u32);
        for &b in &raw_scanlines {
            s1 = (s1 + b as u32) % 65521;
            s2 = (s2 + s1) % 65521;
        }
        zlib.extend_from_slice(&((s2 << 16) | s1).to_be_bytes());

        let chunk = |out: &mut Vec<u8>, tag: &[u8; 4], data: &[u8]| {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(tag);
            out.extend_from_slice(data);
            let mut crc = 0xFFFF_FFFF_u32;
            for &b in tag.iter().chain(data.iter()) {
                crc ^= b as u32;
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
                }
            }
            out.extend_from_slice(&(!crc).to_be_bytes());
        };

        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&4_u32.to_be_bytes());
        ihdr.extend_from_slice(&4_u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        chunk(&mut png, b"IHDR", &ihdr);
        chunk(&mut png, b"IDAT", &zlib);
        chunk(&mut png, b"IEND", &[]);
        png
    }

    #[test]
    fn directory_editor_transactions_import_move_reparent_and_asset_editors() {
        let mut editor = Editor::new(DirectoryProject::new("SmallSceneTest"));
        editor.acknowledge_save();
        assert!(!editor.dirty());

        // Import PNG & GLB into free folders -> auto-creates .meta
        let tex_uid = editor
            .import_asset("arts/walls", "brick.png", tiny_png([200, 80, 60, 255]))
            .unwrap();
        assert!(editor.dirty());
        assert!(
            editor
                .project
                .files
                .contains_key("assets/arts/walls/brick.png.meta")
        );

        let mat_uid = editor.create_material("looks", "brick_mat").unwrap();
        assert!(
            !editor
                .project
                .files
                .contains_key("assets/looks/brick_mat.material.toml.meta")
        );
        let mut mat = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        mat.base_color_texture = Some(tex_uid);
        mat.roughness = 0.72;
        editor.update_material(mat_uid, mat).unwrap();

        // Move texture -> material TOML untouched, UID still resolves to new PackagePath.
        let new_pkg = editor
            .move_asset(tex_uid, "assets/env/moved_brick.png")
            .unwrap();
        assert_eq!(new_pkg, "/assets/env/moved_brick");
        assert!(
            editor
                .project
                .files
                .contains_key("assets/env/moved_brick.png.meta")
        );
        // Delete without force is blocked and reports referencing material.
        let refs = editor.delete_asset(tex_uid, false).unwrap();
        assert_eq!(
            refs,
            vec!["assets/looks/brick_mat.material.toml".to_owned()]
        );

        // Texture editor inspection & per-platform rule update
        let insp =
            asset_ops::inspect_texture(&mut editor.project, tex_uid, CookPlatform::Pc, 0).unwrap();
        assert_eq!(insp.cooked_format, CookedPixelFormat::Bc7RgbaUnormSrgb);
        let mut new_meta = insp.meta;
        new_meta.platforms.get_mut("pc").unwrap().format = CookedPixelFormat::Bc3RgbaUnormSrgb;
        let recooked = editor
            .update_texture_meta(tex_uid, new_meta, CookPlatform::Pc)
            .unwrap();
        match recooked {
            CookedAsset::Texture(t) => assert_eq!(t.format, CookedPixelFormat::Bc3RgbaUnormSrgb),
            _ => panic!("expected texture"),
        }

        // Model import, inspection, material slot override & animation extraction
        let cube = builtin_cube_mesh();
        let glb = build_sample_glb(
            &[("turret", &cube, Some(0))],
            &[("steel", [0.7, 0.7, 0.75, 1.0], 0.9, 0.25)],
            Some(0),
        );
        let model_uid = editor.import_asset("props", "turret.glb", glb).unwrap();
        let minsp =
            asset_ops::inspect_model(&mut editor.project, model_uid, CookPlatform::Web).unwrap();
        assert_eq!(minsp.animations.len(), 1);
        editor
            .override_model_slot(model_uid, "turret:0", Some(mat_uid), CookPlatform::Web)
            .unwrap();
        let extracted_anim = editor
            .extract_model_sub_asset(model_uid, "turntable", "anims")
            .unwrap();
        assert!(editor.project.registry.get(extracted_anim).is_some());

        // Hierarchy reparent + cycle guard + undo/redo
        let e1 = editor.add_entity("empty", None, None).unwrap();
        let e2 = editor
            .add_entity("mesh", Some(e1), Some(model_uid))
            .unwrap();
        assert!(editor.reparent_entity(e1, Some(e2)).is_err());

        // ZIP roundtrip
        let zip_bytes = editor.project.to_zip_bytes().unwrap();
        let reopened = DirectoryProject::from_zip_bytes(&zip_bytes).unwrap();
        assert_eq!(reopened.manifest.name, "SmallSceneTest");
        assert!(reopened.registry.resolve_path("/assets/env/moved_brick") == Some(tex_uid));
    }

    #[test]
    fn duplicate_entity_clones_subtree_and_state_exposes_asset_content_hash() {
        let mut editor = Editor::new(DirectoryProject::new("DupTest"));
        editor.acknowledge_save();

        let root = editor.add_entity("empty", None, None).unwrap();
        editor.rename_entity(root, "PropRoot".into()).unwrap();
        let child = editor.add_entity("cube", Some(root), None).unwrap();
        editor.rename_entity(child, "PropCube".into()).unwrap();

        let before_count = editor.project.active_scene_toml().unwrap().entities.len();
        let dup_root = editor.duplicate_entity(root).unwrap();
        assert_ne!(dup_root, root);
        let scene = editor.project.active_scene_toml().unwrap();
        assert_eq!(scene.entities.len(), before_count + 2);

        let cloned_root = scene.entities.iter().find(|e| e.id == dup_root).unwrap();
        assert!(cloned_root.name.contains("PropRoot"));
        assert_eq!(cloned_root.parent, None);

        let cloned_child = scene
            .entities
            .iter()
            .find(|e| e.parent == Some(dup_root))
            .expect("duplicated subtree must contain cloned child");
        assert_ne!(cloned_child.id, child);
        assert_eq!(cloned_child.name, "PropCube");

        // Undo removes duplicated subtree, redo restores it
        editor.undo();
        assert_eq!(
            editor.project.active_scene_toml().unwrap().entities.len(),
            before_count
        );
        editor.redo();
        assert_eq!(
            editor.project.active_scene_toml().unwrap().entities.len(),
            before_count + 2
        );

        // Missing entity returns error
        assert!(editor.duplicate_entity(999_999).is_err());

        // state_json includes deterministic contentHash per asset and updates on edit
        let mat_uid = editor.create_material("materials", "hash_mat").unwrap();
        let hash_of = |ed: &Editor| -> String {
            let v: serde_json::Value = serde_json::from_str(&ed.state_json()).unwrap();
            v["assets"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["uid"].as_str() == Some(&mat_uid.to_canonical()))
                .and_then(|a| a["contentHash"].as_str())
                .unwrap_or("")
                .to_owned()
        };
        let h1 = hash_of(&editor);
        assert_eq!(h1.len(), 16, "contentHash should be 16-char hex digest");

        let mut mat = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        mat.roughness = 0.12;
        editor.update_material(mat_uid, mat).unwrap();
        let h2 = hash_of(&editor);
        assert_eq!(h2.len(), 16);
        assert_ne!(h1, h2, "contentHash must change when material bytes change");
    }
}
