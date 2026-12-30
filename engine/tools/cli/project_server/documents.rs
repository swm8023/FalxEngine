//! Project index queries. The index lives on the server. A response grants
//! information about the requested files only, never ownership of their siblings.
use super::*;
use falx_build::{
    material_v2::{MaterialTomlV2, is_v2_material_toml},
    project::{MaterialToml, SceneToml, UiLayoutToml},
};
use falx_runtime::{fileloader::ecs_asset::collect_uids, gameplay::properties};
use std::collections::BTreeSet;

#[derive(Deserialize)]
struct Refresh {
    project_id: String,
    #[serde(default)]
    versions: BTreeMap<AssetUid, String>,
    #[serde(default)]
    reuse_index: bool,
    #[serde(default)]
    documents: BTreeSet<AssetUid>,
    #[serde(default)]
    hashes: BTreeMap<String, String>,
    active: AssetUid,
}

#[derive(serde::Serialize)]
struct ProjectDocument {
    project_id: String,
    revision: String,
    registry: AssetRegistry,
    versions: BTreeMap<AssetUid, String>,
    file_hashes: BTreeMap<String, String>,
    files: BTreeMap<String, String>,
    behavior_schemas: BTreeMap<String, Vec<properties::Property>>,
}

#[derive(serde::Serialize)]
pub(super) struct ProjectChange {
    pub(super) registry: AssetRegistry,
    project_id: String,
    revision: String,
    versions: BTreeMap<AssetUid, String>,
    removed_uids: Vec<AssetUid>,
    removed_files: Vec<String>,
}

impl ProjectChange {
    pub(super) fn response(self, details: serde_json::Value) -> HttpResponse {
        #[derive(serde::Serialize)]
        struct Receipt {
            #[serde(flatten)]
            delta: ProjectChange,
            #[serde(flatten)]
            details: serde_json::Value,
        }
        HttpResponse::json(
            200,
            serde_json::to_vec(&Receipt {
                delta: self,
                details,
            })
            .unwrap(),
        )
    }
}

impl ProjectState {
    // Compute reverse entry ownership once per project revision, with no scene reads.
    pub(super) fn map_owners(registry: &AssetRegistry) -> BTreeMap<AssetUid, AssetUid> {
        registry.records.values()
            .filter(|r| r.kind == ResourceKind::Scene && !r.is_builtin)
            .map(|r| (falx_build::partition::world_manifest_uid_for_scene(r.uid), r.uid))
            .collect()
    }

    fn query_versions(&self, registry: &AssetRegistry) -> BTreeMap<AssetUid, String> {
        registry
            .records
            .keys()
            .filter_map(|uid| self.versions.get(uid).map(|hash| (*uid, hash.clone())))
            .collect()
    }

    pub(super) fn startup_scene(&self) -> AssetUid {
        self.manifest
            .editor_startup_scene
            .filter(|uid| {
                self.registry
                    .get(*uid)
                    .is_some_and(|r| r.kind == ResourceKind::Scene)
            })
            .unwrap_or(self.manifest.entry_scene)
    }
}

impl ProjectServer {
    /// A save, move or import must not expand a client's index to the entire project.
    pub(super) fn publish(&self, next: ProjectState) -> ProjectChange {
        let mut state = self.state.write().unwrap();
        let mut changed = AssetRegistry::default();
        changed.volume = next.registry.volume.clone();
        for rec in next.registry.records.values() {
            if state.versions.get(&rec.uid) != next.versions.get(&rec.uid) {
                changed
                    .insert(rec.clone())
                    .expect("subset of validated registry");
            }
        }
        let removed = state
            .registry
            .records
            .keys()
            .copied()
            .filter(|id| next.registry.get(*id).is_none())
            .collect();
        let mut old_paths = BTreeSet::new();
        for old in state.registry.records.values() {
            if let Some(new) = next.registry.get(old.uid)
                && new.source_file == old.source_file
                && new.meta_file == old.meta_file
            {
                continue;
            }
            old_paths.insert(old.source_file.clone());
            old_paths.extend(old.meta_file.clone());
        }
        for rec in next.registry.records.values() {
            old_paths.remove(&rec.source_file);
            if let Some(meta) = &rec.meta_file {
                old_paths.remove(meta);
            }
        }
        let change = ProjectChange {
            project_id: crate::native_project::project_id(&self.project_root),
            revision: next.revision.clone(),
            versions: next.query_versions(&changed),
            registry: changed,
            removed_uids: removed,
            removed_files: old_paths.into_iter().collect(),
        };
        *state = next;
        change
    }

    pub(super) fn changed_files(
        &self,
        registry: &AssetRegistry,
        uids: &[AssetUid],
    ) -> BTreeMap<String, String> {
        let mut files = BTreeMap::new();
        for rec in uids.iter().filter_map(|uid| registry.get(*uid)) {
            for path in std::iter::once(&rec.source_file).chain(&rec.meta_file) {
                if is_lightweight_authoring_file(path)
                    && !path.ends_with(".rs")
                    && !files.contains_key(path)
                    && let Ok(bytes) = self.store.read_file(path)
                    && let Ok(text) = String::from_utf8(bytes)
                {
                    files.insert(path.clone(), text);
                }
            }
        }
        files
    }

    pub(super) fn api_play_index(&self) -> HttpResponse {
        let state = self.state.read().unwrap();
        let mut scenes = BTreeMap::new();
        let mut ui_layouts = BTreeMap::new();
        for item in state.registry.records.values().filter(|r| !r.is_builtin) {
            match item.kind {
                ResourceKind::Scene => scenes.insert(item.package_path.as_str(), item.uid),
                ResourceKind::UiLayout => ui_layouts.insert(item.package_path.as_str(), item.uid),
                _ => continue,
            };
        }
        HttpResponse::json(
            200,
            serde_json::to_vec(&serde_json::json!({
                "project_id": crate::native_project::project_id(&self.project_root),
                "revision": state.revision, "scenes": scenes, "ui_layouts": ui_layouts,
            }))
            .unwrap(),
        )
    }

    /// Only rescan the server's index on explicit request. Revalidate the
    /// client's open documents, leaving unread text and assets on the server.
    pub(super) fn api_refresh(&self, body: &[u8]) -> HttpResponse {
        let Ok(mut request) = serde_json::from_slice::<Refresh>(body) else {
            return HttpResponse::text(400, "invalid project refresh request");
        };
        if request.project_id != crate::native_project::project_id(&self.project_root) {
            return HttpResponse::text(409, "工程已切换，请重新连接");
        }
        let _guard = self.import_lock.lock().unwrap();
        if !request.reuse_index {
            match self.rescanned_state() {
                Ok(next) => *self.state.write().unwrap() = next,
                Err(e) => return HttpResponse::text(422, e.to_string()),
            }
        }
        let next = self.state.read().unwrap();
        // Never accept a filesystem path provided by the client. Resolve UIDs
        // against the new index, and compare hashes for those files only.
        let active = next.registry.get(request.active).or_else(|| {
            // A newly created unsaved active scene has no server version yet.
            if request.versions.contains_key(&request.active) {
                None
            } else {
                next.registry.get(next.startup_scene())
            }
        });
        let Some(active) = active else {
            return HttpResponse::text(409, "活动场景已从工程中删除，请先保留本地更改");
        };
        let mut doc = match self.document(&next, Some(active), true) {
            Ok(data) => data,
            Err(e) => return HttpResponse::text(422, e.to_string()),
        };
        request.documents.remove(&request.active);
        for uid in request.documents {
            let Some(rec) = next.registry.get(uid) else {
                continue;
            };
            let data = match self.document(&next, Some(rec), false) {
                Ok(data) => data,
                Err(e) => return HttpResponse::text(422, e.to_string()),
            };
            doc.files.extend(data.files);
            doc.file_hashes.extend(data.file_hashes);
            doc.behavior_schemas.extend(data.behavior_schemas);
            for item in data.registry.records.into_values() {
                doc.registry
                    .insert(item)
                    .expect("subset of validated registry");
            }
        }
        doc.file_hashes
            .retain(|path, hash| request.hashes.get(path) != Some(hash));
        doc.files
            .retain(|path, _| doc.file_hashes.contains_key(path));
        let mut removed = vec![];
        let mut invalidated = vec![];
        for (uid, version) in &request.versions {
            let uid = *uid;
            let Some(rec) = next.registry.get(uid) else {
                removed.push(uid);
                invalidated.push(uid);
                continue;
            };
            if next.versions.get(&uid) != Some(version)
                || doc.files.contains_key(&rec.source_file)
                || rec
                    .meta_file
                    .as_ref()
                    .is_some_and(|m| doc.files.contains_key(m))
            {
                doc.registry
                    .insert(rec.clone())
                    .expect("subset of validated registry");
                invalidated.push(uid);
            }
        }
        doc.registry.records.retain(|uid, item| {
            !item.is_builtin
                && (next.versions.get(uid) != request.versions.get(uid)
                    || invalidated.contains(uid))
        });
        doc.registry
            .path_to_uid
            .retain(|_, uid| doc.registry.records.contains_key(uid));
        doc.versions = next.query_versions(&doc.registry);
        doc.behavior_schemas.retain(|path, _| {
            doc.registry
                .records
                .values()
                .any(|r| r.source_file == *path)
        });
        let info = self.bootstrap_info(&next);
        drop(next);
        let mut response = serde_json::to_value(doc).unwrap();
        response
            .as_object_mut()
            .unwrap()
            .extend(info.as_object().unwrap().clone());
        response["removed_uids"] = serde_json::json!(removed);
        response["invalidated_uids"] = serde_json::json!(invalidated);
        HttpResponse::json(200, serde_json::to_vec(&response).unwrap())
    }

    pub(super) fn api_catalog(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let folder = params
            .get("folder")
            .map_or("/assets", String::as_str)
            .trim_end_matches('/');
        let search = params
            .get("search")
            .map_or(String::new(), |s| s.trim().to_lowercase());
        let kind = params.get("kind").map_or("all", String::as_str);
        let state = self.state.read().unwrap();
        let mut registry = AssetRegistry::default();
        let mut folders = BTreeMap::<&str, usize>::new();
        for rec in state.registry.records.values().filter(|r| !r.is_builtin) {
            let path = rec.package_path.as_str();
            let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
            if rec.sub_name.is_none() {
                let mut dir = parent;
                while !dir.is_empty() {
                    *folders.entry(dir).or_default() += 1;
                    dir = dir.rsplit_once('/').map_or("", |(p, _)| p);
                }
            }
            if kind != "all" && !kind.split(',').any(|k| k == format!("{:?}", rec.kind)) {
                continue;
            }
            let matches = if !search.is_empty() {
                path.to_lowercase().contains(&search) || rec.uid.to_canonical().contains(&search)
            } else if kind != "all" {
                parent == folder
                    || parent
                        .strip_prefix(folder)
                        .is_some_and(|rest| rest.starts_with('/'))
            } else {
                parent == folder
            };
            if matches {
                registry
                    .insert(rec.clone())
                    .expect("subset of validated registry");
            }
        }
        HttpResponse::json(
            200,
            serde_json::to_vec(&serde_json::json!({
                "registry": registry, "folders": folders,
                "versions": state.query_versions(&registry),
                "project_id": crate::native_project::project_id(&self.project_root),
                "revision": state.revision,
            }))
            .unwrap(),
        )
    }

    pub(super) fn api_document(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let root = params.get("root").is_some_and(|s| s == "1");
        let state = self.state.read().unwrap();
        if let Some(rev) = params.get("revision")
            && rev != &state.revision
        {
            return HttpResponse::text(409, "工程版本已改变，请重新连接");
        }
        // A Map session starts from settings and a versioned directory. It
        // has no reason to name a dummy asset or request the source scene.
        let mut requested_model = None;
        let rec = match params.get("uid") {
            None if root => None,
            Some(raw) => {
                let Ok(uid) = AssetUid::parse(raw) else {
                    return HttpResponse::text(400, "expected an asset UID");
                };
                if let Some(record) = state.registry.get(uid) {
                    Some(record)
                } else if state.registry.model(uid).is_some() {
                    requested_model = Some(uid);
                    None
                } else {
                    return HttpResponse::text(404, format!("unknown asset {uid}"));
                }
            }
            None => return HttpResponse::text(400, "expected an asset UID"),
        };
        match self.document_with_model(&state, rec, root, requested_model) {
            Ok(doc) => HttpResponse::json(200, serde_json::to_vec(&doc).unwrap()),
            Err(e) => HttpResponse::text(422, format!("reading project document: {e}")),
        }
    }

    fn document(
        &self,
        state: &ProjectState,
        rec: Option<&AssetRecord>,
        root: bool,
    ) -> Result<ProjectDocument> {
        self.document_with_model(state, rec, root, None)
    }

    fn document_with_model(
        &self,
        state: &ProjectState,
        rec: Option<&AssetRecord>,
        root: bool,
        requested_model: Option<AssetUid>,
    ) -> Result<ProjectDocument> {
        let mut files = BTreeMap::<String, String>::new();
        let mut refs: BTreeSet<_> = rec
            .into_iter()
            .map(|r| r.uid)
            .chain(requested_model)
            .collect();
        let mut registry = AssetRegistry::default();
        if root {
            registry.register_builtins()?;
            registry.volume = state.registry.volume.clone();
            refs.extend(state.manifest.referenced_uids());
            for path in [
                "project.toml",
                "settings/render.toml",
                TEXTURE_SETTINGS_PATH,
                "settings/views.json",
                "cameras.json",
            ] {
                if self.store.exists(path) {
                    files.insert(
                        path.to_string(),
                        String::from_utf8(self.store.read_file(path)?)?,
                    );
                }
            }
        }
        // Only the selected document is opened. Level/UI/animation references
        // supply type and identity, never recursive document or asset reads.
        if let Some(rec) = rec.filter(|r| !r.is_builtin) {
            if let Some(meta) = &rec.meta_file
                && self.store.exists(meta)
            {
                files.insert(
                    meta.clone(),
                    String::from_utf8(self.store.read_file(meta)?)?,
                );
            }
            let path = &rec.source_file;
            if rec.meta_file.is_some() || rec.sub_name.is_some() {
                refs.extend(
                    state
                        .registry
                        .records
                        .values()
                        .filter(|r| r.source_file == *path)
                        .map(|r| r.uid),
                );
            }
            if rec.kind != ResourceKind::Behavior && is_lightweight_authoring_file(path) {
                let bytes = self.store.read_file(path)?;
                match rec.kind {
                    ResourceKind::Scene => {
                        refs.extend(SceneToml::parse(path, &bytes)?.referenced_uids())
                    }
                    ResourceKind::UiLayout => {
                        refs.extend(UiLayoutToml::parse(path, &bytes)?.referenced_uids())
                    }
                    ResourceKind::VolumeType | ResourceKind::VolumeProfile => {
                        let source = falx_build::volume::parse_source(path, &bytes)?;
                        if source.uid()? != rec.uid || source.kind() != rec.kind {
                            return Err(format!("{path}: volume UID or kind mismatch").into());
                        }
                        refs.extend(source.references(&state.registry.volume));
                        registry.volume = state.registry.volume.clone();
                        // Include only the referenced dynamic descriptions for
                        // local validation of unsaved profile edits.
                        if rec.kind == ResourceKind::VolumeProfile {
                            let types = refs
                                .iter()
                                .filter_map(|id| state.registry.get(*id))
                                .filter(|r| r.kind == ResourceKind::VolumeType)
                                .collect::<Vec<_>>();
                            for ty in types {
                                let file = &ty.source_file;
                                let data = self.store.read_file(file)?;
                                let description = falx_build::volume::parse_source(file, &data)?;
                                refs.extend(description.references(&registry.volume));
                                files.insert(file.clone(), String::from_utf8(data)?);
                            }
                        }
                    }
                    ResourceKind::AnimationGraph => {
                        let graph = animation_graph::parse_source(path, &bytes)?;
                        if graph.uid != rec.uid {
                            return Err(format!("{path}: animation graph UID mismatch").into());
                        }
                        refs.insert(graph.skeleton);
                        refs.extend(graph.clips.iter().map(|clip| clip.asset));
                    }
                    ResourceKind::Material => {
                        let mut material = material_refs(path, &bytes, &mut refs)?;
                        while let Some(parent) = material.and_then(|id| state.registry.get(id)) {
                            if parent.is_builtin
                                || files.contains_key(&parent.source_file)
                                || !is_lightweight_authoring_file(&parent.source_file)
                            {
                                break;
                            }
                            let data = self.store.read_file(&parent.source_file)?;
                            material = material_refs(&parent.source_file, &data, &mut refs)?;
                            files.insert(parent.source_file.clone(), String::from_utf8(data)?);
                        }
                    }
                    _ => {}
                }
                files.insert(path.clone(), String::from_utf8(bytes)?);
            }
        }
        // Deliver only descriptors referenced by the requested authoring document.
        // Bootstrap and cooked-map reads never fetch geometry or expand all models.
        if rec.is_some() || requested_model.is_some() {
            let model_ids: Vec<_> = refs
                .iter()
                .copied()
                .filter(|&id| state.registry.model(id).is_some())
                .collect();
            for uid in model_ids {
                let model = &state.registry.models[&uid];
                let path = falx_build::mesh_source::model_path(uid);
                let bytes = self.store.read_file(&path)?;
                if state.registry.model_hashes.get(&uid) != Some(&hex_encode(&sha256(&bytes))) {
                    return Err(format!("{path}: refresh project after model change").into());
                }
                files.insert(path, String::from_utf8(bytes)?);
                refs.extend(falx_build::mesh_source::references(model));
            }
        }
        // Binding resolution in the editor only needs typed declarations.
        // Do not deliver source code, even to a read-write editor.
        let mut schemas = BTreeMap::new();
        let behaviors = refs
            .iter()
            .filter_map(|id| state.registry.get(*id))
            .filter(|r| r.kind == ResourceKind::Behavior && !r.is_builtin)
            .collect::<Vec<_>>();
        for behavior in behaviors {
            let source = String::from_utf8(self.store.read_file(&behavior.source_file)?)?;
            let fields = properties::schema(&source)?;
            for field in &fields {
                if let Some(value) = &field.default {
                    collect_uids(value, &mut refs);
                }
            }
            schemas.insert(behavior.source_file.clone(), fields);
        }
        for id in refs {
            if let Some(record) = state.registry.get(id) {
                if rec.is_some_and(|r| r.kind == ResourceKind::Material)
                    && record.kind == ResourceKind::Texture
                    && let Some(meta) = &record.meta_file
                    && self.store.exists(meta)
                    && !files.contains_key(meta)
                {
                    // Material inspection diagnoses texture color-space mismatches.
                    files.insert(
                        meta.clone(),
                        String::from_utf8(self.store.read_file(meta)?)?,
                    );
                }
                registry.insert(record.clone())?;
            }
        }
        Ok(ProjectDocument {
            project_id: crate::native_project::project_id(&self.project_root),
            revision: state.revision.clone(),
            versions: state.query_versions(&registry),
            registry,
            file_hashes: crate::native_project::file_hashes(&files),
            files,
            behavior_schemas: schemas,
        })
    }
}

fn material_refs(
    path: &str,
    bytes: &[u8],
    refs: &mut BTreeSet<AssetUid>,
) -> Result<Option<AssetUid>> {
    if is_v2_material_toml(bytes) {
        let mat = MaterialTomlV2::parse(path, bytes)?;
        refs.extend(mat.referenced_uids());
        Ok(mat.parent)
    } else {
        refs.extend(MaterialToml::parse(path, bytes)?.referenced_uids());
        Ok(None)
    }
}
