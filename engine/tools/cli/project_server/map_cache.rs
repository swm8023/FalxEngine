//! A version points at an immutable owner index, never at "latest" files.
//! Mutable heads are replaced last. Play has no formal head.
use super::*;
use falx_editor::service::editor_changes::{MapRequest, Patch, Publication, SaveReply};
mod save;
use falx_build::{
    cook::{
        compress_fcook_bytes,
        map::{GeometryProjection, project_geometry, resolve_inputs},
        resolve_bindings,
    },
    partition::{CellBuild, build_map_incremental, world_manifest_uid_for_scene},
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

const ROOT: &str = ".falx/cache/maps-v7";
fn object_path(hash: &str) -> String {
    format!("{ROOT}/objects/{hash}")
}
fn head_path(map: AssetUid, platform: CookPlatform, purpose: Purpose) -> String {
    format!("{ROOT}/heads/{}/{purpose:?}/{map}", platform.as_str())
}
fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn key(value: &impl Serialize) -> Result<String> {
    Ok(digest(&serde_json::to_vec(value)?))
}

#[derive(Default)]
pub(super) struct Cache {
    #[cfg(test)]
    calls: std::sync::atomic::AtomicUsize,
    transient: MemoryWorkspaceStore,
    versions: Mutex<HashMap<String, Arc<Index>>>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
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
            .read_file(&format!("{ROOT}/versions/{version}.json"))?;
        if digest(&data) != version {
            return Err("damaged map index".into());
        }
        let index: Arc<Index> = Arc::new(serde_json::from_slice(&data)?);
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
        let bytes = self.map_store().read_file(&object_path(hash))?;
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
            "{ROOT}/inputs/{COOKER_VERSION}/{}/{uid}/{version}",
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
        repair: Option<AssetUid>,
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
            .ok_or("unknown scene")?;
        let entry = world_manifest_uid_for_scene(map);
        let input = key(&(
            MAP_VERSION,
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
        ))?;
        let head = if purpose == Purpose::Play {
            format!("{ROOT}/play/{input}")
        } else {
            head_path(map, platform, purpose)
        };
        let prior = self.head(&head);
        let dep_version = |uid: &AssetUid| {
            state
                .versions
                .get(uid)
                .or_else(|| state.registry.get(*uid).map(|r| &r.source_hash))
        };
        if repair.is_none()
            && let Some((version, index)) = &prior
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
                .is_some_and(|h| store.exists(&object_path(h)))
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
        let bytes = self.store.read_file(&source.source_file)?;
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
        if purpose != Purpose::Edit {
            scene.0 = scene.for_play()?;
        }
        // Resolve behavior defaults on this frozen document before partitioning.
        let mut snapshot = CookedAsset::Cell(falx_runtime::fileloader::world_format::CellAsset {
            entities: std::mem::take(&mut scene.entities),
            ..Default::default()
        });
        resolve_bindings(&mut snapshot, &state.registry, &|path| {
            self.store.read_file(path)
        })?;
        if let CookedAsset::Cell(cell) = snapshot {
            scene.entities = cell.entities;
        }
        let inputs = resolve_inputs(&scene, &state.registry.models, |uid| {
            self.geometry(state, platform, uid)
        })?;
        let mut models = BTreeMap::new();
        for uid in inputs
            .values()
            .filter_map(|v| v.model.as_ref().map(|m| m.definition.uid))
        {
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
        let previous = prior.or_else(|| {
            (purpose == Purpose::Play)
                .then(|| self.head(&head_path(map, platform, Purpose::Edit)))
                .flatten()
        });
        let mut reusable = previous
            .as_ref()
            .map(|(_, v)| v.cells.clone())
            .unwrap_or_default();
        reusable.retain(|id, c| {
            Some(*id) != repair && valid_hash(&c.hash) && store.exists(&object_path(&c.hash))
        });
        let mut built = build_map_incremental(
            &scene,
            &state.registry,
            platform,
            purpose,
            &input,
            &inputs,
            &reusable,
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
        for (uid, raw) in built.cells.into_iter().chain([(entry, directory)]) {
            let hash = &hashes[&uid];
            if self.object(hash).is_err() {
                store.write_file_atomic(&object_path(hash), &compress_fcook_bytes(raw)?)?;
                written.push(uid);
            }
        }
        if purpose != Purpose::Play {
            for uid in hashes.keys() {
                let owner = format!("{ROOT}/owners/{uid}");
                store.publish_immutable(&owner, map.as_bytes())?;
            }
        }
        let index = Index {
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
        if repair.is_some() {
            // Never advance a head during targeted recovery.
            return Ok(Receipt {
                next_id: scene.next_id,
                next_order: built.next_order,
                entry_hash: index.hashes[&entry].clone(),
                version,
                entry,
                hit: false,
                encoded,
                written,
            });
        }
        store.publish_immutable(&format!("{ROOT}/versions/{version}.json"), &data)?;
        if self.store.file_hash_prefix(&source.source_file)? != source.source_hash {
            return Err("scene changed during build".into());
        }
        store.write_file_atomic(&head, version.as_bytes())?;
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
                if index.request.revision != state.revision {
                    return Err("missing historical object".into());
                }
                let repaired = self.cook_map(&state, &index.request, Some(uid))?;
                if repaired.version != version {
                    return Err("repair version mismatch".into());
                }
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
        if (!req.upsert.is_empty() || !req.delete.is_empty() || !req.patches.is_empty())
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
                .read_file(&format!("{ROOT}/owners/{uid}"))
                .ok()?;
            Some(AssetUid(bytes.try_into().ok()?))
        }) else {
            return Ok(None);
        };
        let request = Request {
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
mod session_tests;
#[cfg(test)]
mod tests;
