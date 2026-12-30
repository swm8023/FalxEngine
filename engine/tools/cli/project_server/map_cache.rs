//! A version points at an immutable owner index, never at "latest" files.
//! Mutable heads are replaced last. Play has no formal head.
use super::*;
use falx_editor::service::editor_changes::{MapRequest, Patch, Publication, SaveReply};
pub(super) mod save;
use falx_build::{
    cook::{
        compress_fcook_bytes,
        map::{GeometryProjection, project_geometry},
        resolve_map_source,
    },
    partition::{CellBuild, ColumnCook, world_manifest_uid_for_scene},
    project::SceneToml,
    store::MemoryWorkspaceStore,
};
use falx_runtime::fileloader::{
    cooked::decompress_fcook_if_zstd,
    ecs_asset::Record,
    world_format::cell_codec::{MAP_VERSION, Purpose, digest},
};
use serde::Serialize;
use std::collections::BTreeSet;

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn key(value: &impl Serialize) -> Result<String> {
    Ok(digest(&serde_json::to_vec(value)?))
}

#[derive(Default)]
pub(super) struct Cache {
    #[cfg(test)]
    columns: Option<fn() -> falx_runtime::foundation::Result<ColumnCook>>,
    #[cfg(test)]
    calls: std::sync::atomic::AtomicUsize,
    transient: MemoryWorkspaceStore,
    versions: Mutex<HashMap<String, Arc<Index>>>,
}

impl Cache {
    fn root(&self) -> &'static str {
        ".falx/cache/maps-v8"
    }

    fn object_path(&self, hash: &str) -> String {
        format!("{}/objects/{hash}", self.root())
    }

    fn head_path(&self, map: AssetUid, platform: CookPlatform, purpose: Purpose) -> String {
        format!(
            "{}/heads/{}/{purpose:?}/{map}",
            self.root(),
            platform.as_str()
        )
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(
        default,
        skip_serializing_if = "falx_editor::service::volume::Pending::is_empty"
    )]
    volumes: falx_editor::service::volume::Pending,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volume_root: Option<super::volume::MapSnapshot>,
    project_id: String,
    revision: String,
    map: AssetUid,
    platform: CookPlatform,
    purpose: Purpose,
    #[serde(default)]
    upsert: Vec<Record>,
    #[serde(default)]
    delete: BTreeSet<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    patches: Vec<Patch>,
}
impl Request {
    fn apply(&self, scene: &mut SceneToml) -> Result<()> {
        let mut rows: BTreeMap<_, _> = scene.entities.drain(..).map(|r| (r.id, r)).collect();
        for id in &self.delete {
            rows.remove(id)
                .ok_or_else(|| format!("delete missing entity {id}"))?;
        }
        let mut seen = BTreeSet::new();
        for row in &self.upsert {
            if !seen.insert(row.id)
                || self.delete.contains(&row.id)
                || row.id == 0
                || row.id == u32::MAX
            {
                return Err(format!("invalid or conflicting entity {}", row.id).into());
            }
            scene.next_id = scene.next_id.max(row.id + 1);
            rows.insert(row.id, row.clone());
        }
        if !self.patches.is_empty() && (!self.upsert.is_empty() || !self.delete.is_empty()) {
            return Err("mixed row and component edits".into());
        }
        save::merge(&mut rows, &mut scene.next_id, &self.patches)?;
        scene.entities = rows.into_values().collect();
        scene.normalize()?;
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Index {
    #[serde(default)]
    column_version: String,
    next_id: u32,
    next_order: u32,
    request: Request,
    input: String,
    dependencies: BTreeMap<AssetUid, String>,
    models: BTreeMap<AssetUid, String>,
    hashes: BTreeMap<AssetUid, String>,
    cells: BTreeMap<AssetUid, CellBuild>,
}

#[derive(Serialize)]
struct Receipt {
    next_id: u32,
    next_order: u32,
    entry_hash: String,
    version: String,
    entry: AssetUid,
    hit: bool,
    encoded: usize,
    written: Vec<AssetUid>,
}

impl ProjectServer {
    fn map_store(&self) -> &dyn WorkspaceStore {
        if self.read_only {
            &self.maps.transient
        } else {
            &self.store
        }
    }

    fn version_index(&self, version: &str) -> Result<Arc<Index>> {
        if !valid_hash(version) {
            return Err("invalid map version".into());
        }
        if let Some(index) = self.maps.versions.lock().unwrap().get(version) {
            return Ok(index.clone());
        }
        let data = self
            .map_store()
            .read_file(&format!("{}/versions/{version}.json", self.maps.root()))?;
        if digest(&data) != version {
            return Err("damaged map index".into());
        }
        let index: Arc<Index> = Arc::new(serde_json::from_slice(&data)?);
        if !valid_hash(&index.column_version) {
            return Err("incompatible map version; rebuild from source".into());
        }
        if index.request.project_id != crate::native_project::project_id(&self.project_root)
            || !index.hashes.values().all(|h| valid_hash(h))
        {
            return Err("invalid map index".into());
        }
        let mut cache = self.maps.versions.lock().unwrap();
        if cache.len() >= 16 {
            cache.clear();
        }
        cache.insert(version.to_owned(), index.clone());
        Ok(index)
    }

    fn head(&self, path: &str) -> Option<(String, Arc<Index>)> {
        let version = String::from_utf8(self.map_store().read_file(path).ok()?).ok()?;
        let index = self.version_index(&version).ok()?;
        Some((version, index))
    }

    fn object(&self, hash: &str) -> Result<Vec<u8>> {
        let bytes = self.map_store().read_file(&self.maps.object_path(hash))?;
        if digest(&decompress_fcook_if_zstd(&bytes)?) != hash {
            return Err("damaged map object".into());
        }
        Ok(bytes)
    }

    fn geometry(
        &self,
        state: &ProjectState,
        platform: CookPlatform,
        uid: AssetUid,
    ) -> falx_runtime::foundation::Result<GeometryProjection> {
        use falx_runtime::foundation::Error;
        let record = state
            .registry
            .get(uid)
            .filter(|r| r.kind == ResourceKind::Mesh)
            .ok_or_else(|| Error(format!("missing mesh {uid}")))?;
        let version = state
            .versions
            .get(&uid)
            .unwrap_or(&record.source_hash)
            .clone();
        // Old glTF meta has no ranges. Import once per geometry version, retaining
        // only its small projection for subsequent edits and Play snapshots.
        let path = format!(
            "{}/inputs/{COOKER_VERSION}/{}/{uid}/{version}",
            self.maps.root(),
            platform.as_str()
        );
        if let Ok(bytes) = self.map_store().read_file(&path)
            && let Ok((hash, model)) =
                serde_json::from_slice::<(String, GeometryProjection)>(&bytes)
            && model.uid == uid
            && model.version == version
            && key(&model).ok() == Some(hash)
        {
            return Ok(model);
        }
        let model = project_geometry(
            uid,
            version,
            cook_record_uncached(&self.store, record, platform)?,
        )?;
        let data = serde_json::to_vec(&(key(&model).map_err(|e| Error(e.to_string()))?, &model))
            .map_err(|e| Error(e.to_string()))?;
        self.map_store().write_file_atomic(&path, &data)?;
        Ok(model)
    }

    fn cook_map(
        &self,
        state: &ProjectState,
        request: &Request,
        repair: Option<(AssetUid, &str)>,
    ) -> Result<Receipt> {
        #[cfg(test)]
        self.maps
            .calls
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let map = request.map;
        let platform = request.platform;
        let purpose = request.purpose;
        let store = self.map_store();
        let source = state
            .registry
            .get(map)
            .filter(|r| r.kind == ResourceKind::Scene)
            .ok_or("unknown scene; incompatible map cache requires source to rebuild")?;
        let root = self.maps.root();
        #[cfg(test)]
        let mut columns = self.maps.columns.unwrap_or(ColumnCook::new)()?;
        #[cfg(not(test))]
        let mut columns = ColumnCook::new()?;
        let column_version = columns.version()?;
        let entry = world_manifest_uid_for_scene(map);
        let mut registry = request.volumes.overlay(&state.registry)?;
        let input = key(&(
            MAP_VERSION,
            &column_version,
            falx_build::partition::CELL_UID_NAMESPACE,
            COOKER_VERSION,
            &request.project_id,
            map,
            platform,
            purpose,
            &source.source_hash,
            &state.settings,
            &request.upsert,
            &request.delete,
            &request.patches,
            (&request.volumes, &request.volume_root),
            registry
                .volume_scenes
                .contains_key(&map)
                .then_some(&state.revision),
            &registry.volume,
        ))?;
        let head = if purpose == Purpose::Play {
            let snapshot = key(&(
                &request.project_id,
                map,
                platform,
                &request.upsert,
                &request.delete,
                &request.patches,
            ))?;
            format!("{root}/play/{snapshot}")
        } else {
            self.maps.head_path(map, platform, purpose)
        };
        let prior = self.head(&head);
        let textures = state.texture_versions.get(&platform);
        let local: BTreeMap<_, _> = if request.volumes.files.is_empty() {
            BTreeMap::new()
        } else {
            registry
                .records
                .values()
                .filter(|r| request.volumes.files.contains_key(&r.source_file))
                .map(|r| (r.uid, r.source_hash.clone()))
                .collect()
        };
        let dep_version = |uid: &AssetUid| {
            local
                .get(uid)
                .or_else(|| textures.and_then(|versions| versions.get(uid)))
                .or_else(|| state.versions.get(uid))
                .or_else(|| state.registry.get(*uid).map(|r| &r.source_hash))
        };
        if repair.is_none()
            && let Some((version, index)) = &prior
            && index.column_version == column_version
            && index.input == input
            && index
                .models
                .iter()
                .all(|(id, hash)| state.registry.model_hashes.get(id) == Some(hash))
            && index
                .dependencies
                .iter()
                .all(|(id, ver)| dep_version(id) == Some(ver))
            && index
                .hashes
                .get(&entry)
                .is_some_and(|h| store.exists(&self.maps.object_path(h)))
        {
            return Ok(Receipt {
                next_id: index.next_id,
                next_order: index.next_order,
                entry_hash: index.hashes[&entry].clone(),
                version: version.clone(),
                entry,
                hit: true,
                encoded: 0,
                written: vec![],
            });
        }
        let bytes = self.store.read_file(&source.source_file).map_err(|e| {
            format!(
                "{}: cannot rebuild missing or incompatible map cache without source: {e}",
                source.source_file
            )
        })?;
        if digest(&bytes)[..32] != source.source_hash {
            return Err("scene changed, refresh project".into());
        }
        let mut scene = SceneToml::parse(&source.source_file, &bytes)?;
        if scene.uid != map {
            return Err("scene UID mismatch".into());
        }
        if purpose == Purpose::Play {
            request.apply(&mut scene)?;
        }
        if purpose == Purpose::Play
            && (!request.patches.is_empty()
                || !request.upsert.is_empty()
                || !request.delete.is_empty())
        {
            registry.to_mut().index_volume_scene(&scene)?;
        }
        if registry.volume_scenes.contains_key(&map) {
            let parent = if let Some(root) = &request.volume_root {
                let (path, doc) = self.volume_scene(&registry, root)?;
                if doc.uid == map {
                    return Err("duplicate Play root snapshot".into());
                }
                registry.to_mut().index_volume_scene(&doc)?;
                Some((path, doc.to_toml_bytes()?))
            } else {
                None
            };
            falx_build::volume::validate_scene(&scene, &registry, purpose, |p| {
                if let Some((path, bytes)) = &parent
                    && p == path
                {
                    return Ok(bytes.clone());
                }
                falx_editor::service::volume::read_file(p, &request.volumes.files, |p| {
                    self.store.read_file(p)
                })
            })?;
        }
        resolve_map_source(&mut scene, purpose, &columns, &registry, &|path| {
            self.store.read_file(path)
        })?;
        // Logical model UIDs are not necessarily downloadable resources.
        // Keep only the definitions referenced by the filtered snapshot.
        let mut models = BTreeMap::new();
        for row in &scene.entities {
            let Some(renderer) = row.read::<falx_runtime::scene::components::MeshRendererSpec>()?
            else {
                continue;
            };
            let uid = renderer.mesh;
            if uid.is_nil() {
                continue;
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = models.entry(uid) {
                entry.insert(
                    state
                        .registry
                        .model_hashes
                        .get(&uid)
                        .ok_or_else(|| format!("missing model hash {uid}"))?
                        .clone(),
                );
            }
        }
        let mut reusable = prior
            .as_ref()
            .map(|(_, v)| v.cells.clone())
            .unwrap_or_default();
        reusable.retain(|id, c| {
            repair.is_none_or(|(uid, _)| uid != *id)
                && valid_hash(&c.hash)
                && self.object(&c.hash).is_ok()
        });
        let geometry = |uid| self.geometry(state, platform, uid);
        columns.dependency_versions.clone_from(&state.versions);
        if let Some(textures) = textures {
            columns.dependency_versions.extend(textures.clone());
        }
        columns.dependency_versions.extend(local.clone());
        let mut built = columns.build_map_incremental(
            &scene,
            &registry,
            platform,
            purpose,
            &reusable,
            geometry,
        )?;
        let dependencies = built
            .dependencies
            .iter()
            .map(|id| {
                dep_version(id)
                    .cloned()
                    .map(|v| (*id, v))
                    .ok_or_else(|| format!("{map}: missing dependency {id}"))
            })
            .collect::<std::result::Result<BTreeMap<_, _>, _>>()?;
        built.entry.revision = key(&(&input, &dependencies, &models))?;
        built.entry.manifest.lighting_path = state.settings.lighting_path;
        built.entry.manifest.post_process = state.settings.post_process;
        let mut hashes = built.entry.hashes.clone();
        let encoded = built.cells.len();
        let mut written = vec![];
        built
            .cells
            .insert(built.entry.hierarchy_uid, built.hierarchy);
        let directory = built.entry.encode()?;
        hashes.insert(entry, digest(&directory));
        let index = Index {
            column_version,
            next_id: scene.next_id,
            next_order: built.next_order,
            request: request.clone(),
            input,
            dependencies,
            models,
            hashes,
            cells: built.reuse,
        };
        let data = serde_json::to_vec(&index)?;
        let version = digest(&data);
        // Verify the entire snapshot before restoring a single immutable
        // object. A GET never publishes new ownership or advances a head.
        if repair.is_some_and(|(_, expected)| version != expected) {
            return Err("repair version mismatch".into());
        }
        for (uid, raw) in built.cells.into_iter().chain([(entry, directory)]) {
            if repair.is_some_and(|(target, _)| target != uid) {
                continue;
            }
            let hash = &index.hashes[&uid];
            if self.object(hash).is_err() {
                store
                    .write_file_atomic(&self.maps.object_path(hash), &compress_fcook_bytes(raw)?)?;
                written.push(uid);
            }
        }
        if repair.is_none() {
            if self.store.file_hash_prefix(&source.source_file)? != source.source_hash {
                return Err("scene changed during build".into());
            }
            store.publish_immutable(&format!("{root}/versions/{version}.json"), &data)?;
            if purpose != Purpose::Play {
                for uid in index.hashes.keys() {
                    let owner = format!("{root}/owners/{uid}");
                    store.publish_immutable(&owner, map.as_bytes())?;
                }
            }
            store.write_file_atomic(&head, version.as_bytes())?;
        }
        Ok(Receipt {
            next_id: scene.next_id,
            next_order: built.next_order,
            entry_hash: index.hashes[&entry].clone(),
            version,
            entry,
            hit: false,
            encoded,
            written,
        })
    }

    fn map_object(&self, version: &str, uid: AssetUid) -> Result<CookedBytes> {
        let index = self.version_index(version)?;
        let hash = index.hashes.get(&uid).ok_or("unknown map object")?;
        let bytes = match self.object(hash) {
            Ok(data) => data,
            Err(_) => {
                let state = self.state.read().unwrap();
                // Project-wide changes (e.g. camera bookmarks) can leave the
                // exact snapshot valid. Only its immutable index can prove it.
                self.cook_map(&state, &index.request, Some((uid, version)))?;
                self.object(hash)?
            }
        };
        Ok(CookedBytes {
            etag: format!("\"{}\"", digest(&bytes)),
            bytes,
        })
    }

    pub(super) fn api_map(&self, body: &[u8]) -> HttpResponse {
        let Ok(req) = serde_json::from_slice::<Request>(body) else {
            return HttpResponse::text(400, "invalid map request");
        };
        let state = self.state.read().unwrap();
        if req.project_id != crate::native_project::project_id(&self.project_root)
            || req.revision != state.revision
        {
            return HttpResponse::text(409, "map base revision changed");
        }
        if (!req.upsert.is_empty()
            || !req.delete.is_empty()
            || !req.patches.is_empty()
            || req.volume_root.is_some()
            || !req.volumes.is_empty())
            && (self.read_only || req.purpose != Purpose::Play)
        {
            return HttpResponse::text(403, "map changes require writable Play");
        }
        match self.cook_map(&state, &req, None) {
            Ok(receipt) => HttpResponse::json(200, serde_json::to_vec(&receipt).unwrap())
                .with_header("Cache-Control", "no-store"),
            Err(e) => HttpResponse::text(500, format!("map {} build: {e}", req.map)),
        }
    }

    pub(super) fn api_map_object(&self, req: &HttpRequest, rest: &str) -> HttpResponse {
        let Some((version, uid)) = rest.split_once('/') else {
            return HttpResponse::text(400, "invalid map object path");
        };
        let Ok(uid) = AssetUid::parse(uid) else {
            return HttpResponse::text(400, "invalid UID");
        };
        match self.map_object(version, uid) {
            Ok(object) => {
                let cached = req.headers.get("if-none-match") == Some(&object.etag);
                HttpResponse::bytes(
                    if cached { 304 } else { 200 },
                    "application/octet-stream",
                    if cached { vec![] } else { object.bytes },
                )
                .with_header("ETag", object.etag)
                .with_header("Cache-Control", "no-store")
            }
            Err(e) => HttpResponse::text(404, e.to_string()),
        }
    }

    pub(super) fn try_cook_partition_asset(
        &self,
        platform: CookPlatform,
        uid: AssetUid,
    ) -> std::result::Result<Option<CookedBytes>, String> {
        let state = self.state.read().unwrap();
        let Some(map) = state.manifest_owners.get(&uid).copied().or_else(|| {
            let bytes = self
                .map_store()
                .read_file(&format!("{}/owners/{uid}", self.maps.root()))
                .ok()?;
            Some(AssetUid(bytes.try_into().ok()?))
        }) else {
            return Ok(None);
        };
        let request = Request {
            volumes: Default::default(),
            volume_root: None,
            project_id: crate::native_project::project_id(&self.project_root),
            revision: state.revision.clone(),
            map,
            platform,
            purpose: Purpose::Release,
            upsert: vec![],
            delete: BTreeSet::new(),
            patches: vec![],
        };
        let receipt = self
            .cook_map(&state, &request, None)
            .map_err(|e| e.to_string())?;
        drop(state);
        self.map_object(&receipt.version, uid)
            .map(Some)
            .map_err(|e| e.to_string())
    }
}
#[cfg(test)]
mod delivery_tests;
#[cfg(test)]
mod session_tests;
#[cfg(test)]
mod tests;
