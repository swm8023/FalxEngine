#[cfg(test)]
mod animation_graph_tests;
mod compression;
mod documents;
mod map_cache;
mod volume;
#[cfg(test)]
mod volume_tests;

use crate::{Result, animation_thumbnail, export, mesh_thumbnail, project_assets};
use falx_build::{
    compress::decompress_to_rgba8,
    cook::{
        COOKER_VERSION, CacheIndex, CacheIndexEntry, cache_index_rel_path, cook_builtin,
        cook_record_uncached, cooked_cache_rel_path, encode_fcook_storage, record_rule_hash,
    },
    ibl::companion_paths,
    import_gltf::import_gltf,
    import_texture::{decode_hdr_rgba32f, downsample_rgba8},
    meta::{AssetMeta, CookPlatform, MetaKind, TEXTURE_SETTINGS_PATH, TextureSettings},
    project::{ProjectManifest, RenderSettings},
    registry::{
        AssetRecord, AssetRegistry, classify_external_source, find_referencers_in_store,
        scan_store_with_options, source_to_package_path, update_model_meta,
    },
    store::{DiskWorkspaceStore, WorkspaceStore},
};
use falx_editor::{asset_ops::model_inspection, service::animation_graph};
use falx_runtime::{
    fileloader::{
        cooked::CookedAsset,
        uid::{AssetUid, ResourceKind},
    },
    filesystem::validate_path,
    foundation::binary::{hex_encode, sha256},
    platform::http_server::{HttpRequest, HttpResponse, RouteResult},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::{Arc, Condvar, Mutex, RwLock},
};
use zip::{ZipWriter, write::SimpleFileOptions};

type SingleflightEntry = Arc<(
    Mutex<Option<std::result::Result<CookedBytes, String>>>,
    Condvar,
)>;

#[derive(Clone)]
struct CookedBytes {
    bytes: Vec<u8>,
    etag: String,
}

struct ProjectState {
    gameplay_files: Vec<(String, Option<String>)>,
    manifest_owners: BTreeMap<AssetUid, AssetUid>,
    revision: String,
    versions: BTreeMap<AssetUid, String>,
    texture_versions: BTreeMap<CookPlatform, BTreeMap<AssetUid, String>>,
    manifest: ProjectManifest,
    settings: RenderSettings,
    registry: AssetRegistry,
    cache_indices: BTreeMap<CookPlatform, CacheIndex>,
    thumb_index: BTreeMap<String, String>,
}

/// Single-project backend server providing:
/// - `LazyCookVfs` (`GET /.falx/cache/<platform>/<uid>.fcook`) with per-(platform, uid) singleflight
/// - `GET /.falx/thumbnails/<uid>.png` cached backend thumbnail generation
/// - Strict isolation forbidding direct HTTP reads of raw `/assets/*` source binaries
/// - Full `/api/*` editing, inspection, import, shader compile, export & archive endpoints
pub struct ProjectServer {
    maps: map_cache::Cache,
    workspace_root: PathBuf,
    project_root: PathBuf,
    store: DiskWorkspaceStore,
    read_only: bool,
    state: RwLock<ProjectState>,
    bootstrap: Mutex<compression::Bootstrap>,
    startup_response: Mutex<compression::Bootstrap>,
    inflight_cook: Mutex<HashMap<(CookPlatform, AssetUid), SingleflightEntry>>,
    shader_build: Mutex<()>,
    shader_files: RwLock<HashMap<String, PathBuf>>,
    thumbnail_generation: Mutex<()>,
    import_lock: Mutex<()>,
    export_lock: Mutex<()>,
    #[cfg(test)]
    cook_counter: std::sync::atomic::AtomicUsize,
}

#[derive(Deserialize)]
struct SaveFilesRequest {
    #[serde(default)]
    volume_map: Option<volume::MapSnapshot>,
    #[serde(default)]
    base_hashes: Option<BTreeMap<String, String>>,
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    writes: BTreeMap<String, String>,
    #[serde(default)]
    deletes: Vec<String>,
}

#[derive(Deserialize)]
struct MoveAssetRequest {
    uid: String,
    new_path: String,
}

#[derive(Deserialize)]
struct DeleteAssetRequest {
    uid: String,
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize)]
struct ExtractSubRequest {
    sub_name: String,
    #[serde(default)]
    folder: String,
}

impl ProjectServer {
    pub fn open(workspace_root: PathBuf, project_root: PathBuf, read_only: bool) -> Result<Self> {
        if !project_root.join("project.toml").is_file() {
            return Err(format!(
                "project directory {} is missing project.toml",
                project_root.display()
            )
            .into());
        }
        let store = DiskWorkspaceStore::new(&project_root)?;
        let project_root = store.root().to_owned();
        let state = Self::load_state(&store, !read_only)?;
        let mut server = Self {
            maps: map_cache::Cache::default(),
            workspace_root,
            project_root,
            store,
            read_only,
            state: RwLock::new(state),
            bootstrap: Mutex::default(),
            startup_response: Mutex::default(),
            inflight_cook: Mutex::new(HashMap::new()),
            shader_build: Mutex::new(()),
            shader_files: RwLock::new(HashMap::new()),
            thumbnail_generation: Mutex::new(()),
            import_lock: Mutex::new(()),
            export_lock: Mutex::new(()),
            #[cfg(test)]
            cook_counter: std::sync::atomic::AtomicUsize::new(0),
        };
        let initial = server.api_bootstrap();
        server.bootstrap.get_mut().unwrap().prepare(&initial);
        Ok(server)
    }

    fn load_state(store: &DiskWorkspaceStore, write_missing_meta: bool) -> Result<ProjectState> {
        Self::scan_state(store, write_missing_meta, true)
    }

    fn scan_state(
        store: &DiskWorkspaceStore,
        write_missing_meta: bool,
        publish_index: bool,
    ) -> Result<ProjectState> {
        let manifest = ProjectManifest::parse(&store.read_file("project.toml")?)?;
        let settings = if store.exists("settings/render.toml") {
            RenderSettings::parse(&store.read_file("settings/render.toml")?)?
        } else {
            RenderSettings::default()
        };
        let (registry, _) = scan_store_with_options(store, write_missing_meta, publish_index)?;
        if registry
            .get(manifest.entry_scene)
            .is_none_or(|r| r.kind != ResourceKind::Scene)
        {
            return Err(format!(
                "project.toml entry_scene {} not found under assets/; incompatible map caches require source to rebuild",
                manifest.entry_scene
            )
            .into());
        }
        let mut cache_indices = BTreeMap::new();
        for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
            let idx = store
                .read_file(&cache_index_rel_path(platform))
                .ok()
                .and_then(|b| CacheIndex::parse(&b))
                .unwrap_or_default();
            cache_indices.insert(platform, idx);
        }
        let thumb_index: BTreeMap<String, String> = store
            .read_file(".falx/thumbnails/index.json")
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        // Compute the version once per index update, never per client connection.
        let mut meta_hashes = HashMap::new();
        let mut versions = BTreeMap::new();
        let mut texture_versions = BTreeMap::<_, BTreeMap<_, _>>::new();
        let texture_settings = TextureSettings::load(store)?;
        for rec in registry.records.values().filter(|r| !r.is_builtin) {
            // A platform override or an inherited project default changes
            // only references using that effective rule.
            if rec.kind == ResourceKind::Texture
                && let Some(path) = &rec.meta_file
                && let Ok(bytes) = store.read_file(path)
            {
                let meta = AssetMeta::parse(path, &bytes)?;
                for platform in [CookPlatform::Pc, CookPlatform::Web, CookPlatform::Android] {
                    let rule = meta.rule_hash_with_settings(platform, &texture_settings);
                    let version = sha256(&serde_json::to_vec(&(rec, rule))?);
                    texture_versions
                        .entry(platform)
                        .or_default()
                        .insert(rec.uid, hex_encode(&version));
                }
                meta_hashes.insert(path, Some(hex_encode(&sha256(&bytes)[..16])));
            }
            let meta = rec.meta_file.as_ref().map(|path| {
                meta_hashes
                    .entry(path)
                    .or_insert_with(|| store.file_hash_prefix(path).ok())
                    .clone()
            });
            let digest = sha256(&serde_json::to_vec(&(rec, meta))?);
            versions.insert(rec.uid, hex_encode(&digest[..16]));
        }
        let mut gameplay_files: Vec<(String, Option<String>)> = store
            .list_files()?
            .into_iter()
            .filter(|p| {
                p.starts_with("gameplay/")
                    && !p.ends_with(".meta")
                    && !p.split('/').any(|seg| seg.starts_with('.'))
            })
            .map(|p| {
                let hash = store.file_hash_prefix(&p).ok();
                (p, hash)
            })
            .collect();
        gameplay_files.sort();
        let revision = Self::revision(
            store,
            &manifest,
            &settings,
            &versions,
            &registry.model_hashes,
            &gameplay_files,
        )?;
        Ok(ProjectState {
            gameplay_files,
            manifest_owners: ProjectState::map_owners(&registry),
            revision,
            versions,
            texture_versions,
            manifest,
            settings,
            registry,
            cache_indices,
            thumb_index,
        })
    }

    fn revision(
        store: &DiskWorkspaceStore,
        manifest: &ProjectManifest,
        settings: &RenderSettings,
        versions: &BTreeMap<AssetUid, String>,
        models: &BTreeMap<AssetUid, String>,
        gameplay_files: &[(String, Option<String>)],
    ) -> Result<String> {
        Ok(hex_encode(&sha256(&serde_json::to_vec(&(
            manifest,
            settings,
            versions,
            models,
            gameplay_files,
            store.read_file("settings/window.toml").ok(),
            store.read_file(TEXTURE_SETTINGS_PATH).ok(),
            store.read_file("settings/views.json").ok(),
            store.read_file("cameras.json").ok(),
        ))?)))
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }

    #[allow(dead_code)]
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn asset_count(&self) -> usize {
        self.state.read().unwrap().registry.records.len()
    }

    pub fn route(&self, req: HttpRequest) -> RouteResult {
        if req.path.starts_with("/cloud/") {
            return falx_runtime::fileloader::release::route(
                &self.project_root.join(".falx/deploy"),
                &req,
            );
        }
        // Only serve artifacts published by this project's manifest. Never join a
        // caller-provided path to either the shared or project cache directory.
        if req.path.starts_with("/.falx/cache/shaders/") {
            if let Some(path) = self.shader_files.read().unwrap().get(&req.path)
                && path.symlink_metadata().is_ok_and(|m| m.is_file())
                && path.canonicalize().is_ok_and(|p| p == *path)
            {
                return RouteResult::StaticFile(path.clone());
            }
            return RouteResult::Handled(HttpResponse::text(404, "unknown shader object"));
        }
        // 1. Unified VFS Cooked Cache Route: GET/HEAD /.falx/cache/<platform>/<uid>.fcook
        if let Some(rest) = req.path.strip_prefix("/.falx/cache/") {
            return self.handle_cooked_route(&req, rest);
        }

        // 2. Backend Thumbnail VFS Route: GET/HEAD /.falx/thumbnails/<uid>.png
        if let Some(rest) = req.path.strip_prefix("/.falx/thumbnails/") {
            return RouteResult::Handled(self.handle_thumbnail_route(&req, rest));
        }

        // 3. Block direct access to raw project sources & legacy manifest.
        if req.path.starts_with("/assets/")
            || req.path == "/project.toml"
            || req.path.starts_with("/settings/")
        {
            return RouteResult::Handled(HttpResponse::text(
                403,
                "raw project files are not exposed; request cooked assets via /.falx/cache/<platform>/<uid>.fcook",
            ));
        }
        if req.path == "/.falx/manifest.json" || req.path.starts_with("/.falx/") {
            return RouteResult::Handled(HttpResponse::text(404, "not found"));
        }

        // 4. Project API endpoints.
        if req.path.starts_with("/api/") {
            let response = self.handle_api(&req);
            let cache = if req.path == "/api/project/document" {
                &self.startup_response
            } else {
                &self.bootstrap
            };
            return RouteResult::Handled(compression::api_response(&req, response, cache));
        }

        RouteResult::NotHandled
    }

    fn handle_cooked_route(&self, req: &HttpRequest, rest: &str) -> RouteResult {
        if !matches!(req.method.as_str(), "GET" | "HEAD") {
            return RouteResult::Handled(
                HttpResponse::text(405, "method not allowed").with_header("Allow", "GET, HEAD"),
            );
        }
        let Some((platform_str, file)) = rest.split_once('/') else {
            return RouteResult::Handled(HttpResponse::text(400, "invalid cooked asset path"));
        };
        let Some(uid_str) = file.strip_suffix(".fcook") else {
            return RouteResult::Handled(HttpResponse::text(404, "not found"));
        };
        let Ok(platform) = CookPlatform::parse(platform_str) else {
            return RouteResult::Handled(HttpResponse::text(
                400,
                format!("invalid platform: {platform_str}"),
            ));
        };
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return RouteResult::Handled(HttpResponse::text(
                400,
                format!("invalid asset uid: {uid_str}"),
            ));
        };

        // Zero-allocation streaming fast path when disk cache is already fresh and no conditional ETag check is sent.
        if !req.headers.contains_key("if-none-match")
            && let Some(path) = self.try_fresh_cache_file_path(platform, uid)
        {
            return RouteResult::StaticFile(path);
        }

        match self.get_or_cook_fcook(platform, uid) {
            Ok(cooked) => {
                if req
                    .headers
                    .get("if-none-match")
                    .is_some_and(|v| v.trim() == cooked.etag)
                {
                    return RouteResult::Handled(
                        HttpResponse::bytes(304, "application/octet-stream", Vec::new())
                            .with_header("ETag", cooked.etag)
                            .with_header("Cache-Control", "no-store"),
                    );
                }
                RouteResult::Handled(
                    HttpResponse::bytes(200, "application/octet-stream", cooked.bytes)
                        .with_header("ETag", cooked.etag)
                        .with_header("Cache-Control", "no-store"),
                )
            }
            Err(err) if err.contains("unregistered asset uid") => {
                RouteResult::Handled(HttpResponse::text(404, err))
            }
            Err(err) => RouteResult::Handled(HttpResponse::text(
                500,
                format!("cook failed for {uid}: {err}"),
            )),
        }
    }

    // Served documents include entity/asset defaults from the current Rust declarations.
    // Keep their cache distinct from the raw documents used by the offline cooker.
    fn served_rule_hash(
        &self,
        record: &AssetRecord,
        platform: CookPlatform,
    ) -> falx_runtime::foundation::Result<String> {
        if record.kind.is_volume() {
            return falx_build::volume::rule_hash(
                &self.state.read().unwrap().registry,
                record,
                |p| self.store.read_file(p),
            );
        }
        let mut rule = record_rule_hash(&self.store, record, platform)?;
        if matches!(record.kind, ResourceKind::Scene | ResourceKind::UiLayout) {
            let state = self.state.read().unwrap();
            for behavior in state
                .registry
                .records
                .values()
                .filter(|r| r.kind == ResourceKind::Behavior)
            {
                rule.push_str(&behavior.uid.to_canonical());
                rule.push_str(&behavior.source_hash);
            }
            rule = format!("bindings:{}", hex_encode(&sha256(rule.as_bytes())[..16]));
        }
        Ok(rule)
    }

    fn try_fresh_cache_file_path(&self, platform: CookPlatform, uid: AssetUid) -> Option<PathBuf> {
        let (record, entry) = {
            let guard = self.state.read().unwrap();
            let record = guard.registry.get(uid)?.clone();
            if record.is_builtin {
                return None;
            }
            let entry = guard
                .cache_indices
                .get(&platform)?
                .entries
                .get(&uid)
                .filter(|e| {
                    e.kind == record.kind
                        && e.source_hash == record.source_hash
                        && e.cooker_version == COOKER_VERSION
                })
                .cloned()?;
            (record, entry)
        };
        let rule_hash = self.served_rule_hash(&record, platform).ok()?;
        if entry.rule_hash != rule_hash {
            return None;
        }
        let cache_rel = cooked_cache_rel_path(platform, uid);
        if self.store.file_len(&cache_rel).ok() != Some(entry.byte_len)
            || (record.kind == ResourceKind::Scene
                && hex_encode(&self.store.file_digest(&cache_rel).ok()?) != entry.content_hash)
        {
            return None;
        }
        Some(self.project_root.join(cache_rel))
    }

    fn get_or_cook_fcook(
        &self,
        platform: CookPlatform,
        uid: AssetUid,
    ) -> std::result::Result<CookedBytes, String> {
        let record = {
            let guard = self.state.read().unwrap();
            guard.registry.get(uid).cloned()
        };
        let Some(record) = record else {
            if let Some(partition_bytes) = self.try_cook_partition_asset(platform, uid)? {
                return Ok(partition_bytes);
            }
            return Err(format!("unregistered asset uid {uid}"));
        };

        if record.is_builtin {
            let cooked = cook_builtin(uid).map_err(|e| e.0)?;
            let bytes = encode_fcook_storage(&cooked).map_err(|e| e.0)?;
            let etag = format!("\"{}\"", hex_encode(&sha256(&bytes)));
            return Ok(CookedBytes { bytes, etag });
        }

        let rule_hash = self.served_rule_hash(&record, platform).map_err(|e| e.0)?;
        let cache_rel = cooked_cache_rel_path(platform, uid);

        // Fast path: check disk cache freshness without entering singleflight.
        if let Some(hit) = self.try_read_fresh_cache(platform, &record, &rule_hash, &cache_rel) {
            return Ok(hit);
        }

        // Singleflight deduplication per (platform, uid).
        let (slot, is_leader) = {
            let mut map = self.inflight_cook.lock().unwrap();
            if let Some(existing) = map.get(&(platform, uid)) {
                (Arc::clone(existing), false)
            } else {
                let entry: SingleflightEntry = Arc::new((Mutex::new(None), Condvar::new()));
                map.insert((platform, uid), Arc::clone(&entry));
                (entry, true)
            }
        };

        if !is_leader {
            let (lock, cv) = &*slot;
            let mut result_guard = lock.lock().unwrap();
            while result_guard.is_none() {
                result_guard = cv.wait(result_guard).unwrap();
            }
            return result_guard
                .clone()
                .unwrap_or_else(|| Err("cook worker aborted".into()));
        }

        // Leader executes cook, persists atomically, updates cache index, and wakes waiters.
        let outcome = (|| -> std::result::Result<CookedBytes, String> {
            // Re-check cache in case another leader just finished right before us.
            if let Some(hit) = self.try_read_fresh_cache(platform, &record, &rule_hash, &cache_rel)
            {
                return Ok(hit);
            }
            #[cfg(test)]
            self.cook_counter
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);

            let mut cooked = if record.kind.is_volume() {
                falx_build::volume::cook(&self.state.read().unwrap().registry, &record, |p| {
                    self.store.read_file(p)
                })
            } else {
                cook_record_uncached(&self.store, &record, platform)
            }
            .map_err(|e| e.0)?;
            if matches!(record.kind, ResourceKind::Scene | ResourceKind::UiLayout) {
                falx_build::cook::resolve_bindings(
                    &mut cooked,
                    &self.state.read().unwrap().registry,
                    &|path| self.store.read_file(path),
                )
                .map_err(|e| e.0)?;
            }
            let bytes = encode_fcook_storage(&cooked).map_err(|e| e.0)?;
            let content_hash = hex_encode(&sha256(&bytes));
            let byte_len = bytes.len() as u64;
            self.store
                .write_file_atomic(&cache_rel, &bytes)
                .map_err(|e| e.0)?;

            {
                let mut guard = self.state.write().unwrap();
                let idx = guard.cache_indices.entry(platform).or_default();
                idx.entries.insert(
                    uid,
                    CacheIndexEntry {
                        kind: record.kind,
                        source_hash: record.source_hash.clone(),
                        rule_hash: rule_hash.clone(),
                        cooker_version: COOKER_VERSION,
                        content_hash: content_hash.clone(),
                        byte_len,
                    },
                );
                let idx_bytes = idx.to_json_bytes().map_err(|e| e.0)?;
                let _ = self
                    .store
                    .write_file_atomic(&cache_index_rel_path(platform), &idx_bytes);
            }

            Ok(CookedBytes {
                bytes,
                etag: format!("\"{content_hash}\""),
            })
        })();

        {
            let mut map = self.inflight_cook.lock().unwrap();
            map.remove(&(platform, uid));
        }
        {
            let (lock, cv) = &*slot;
            let mut res = lock.lock().unwrap();
            *res = Some(outcome.clone());
            cv.notify_all();
        }
        outcome
    }

    fn try_read_fresh_cache(
        &self,
        platform: CookPlatform,
        record: &AssetRecord,
        rule_hash: &str,
        cache_rel: &str,
    ) -> Option<CookedBytes> {
        let entry = {
            let guard = self.state.read().unwrap();
            guard
                .cache_indices
                .get(&platform)?
                .entries
                .get(&record.uid)
                .filter(|e| {
                    e.kind == record.kind
                        && e.source_hash == record.source_hash
                        && e.rule_hash == rule_hash
                        && e.cooker_version == COOKER_VERSION
                })
                .cloned()?
        };
        if self.store.file_len(cache_rel).ok() != Some(entry.byte_len) {
            return None;
        }
        let bytes = self.store.read_file(cache_rel).ok()?;
        if !entry.matches_bytes(&bytes) {
            return None;
        }
        Some(CookedBytes {
            bytes,
            etag: format!("\"{}\"", entry.content_hash),
        })
    }

    fn handle_thumbnail_route(&self, req: &HttpRequest, rest: &str) -> HttpResponse {
        if !matches!(req.method.as_str(), "GET" | "HEAD") {
            return HttpResponse::text(405, "method not allowed").with_header("Allow", "GET, HEAD");
        }
        let Some(uid_str) = rest.strip_suffix(".png") else {
            return HttpResponse::text(404, "thumbnail not found");
        };
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, "invalid thumbnail uid");
        };
        let record = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) => r,
                None => return HttpResponse::text(404, "asset not found"),
            }
        };
        if !matches!(
            record.kind,
            ResourceKind::Texture
                | ResourceKind::Ibl
                | ResourceKind::Material
                | ResourceKind::Mesh
                | ResourceKind::AnimationClip
                | ResourceKind::AnimationGraph
        ) || record.is_builtin
        {
            return HttpResponse::text(404, "thumbnail uses client vector icon");
        }

        let thumb_key = format!(
            "{}{}:{}",
            match record.kind {
                ResourceKind::Texture => "fit:",
                ResourceKind::Material | ResourceKind::Mesh => "pbr-v3:",
                ResourceKind::AnimationClip | ResourceKind::AnimationGraph => "anim-v1:",
                _ => "",
            },
            record.source_hash,
            record_rule_hash(&self.store, &record, CookPlatform::Web).unwrap_or_default()
        );
        let thumb_rel = format!(".falx/thumbnails/{uid}.png");
        let response = |bytes| {
            HttpResponse::bytes(200, "image/png", bytes)
                .with_header("ETag", format!("\"{thumb_key}\""))
                .with_header("Cache-Control", "no-store")
        };
        let cached = || {
            let hit = self
                .state
                .read()
                .unwrap()
                .thumb_index
                .get(&uid.to_canonical())
                == Some(&thumb_key);
            if hit {
                self.store.read_file(&thumb_rel).ok()
            } else {
                None
            }
        };
        if let Some(bytes) = cached() {
            return response(bytes);
        }

        // Only one cold preview may compete with scene loads. Hot PNG reads and
        // cooked asset requests never acquire this lock. Recheck after waiting.
        let _generation = self.thumbnail_generation.lock().unwrap();
        if let Some(bytes) = cached() {
            return response(bytes);
        }
        match self.generate_thumbnail_png(&record) {
            Ok(png_bytes) => {
                if self.store.write_file_atomic(&thumb_rel, &png_bytes).is_ok() {
                    let index = {
                        let mut guard = self.state.write().unwrap();
                        guard
                            .thumb_index
                            .insert(uid.to_canonical(), thumb_key.clone());
                        guard.thumb_index.clone()
                    };
                    if let Ok(bytes) = serde_json::to_vec(&index) {
                        let _ = self
                            .store
                            .write_file_atomic(".falx/thumbnails/index.json", &bytes);
                    }
                }
                response(png_bytes)
            }
            Err(err) => HttpResponse::text(500, format!("thumbnail generation failed: {err}")),
        }
    }

    fn generate_thumbnail_png(&self, record: &AssetRecord) -> std::result::Result<Vec<u8>, String> {
        const SIZE: u32 = 128;
        match record.kind {
            ResourceKind::Texture => {
                let cooked = self.get_or_cook_fcook(CookPlatform::Web, record.uid)?;
                let CookedAsset::Texture(tex) =
                    CookedAsset::decode(ResourceKind::Texture, &cooked.bytes).map_err(|e| e.0)?
                else {
                    return Err("invalid cooked texture".into());
                };
                // Pick the smallest mip that still has at least 128px on its longer edge.
                let mip_idx = tex
                    .mips
                    .iter()
                    .rposition(|m| m.width.max(m.height) >= SIZE)
                    .unwrap_or(0);
                let mip = &tex.mips[mip_idx];
                let rgba = decompress_to_rgba8(&mip.data, mip.width, mip.height, tex.format)
                    .map_err(|e| e.0)?;
                let scale = SIZE as f32 / mip.width.max(mip.height) as f32;
                let w = ((mip.width as f32 * scale).round() as u32).max(1);
                let h = ((mip.height as f32 * scale).round() as u32).max(1);
                let thumb = if (mip.width, mip.height) == (w, h) {
                    rgba
                } else {
                    downsample_rgba8(&rgba, mip.width, mip.height, w, h, tex.format.is_srgb())
                };
                encode_png_rgba8(&thumb, w, h)
            }
            ResourceKind::Ibl => {
                let hdr_bytes = self.store.read_file(&record.source_file).map_err(|e| e.0)?;
                let (w, h, pixels) = decode_hdr_rgba32f(&hdr_bytes).map_err(|e| e.0)?;
                let mut out = vec![0_u8; (SIZE * SIZE * 4) as usize];
                for dy in 0..SIZE {
                    let sy = ((dy as usize * h as usize) / SIZE as usize).min(h as usize - 1);
                    for dx in 0..SIZE {
                        let sx = ((dx as usize * w as usize) / SIZE as usize).min(w as usize - 1);
                        let p = pixels[sy * w as usize + sx];
                        let tm = |v: f32| {
                            let c = v.max(0.0);
                            ((c / (1.0 + c)).powf(1.0 / 2.2).clamp(0.0, 1.0) * 255.0).round() as u8
                        };
                        let di = ((dy * SIZE + dx) * 4) as usize;
                        out[di] = tm(p[0]);
                        out[di + 1] = tm(p[1]);
                        out[di + 2] = tm(p[2]);
                        out[di + 3] = 255;
                    }
                }
                encode_png_rgba8(&out, SIZE, SIZE)
            }
            ResourceKind::Material => {
                let surface = self.thumbnail_surface(record.uid)?;
                let rgba = render_material_sphere_rgba8(&surface, SIZE);
                encode_png_rgba8(&rgba, SIZE, SIZE)
            }
            ResourceKind::Mesh => {
                let cooked = self.get_or_cook_fcook(CookPlatform::Web, record.uid)?;
                let CookedAsset::Mesh(mesh) =
                    CookedAsset::decode(ResourceKind::Mesh, &cooked.bytes).map_err(|e| e.0)?
                else {
                    return Err("invalid cooked mesh".into());
                };
                let rgba = mesh_thumbnail::render(&mesh, SIZE, |uid| {
                    if uid == falx_runtime::fileloader::uid::builtin_uids::default_material() {
                        return None;
                    }
                    self.thumbnail_surface(uid).ok()
                });
                encode_png_rgba8(&rgba, SIZE, SIZE)
            }
            ResourceKind::AnimationClip => {
                let cooked = self.get_or_cook_fcook(CookPlatform::Web, record.uid)?;
                let CookedAsset::AnimationClip(clip) =
                    CookedAsset::decode(ResourceKind::AnimationClip, &cooked.bytes)
                        .map_err(|e| e.0)?
                else {
                    return Err("invalid cooked animation clip".into());
                };
                let mesh = self.find_skeleton_mesh_for_clip(record)?;
                let rgba = animation_thumbnail::render_clip_thumbnail(&mesh, &clip, SIZE, |uid| {
                    if uid == falx_runtime::fileloader::uid::builtin_uids::default_material() {
                        return None;
                    }
                    self.thumbnail_surface(uid).ok()
                });
                encode_png_rgba8(&rgba, SIZE, SIZE)
            }
            ResourceKind::AnimationGraph => {
                let cooked = self.get_or_cook_fcook(CookPlatform::Web, record.uid)?;
                let CookedAsset::AnimationGraph(program) =
                    CookedAsset::decode(ResourceKind::AnimationGraph, &cooked.bytes)
                        .map_err(|e| e.0)?
                else {
                    return Err("invalid cooked animation graph".into());
                };
                let mesh_cooked =
                    self.get_or_cook_fcook(CookPlatform::Web, program.source.skeleton)?;
                let CookedAsset::Mesh(mesh) =
                    CookedAsset::decode(ResourceKind::Mesh, &mesh_cooked.bytes)
                        .map_err(|e| e.0)?
                else {
                    return Err("invalid cooked skeleton mesh".into());
                };
                let mut clips = Vec::with_capacity(program.source.clips.len());
                for clip_ref in &program.source.clips {
                    let clip_cooked = self.get_or_cook_fcook(CookPlatform::Web, clip_ref.asset)?;
                    let CookedAsset::AnimationClip(clip) =
                        CookedAsset::decode(ResourceKind::AnimationClip, &clip_cooked.bytes)
                            .map_err(|e| e.0)?
                    else {
                        return Err(format!("invalid cooked clip {}", clip_ref.asset));
                    };
                    clips.push(Arc::new(clip));
                }
                let rgba = animation_thumbnail::render_graph_thumbnail(
                    &mesh,
                    &Arc::new(program),
                    clips,
                    SIZE,
                    |uid| {
                        if uid == falx_runtime::fileloader::uid::builtin_uids::default_material() {
                            return None;
                        }
                        self.thumbnail_surface(uid).ok()
                    },
                );
                encode_png_rgba8(&rgba, SIZE, SIZE)
            }
            _ => Err("unsupported thumbnail kind".into()),
        }
    }

    fn find_skeleton_mesh_for_clip(
        &self,
        record: &AssetRecord,
    ) -> std::result::Result<falx_runtime::fileloader::cooked::MeshAsset, String> {
        let candidates: Vec<AssetUid> = {
            let guard = self.state.read().unwrap();
            let mut same_source = Vec::new();
            let mut others = Vec::new();
            for rec in guard.registry.records.values() {
                if rec.kind != ResourceKind::Mesh || rec.is_builtin {
                    continue;
                }
                if rec.source_file == record.source_file {
                    same_source.push(rec.uid);
                } else if rec.sub_name.is_some() {
                    others.push(rec.uid);
                }
            }
            same_source.extend(others);
            same_source
        };
        for mesh_uid in candidates {
            let Ok(cooked) = self.get_or_cook_fcook(CookPlatform::Web, mesh_uid) else {
                continue;
            };
            let Ok(CookedAsset::Mesh(mesh)) =
                CookedAsset::decode(ResourceKind::Mesh, &cooked.bytes)
            else {
                continue;
            };
            if mesh
                .binding
                .as_ref()
                .is_some_and(|b| !b.rig.nodes.is_empty())
            {
                return Ok(mesh);
            }
        }
        Err("no rigged skeleton mesh available for clip thumbnail".into())
    }

    fn thumbnail_surface(
        &self,
        uid: AssetUid,
    ) -> std::result::Result<mesh_thumbnail::Surface, String> {
        let cooked = self.get_or_cook_fcook(CookPlatform::Web, uid)?;
        let CookedAsset::Material(material) =
            CookedAsset::decode(ResourceKind::Material, &cooked.bytes).map_err(|e| e.0)?
        else {
            return Err("invalid cooked material".into());
        };
        let load_texture = |tex_uid| {
            let bytes = self.get_or_cook_fcook(CookPlatform::Web, tex_uid).ok()?;
            let CookedAsset::Texture(tex) =
                CookedAsset::decode(ResourceKind::Texture, &bytes.bytes).ok()?
            else {
                return None;
            };
            let mip = tex
                .mips
                .iter()
                .rev()
                .find(|m| m.width.max(m.height) >= 256)
                .or_else(|| tex.mips.first())?;
            let rgba = decompress_to_rgba8(&mip.data, mip.width, mip.height, tex.format).ok()?;
            Some(mesh_thumbnail::Texture {
                width: mip.width,
                height: mip.height,
                rgba,
            })
        };
        let albedo_uid = material
            .textures
            .get("base_color_map")
            .or_else(|| material.textures.get("base_color_texture"))
            .copied()
            .flatten();
        let emissive_uid = material
            .textures
            .get("emissive_map")
            .or_else(|| material.textures.get("emissive_texture"))
            .copied()
            .flatten();
        Ok(mesh_thumbnail::Surface {
            albedo: albedo_uid.and_then(load_texture),
            emissive: emissive_uid.and_then(load_texture),
            material,
        })
    }

    fn handle_api(&self, req: &HttpRequest) -> HttpResponse {
        match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/api/editor/capabilities") => {
                let guard = self.state.read().unwrap();
                match crate::native_project::capabilities(&self.project_root, &guard.revision) {
                    Ok(body) => HttpResponse::json(200, body),
                    Err(e) => HttpResponse::text(500, e.to_string()),
                }
            }
            ("PUT", "/api/project/map") => self
                .api_save_map(&req.body)
                .with_header("Cache-Control", "no-store"),
            ("POST", "/api/project/map") => self.api_map(&req.body),
            ("GET" | "HEAD", path) if path.starts_with("/api/project/map/") => {
                self.api_map_object(req, &path["/api/project/map/".len()..])
            }
            ("GET", "/api/project/bootstrap") => self.api_bootstrap(),
            ("GET", "/api/project/analyze") => self.api_analyze(req.query.as_deref()),
            ("GET", "/api/project/document") => self.api_document(req.query.as_deref()),
            ("GET", "/api/project/catalog") => self.api_catalog(req.query.as_deref()),
            ("GET", "/api/project/gameplay") => self.api_play_index(),
            ("POST", "/api/project/volume") => self.api_volume(&req.body),
            ("POST", "/api/project/rescan") if !req.body.is_empty() => self.api_refresh(&req.body),
            ("POST", "/api/project/rescan") => self.api_rescan(),
            ("PUT", "/api/project/files") => self.api_save_files(&req.body),
            ("POST", "/api/assets/import") => self.api_import_asset(req),
            ("POST", "/api/assets/move") => self.api_move_asset(&req.body),
            ("POST", "/api/assets/delete") => self.api_delete_asset(&req.body),
            ("POST", "/api/animation/compression-stats") => {
                self.api_animation_compression_stats(&req.body)
            }
            ("POST", "/api/animation/retarget") => self.api_animation_retarget(&req.body),
            ("POST", "/api/gameplay/build") => self.api_gameplay_build(req.query.as_deref()),
            ("GET", "/api/shaders/manifest") => self.api_shader_manifest(req.query.as_deref()),
            ("POST", "/api/shaders/compile") => self.api_compile_shaders(req.query.as_deref()),
            ("POST", "/api/shaders/compile-one") => {
                self.api_compile_single_shader(req.query.as_deref())
            }
            ("GET", "/api/shaders/watch") => self.api_watch_shaders(req.query.as_deref()),
            ("GET", "/api/project/archive.zip") => self.api_download_archive(),
            _ => {
                if req.method == "GET"
                    && let Some(rest) = req.path.strip_prefix("/api/shaders/")
                    && let Some(uid_str) = rest.strip_suffix("/inspect")
                {
                    return self.api_inspect_shader(uid_str, req.query.as_deref());
                }
                if req.method == "POST"
                    && let Some(rest) = req.path.strip_prefix("/api/materials/")
                    && let Some(uid_str) = rest.strip_suffix("/clean-ghost-textures")
                {
                    return self.api_clean_ghost_textures(uid_str, &req.body);
                }
                if req.method == "POST"
                    && let Some(rest) = req.path.strip_prefix("/api/textures/")
                    && let Some(uid_str) = rest.strip_suffix("/fix-srgb")
                {
                    return self.api_fix_texture_srgb(uid_str, &req.body);
                }
                if req.method == "GET"
                    && let Some(rest) = req.path.strip_prefix("/api/textures/")
                    && let Some(uid_str) = rest.strip_suffix("/inspect")
                {
                    return self.api_inspect_texture(uid_str, req.query.as_deref());
                }
                if req.method == "GET"
                    && let Some(rest) = req.path.strip_prefix("/api/models/")
                    && let Some(uid_str) = rest.strip_suffix("/inspect")
                {
                    return self.api_inspect_model(uid_str);
                }
                if req.method == "POST"
                    && let Some(rest) = req.path.strip_prefix("/api/models/")
                    && let Some(uid_str) = rest.strip_suffix("/extract")
                {
                    return self.api_extract_model_sub(uid_str, &req.body);
                }
                if req.method == "POST"
                    && let Some(name) = req.path.strip_prefix("/api/build-cloud/")
                {
                    if self.read_only {
                        return HttpResponse::text(403, "read-only project");
                    }
                    let Ok(target) = export::Target::parse(name) else {
                        return HttpResponse::text(400, "invalid target");
                    };
                    let Ok(_guard) = self.export_lock.try_lock() else {
                        return HttpResponse::text(503, "another export is in progress");
                    };
                    let (manifest, settings, registry) = {
                        let g = self.state.read().unwrap();
                        (g.manifest.clone(), g.settings.clone(), g.registry.clone())
                    };
                    return match export::build_cloud(
                        &self.workspace_root,
                        &self.project_root,
                        target,
                        &self.store,
                        &manifest,
                        &settings,
                        &registry,
                    ) {
                        Ok(dir) => HttpResponse::text(200, dir.display().to_string()),
                        Err(err) => HttpResponse::text(500, err.to_string()),
                    };
                }
                if req.method == "POST"
                    && let Some(target_str) = req.path.strip_prefix("/api/export/")
                {
                    return self.api_export(target_str, req.query.as_deref(), &req.body);
                }
                HttpResponse::text(404, "API endpoint not found")
            }
        }
    }

    fn api_analyze(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let target = params
            .get("platform")
            .and_then(|s| export::Target::parse(s).ok())
            .unwrap_or(export::Target::Web);
        let (manifest, settings, registry) = {
            let g = self.state.read().unwrap();
            (g.manifest.clone(), g.settings.clone(), g.registry.clone())
        };
        match crate::analyze::analyze_project_store(
            &self.store,
            &manifest,
            &settings,
            &registry,
            target,
            crate::analyze::DEFAULT_LARGE_ASSET_WARN_BYTES,
        ) {
            Ok(report) => match serde_json::to_vec(&report) {
                Ok(body) => HttpResponse::json(200, body),
                Err(e) => HttpResponse::text(500, e.to_string()),
            },
            Err(e) => HttpResponse::text(500, e.to_string()),
        }
    }

    fn api_gameplay_build(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let target = params.get("target").map(String::as_str).unwrap_or("");
        if !matches!(target, "web" | "windows-debug" | "windows-release") {
            return HttpResponse::text(400, "invalid gameplay target");
        }
        let state = self.state.read().unwrap();
        if params
            .get("revision")
            .is_some_and(|rev| *rev != state.revision)
        {
            return HttpResponse::text(409, "工程版本已更新，请重新启动 Play");
        }
        let result = (|| -> Result<Vec<u8>> {
            let root = &self.workspace_root;
            let source = crate::gameplay::source(root, &self.store, &state.registry)?;
            drop(state);
            let bytes = match source {
                None => Vec::new(),
                Some(path) if target == "web" => {
                    crate::gameplay::web_module(root, &path, "falx-editor")?
                }
                Some(path) => crate::gameplay::native(root, &path, target == "windows-debug")?,
            };
            if target == "web" {
                Ok(bytes)
            } else {
                crate::native_project::sign_library(
                    &self.project_root,
                    &format!("gameplay-{target}"),
                    bytes,
                )
            }
        })();
        match result {
            Ok(bytes) => {
                let hash = falx_runtime::fileloader::release::digest(&bytes);
                HttpResponse::bytes(200, "application/octet-stream", bytes)
                    .with_header("X-Falx-Gameplay", hash)
            }
            Err(err) => HttpResponse::text(422, format!("Rust gameplay: {err}")),
        }
    }

    fn bootstrap_info(&self, guard: &ProjectState) -> serde_json::Value {
        let dir_name = self
            .project_root
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("project");
        let label = if self.read_only {
            format!("后端只读 · {dir_name}")
        } else {
            format!("后端工程 · {dir_name}")
        };
        serde_json::json!({
            "name": guard.manifest.name,
            "engine_version": guard.manifest.engine_version,
            "entry_scene": guard.manifest.entry_scene.to_canonical(),
            "read_only": self.read_only,
            "project_label": label,
            "project_id": crate::native_project::project_id(&self.project_root),
            "protocol": 2,
            "revision": guard.revision,
            "editor_startup_scene": guard.startup_scene(),
        })
    }

    fn api_bootstrap(&self) -> HttpResponse {
        let info = self.bootstrap_info(&self.state.read().unwrap());
        match serde_json::to_vec(&info) {
            Ok(body) => HttpResponse::json(200, body),
            Err(e) => HttpResponse::text(500, e.to_string()),
        }
    }

    /// An explicit rescan can discover a changed GLB outside the import API.
    /// Reproject just those sources, preserving independently authored models.
    fn rescanned_state(&self) -> Result<ProjectState> {
        // Uncached cooks use the on-disk registry, so leave both copies on
        // the last known-good revision until the whole graph is valid.
        let mut next = Self::scan_state(&self.store, !self.read_only, false)?;
        self.check_volume_revision(&next.registry, None)?;
        if self.read_only {
            self.store
                .write_file_atomic(".falx/registry.json", &next.registry.to_json_bytes()?)?;
            return Ok(next);
        }
        let changed = {
            let prior = self.state.read().unwrap();
            next.registry
                .records
                .values()
                .filter(|r| {
                    !r.is_builtin
                        && r.kind == ResourceKind::Mesh
                        && next.versions.get(&r.uid) != prior.versions.get(&r.uid)
                })
                .map(|r| r.source_file.clone())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let mut outputs = BTreeMap::new();
        for source in changed {
            outputs.extend(falx_build::mesh_source::import_definitions(
                &self.store,
                &next.registry,
                &source,
            )?);
        }
        if !outputs.is_empty() {
            for (path, bytes) in &outputs {
                next.registry.add_model(path, bytes)?;
            }
            next.revision = Self::revision(
                &self.store,
                &next.manifest,
                &next.settings,
                &next.versions,
                &next.registry.model_hashes,
                &next.gameplay_files,
            )?;
            for (path, bytes) in outputs {
                self.store.write_file_atomic(&path, &bytes)?;
            }
        }
        self.store
            .write_file_atomic(".falx/registry.json", &next.registry.to_json_bytes()?)?;
        Ok(next)
    }

    fn api_rescan(&self) -> HttpResponse {
        let _guard = self.import_lock.lock().unwrap();
        match self.rescanned_state() {
            Ok(next) => {
                *self.state.write().unwrap() = next;
                self.api_bootstrap()
            }
            Err(e) => HttpResponse::text(500, format!("rescan failed: {e}")),
        }
    }

    fn api_save_files(&self, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let req: SaveFilesRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid save payload: {e}")),
        };
        for path in req.writes.keys().chain(req.deletes.iter()) {
            // Only the trusted project checkout may supply code to compile and sign.
            if path.to_ascii_lowercase().ends_with(".rs") {
                return HttpResponse::text(403, "Edit Rust gameplay in the project checkout");
            }
            if validate_path(path).is_err() || !is_lightweight_authoring_file(path) {
                return HttpResponse::text(
                    400,
                    format!("refusing to write non-authoring path: {path}"),
                );
            }
        }

        let _guard = self.import_lock.lock().unwrap();
        if req.project_id.as_deref()
            != Some(crate::native_project::project_id(&self.project_root).as_str())
            || req.base_hashes.is_none()
        {
            return HttpResponse::text(409, "工程已切换或缺少版本信息，请重新连接");
        }
        if let Some(base) = &req.base_hashes {
            let mut conflicts = Vec::new();
            for path in req.writes.keys().chain(&req.deletes) {
                let current = if self.store.exists(path) {
                    match self.store.read_file(path) {
                        Ok(bytes) => Some(hex_encode(&sha256(&bytes))),
                        Err(e) => return HttpResponse::text(500, e.0),
                    }
                } else {
                    None
                };
                if current.as_ref() != base.get(path) {
                    conflicts.push(path);
                }
            }
            if !conflicts.is_empty() {
                return HttpResponse::text(
                    409,
                    format!("服务器文件已更改，请重新加载或保留本地修改：{conflicts:?}"),
                );
            }
        }
        // Validate authoring formats before replacing any source file.
        let volume_changed = req
            .writes
            .keys()
            .chain(&req.deletes)
            .any(|p| falx_editor::service::volume::is_volume(p) || p.ends_with(".scene.toml"));
        let mut graph_writes = Vec::new();
        for (path, text) in &req.writes {
            let result = if falx_editor::service::volume::is_volume(path) {
                if !path.starts_with("assets/") || req.deletes.contains(path) {
                    return HttpResponse::text(400, "invalid Volume asset path");
                }
                falx_editor::service::volume::record(path, text.as_bytes()).map(|_| ())
            } else if path.ends_with(".mesh.toml") {
                falx_build::mesh_source::parse_model(path, text.as_bytes()).map(|_| ())
            } else if path.ends_with(".scene.toml") {
                falx_build::project::SceneToml::parse(path, text.as_bytes()).map(|_| ())
            } else if animation_graph::is_graph_path(path) {
                let state = self.state.read().unwrap();
                let graph = animation_graph::parse_source(path, text.as_bytes())
                    .and_then(|source| animation_graph::prepare(&state.registry, source, false));
                let (target, program) = match graph {
                    Ok(graph) => graph,
                    Err(e) => return HttpResponse::text(400, e.0),
                };
                let uid = program.source.uid;
                if target != *path
                    || req.deletes.contains(path)
                    || (self.store.exists(path) && state.registry.get(uid).is_none())
                {
                    return HttpResponse::text(400, "动画图路径与 UID 不匹配");
                }
                graph_writes.push((uid, path));
                continue;
            } else {
                continue;
            };
            if let Err(e) = result {
                return HttpResponse::text(400, e.0);
            }
        }
        // Validate the complete policy before writing any part of this save.
        let compression = if let Some(content) = req.writes.get(TEXTURE_SETTINGS_PATH) {
            match TextureSettings::parse(content.as_bytes()) {
                Ok(next) => Some(next),
                Err(e) => return HttpResponse::text(400, e.0),
            }
        } else if req.deletes.iter().any(|path| path == TEXTURE_SETTINGS_PATH) {
            Some(TextureSettings::default())
        } else {
            None
        };
        let changes = compression.map(|new| (TextureSettings::load(&self.store).ok(), new));
        let mut invalidated_uids: Vec<AssetUid> = Vec::new();
        {
            let guard = self.state.read().unwrap();
            for rec in guard.registry.records.values() {
                if rec.is_builtin {
                    continue;
                }
                let touched = req.writes.contains_key(&rec.source_file)
                    || req.deletes.iter().any(|d| d == &rec.source_file)
                    || rec.meta_file.as_ref().is_some_and(|m| {
                        req.writes.contains_key(m) || req.deletes.iter().any(|d| d == m)
                    });
                let changed_texture = rec.kind == ResourceKind::Texture
                    && changes.as_ref().is_some_and(|(old, new)| {
                        let Some(old) = old else { return true };
                        let Some(path) = &rec.meta_file else {
                            return false;
                        };
                        let Ok(meta) = self
                            .store
                            .read_file(path)
                            .and_then(|bytes| AssetMeta::parse(path, &bytes))
                        else {
                            return true;
                        };
                        let Some(tex) = meta.texture_settings(rec.sub_index) else {
                            return true;
                        };
                        [CookPlatform::Pc, CookPlatform::Web, CookPlatform::Android]
                            .into_iter()
                            .any(|platform| {
                                tex.rule_with_settings(platform, old)
                                    != tex.rule_with_settings(platform, new)
                            })
                    });
                if touched || changed_texture {
                    invalidated_uids.push(rec.uid);
                }
            }
        }

        let model_sources: std::collections::BTreeSet<_> = req
            .writes
            .keys()
            .filter_map(|p| p.strip_suffix(".meta"))
            .filter(|path| {
                matches!(
                    classify_external_source(&path.to_ascii_lowercase()),
                    Some((_, MetaKind::Model))
                )
            })
            .collect();
        let mut restore = BTreeMap::new();
        let update = (|| -> Result<_> {
            // A failed import, model validation, or rescan must leave the
            // authoring sources on the same revision as the live registry.
            // The uncached graph cooker uses the disk index written by
            // load_state. Roll that index back with the sources on bind errors.
            let graph_index =
                (!graph_writes.is_empty() || volume_changed).then_some(".falx/registry.json");
            for path in req
                .writes
                .keys()
                .chain(&req.deletes)
                .map(String::as_str)
                .chain(graph_index)
            {
                let previous = self
                    .store
                    .exists(path)
                    .then(|| self.store.read_file(path))
                    .transpose()?;
                restore.insert(path.to_owned(), previous);
            }
            for (path, text) in &req.writes {
                self.store.write_file_atomic(path, text.as_bytes())?;
            }
            for path in &req.deletes {
                if self.store.exists(path) {
                    self.store.remove_file(path)?;
                }
            }
            let mut next = Self::load_state(&self.store, true)?;
            if volume_changed {
                self.check_volume_revision(&next.registry, req.volume_map.as_ref())?;
                for r in next
                    .registry
                    .records
                    .values()
                    .filter(|r| r.kind.is_volume())
                {
                    if req.writes.contains_key(&r.source_file) && !invalidated_uids.contains(&r.uid)
                    {
                        invalidated_uids.push(r.uid);
                    }
                }
            }
            for &(uid, path) in &graph_writes {
                let record = next
                    .registry
                    .get(uid)
                    .filter(|r| r.kind == ResourceKind::AnimationGraph && r.source_file == *path)
                    .ok_or_else(|| format!("动画图未注册 · {path}"))?;
                // Validate the new revision before publishing it. In particular,
                // a graph and a dependency can be edited in the same batch.
                cook_record_uncached(&self.store, record, CookPlatform::Pc)?;
                if !invalidated_uids.contains(&uid) {
                    invalidated_uids.push(uid);
                }
            }
            for source in model_sources {
                let previous = restore
                    .get(&format!("{source}.meta"))
                    .and_then(Option::as_deref);
                for (path, bytes) in falx_build::mesh_source::refresh_definitions(
                    &self.store,
                    &next.registry,
                    source,
                    previous,
                )? {
                    if req.writes.contains_key(&path) || req.deletes.contains(&path) {
                        continue;
                    }
                    let old = self
                        .store
                        .exists(&path)
                        .then(|| self.store.read_file(&path))
                        .transpose()?;
                    restore.insert(path.clone(), old);
                    self.store.write_file_atomic(&path, &bytes)?;
                    next.registry.add_model(&path, &bytes)?;
                }
            }
            for path in req.writes.keys().filter(|p| p.ends_with(".mesh.toml")) {
                let model =
                    falx_build::mesh_source::parse_model(path, req.writes[path].as_bytes())?;
                for tier in &model.levels {
                    if !next
                        .registry
                        .get(tier.geometry)
                        .is_some_and(|r| r.kind == ResourceKind::Mesh)
                    {
                        return Err(format!("{path}: missing geometry {}", tier.geometry).into());
                    }
                }
                for slot in model
                    .slots
                    .iter()
                    .chain(model.levels.iter().flat_map(|tier| &tier.exceptions))
                {
                    if let Some(id) = slot.default_material
                        && !next
                            .registry
                            .get(id)
                            .is_some_and(|r| r.kind == ResourceKind::Material)
                    {
                        return Err(format!("{path}: missing material {id}").into());
                    }
                }
            }
            if restore
                .keys()
                .filter(|path| !path.starts_with(".falx/"))
                .any(|p| !req.writes.contains_key(p) && !req.deletes.contains(p))
            {
                next.revision = Self::revision(
                    &self.store,
                    &next.manifest,
                    &next.settings,
                    &next.versions,
                    &next.registry.model_hashes,
                    &next.gameplay_files,
                )?;
            }
            Ok(next)
        })();
        match update {
            Ok(next) => {
                for (path, text) in &req.writes {
                    if path.ends_with(".mesh.toml")
                        && let Ok(model) =
                            falx_build::mesh_source::parse_model(path, text.as_bytes())
                    {
                        invalidated_uids.push(model.uid);
                    }
                }
                // Propagate Material 2.0 parent edits to all transitive child material UIDs.
                if let Ok(graph) = falx_build::material_v2::MaterialInheritanceGraph::from_store(&self.store) {
                    let existing: Vec<AssetUid> = invalidated_uids.clone();
                    for uid in existing {
                        for desc in graph.reverse_dependents(uid) {
                            if !invalidated_uids.contains(&desc) {
                                invalidated_uids.push(desc);
                            }
                        }
                    }
                }
                let change = self.publish(next);
                let payload = serde_json::json!({
                    "ok": true,
                    "file_hashes": crate::native_project::file_hashes(&req.writes),
                    "invalidated_uids": invalidated_uids.iter().map(|u| u.to_canonical()).collect::<Vec<_>>(),
                });
                change.response(payload)
            }
            Err(e) => {
                for (path, old) in restore {
                    let result = match old {
                        Some(bytes) => self.store.write_file_atomic(&path, &bytes),
                        None if self.store.exists(&path) => self.store.remove_file(&path),
                        None => Ok(()),
                    };
                    if let Err(err) = result {
                        return HttpResponse::text(
                            500,
                            format!("{e}, restoring {path} failed: {err}"),
                        );
                    }
                }
                HttpResponse::text(400, format!("saved files failed validation: {e}"))
            }
        }
    }

    fn api_import_asset(&self, req: &HttpRequest) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let params = parse_query(req.query.as_deref());
        let folder = params.get("folder").map(String::as_str).unwrap_or("assets");
        let Some(filename) = params
            .get("filename")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
        else {
            return HttpResponse::text(400, "missing filename query parameter");
        };
        if filename.contains(['/', '\\', ':', '\0']) || filename == "." || filename == ".." {
            return HttpResponse::text(400, "invalid filename");
        }
        let clean_folder = folder.trim_matches('/');
        let rel = if clean_folder.is_empty() || clean_folder == "assets" {
            format!("assets/{filename}")
        } else if clean_folder.starts_with("assets/") {
            format!("{clean_folder}/{filename}")
        } else {
            format!("assets/{clean_folder}/{filename}")
        };
        if validate_path(&rel).is_err() {
            return HttpResponse::text(400, format!("invalid target path: {rel}"));
        }
        let Some((ext, kind)) = classify_external_source(&rel.to_ascii_lowercase()) else {
            return HttpResponse::text(400, "unsupported asset extension");
        };
        if let Err(e) = source_to_package_path(&rel, ext) {
            return HttpResponse::text(400, e.0);
        }
        let _guard = self.import_lock.lock().unwrap();
        let sidecar = format!("{rel}.meta");
        let read_old = |path: &str| {
            self.store
                .exists(path)
                .then(|| self.store.read_file(path))
                .transpose()
        };
        let (old_source, old_meta) = match (read_old(&rel), read_old(&sidecar)) {
            (Ok(src), Ok(meta)) => (src, meta),
            _ => return HttpResponse::text(500, "cannot back up previous asset"),
        };
        let mut model_backups = Vec::new();
        // Keep the geometry source, importer metadata and model definitions together.
        let result = (|| -> Result<_> {
            if kind == MetaKind::Model
                && let Some(bytes) = old_meta.as_ref()
            {
                let mut meta = AssetMeta::parse(&sidecar, bytes)?;
                let imported = import_gltf(&rel, &req.body, 1., true, &|path| {
                    self.store.read_file(path).ok()
                })?;
                update_model_meta(&mut meta, imported, &hex_encode(&sha256(&req.body)[..16]))?;
                self.store
                    .write_file_atomic(&sidecar, &meta.to_toml_bytes()?)?;
            }
            self.store.write_file_atomic(&rel, &req.body)?;
            let mut next = Self::load_state(&self.store, true)?;
            if kind == MetaKind::Model {
                let outputs =
                    falx_build::mesh_source::import_definitions(&self.store, &next.registry, &rel)?;
                for (path, bytes) in outputs {
                    model_backups.push((path.clone(), read_old(&path)?));
                    self.store.write_file_atomic(&path, &bytes)?;
                }
                next = Self::load_state(&self.store, false)?;
            }
            let record = next
                .registry
                .records
                .values()
                .find(|r| r.source_file == rel && r.sub_name.is_none())
                .cloned()
                .ok_or("asset not found after import")?;
            Ok((next, record))
        })();
        let (next, record) = match result {
            Ok(result) => result,
            Err(e) => {
                let restore = |path: &str, previous: Option<Vec<u8>>| match previous {
                    Some(bytes) => self.store.write_file_atomic(path, &bytes),
                    None if self.store.exists(path) => self.store.remove_file(path),
                    None => Ok(()),
                };
                let src = restore(&rel, old_source);
                let meta = restore(&sidecar, old_meta);
                let models = model_backups
                    .into_iter()
                    .try_for_each(|(p, old)| restore(&p, old));
                if let Err(err) = src.and(meta).and(models) {
                    return HttpResponse::text(
                        500,
                        format!("import failed: {e}; restoring {rel} failed: {err}"),
                    );
                }
                return HttpResponse::text(400, format!("import scan failed for {rel}: {e}"));
            }
        };
        let meta_text = record
            .meta_file
            .as_ref()
            .and_then(|m| self.store.read_file(m).ok())
            .and_then(|b| String::from_utf8(b).ok());
        let change = self.publish(next);
        let payload = serde_json::json!({
            "uid": record.uid.to_canonical(),
            "record": record,
            "meta_hash": meta_text.as_ref().map(|text| hex_encode(&sha256(text.as_bytes()))),
            "meta_text": meta_text,
        });
        change.response(payload)
    }

    /// Move or delete all files of one environment as a unit. Keep the
    /// originals available until the new registry has been verified.
    fn edit_environment(
        &self,
        record: &AssetRecord,
        destination: Option<&str>,
    ) -> std::result::Result<ProjectState, HttpResponse> {
        let paths = |hdr: &str| {
            let [grid, reflections] = companion_paths(hdr);
            [hdr.to_owned(), format!("{hdr}.meta"), grid, reflections]
        };
        let target = destination.map(paths);
        if let Some(hdr) = destination {
            if !hdr.to_ascii_lowercase().ends_with(".hdr") {
                return Err(HttpResponse::text(400, "IBL must remain an HDR"));
            }
            if paths(hdr).iter().any(|path| self.store.exists(path)) {
                return Err(HttpResponse::text(409, "target environment or companion already exists"));
            }
        }
        let mut files = Vec::new();
        for (i, path) in paths(&record.source_file).into_iter().enumerate() {
            if i >= 2 && !self.store.exists(&path) {
                continue;
            }
            let bytes = self.store.read_file(&path).map_err(|e| HttpResponse::text(500, e.0))?;
            files.push((i, path, bytes));
        }
        let mut written = 0;
        let mut removed = 0;
        let attempt = (|| -> Result<ProjectState> {
            if let Some(to) = &target {
                for (i, _, bytes) in &files {
                    self.store.write_file_atomic(&to[*i], bytes)?;
                    written += 1;
                }
            }
            for (_, path, _) in &files {
                self.store.remove_file(path)?;
                removed += 1;
            }
            let next = Self::load_state(&self.store, true)?;
            if next.registry.get(record.uid).map(|r| r.source_file.as_str()) != destination {
                return Err("environment UID mismatch after rescan".into());
            }
            Ok(next)
        })();
        attempt.map_err(|error| {
            // Preserve destination copies if a damaged disk prevents recovery.
            let rollback = (|| -> Result<()> {
                for (_, path, bytes) in &files[..removed] {
                    self.store.write_file_atomic(path, bytes)?;
                }
                if let Some(to) = &target {
                    for (i, _, _) in &files[..written] {
                        self.store.remove_file(&to[*i])?;
                    }
                }
                Ok(())
            })();
            let detail = match rollback {
                Ok(()) => format!("environment edit failed: {error}"),
                Err(e) => format!("environment edit failed: {error}, recovery failed: {e}"),
            };
            HttpResponse::text(500, detail)
        })
    }

    fn api_move_asset(&self, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let req: MoveAssetRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid move request: {e}")),
        };
        let Ok(uid) = AssetUid::parse(&req.uid) else {
            return HttpResponse::text(400, "invalid uid");
        };
        if !req.new_path.starts_with("assets/") || validate_path(&req.new_path).is_err() {
            return HttpResponse::text(400, "destination must be a valid path under assets/");
        }
        let _guard = self.import_lock.lock().unwrap();
        let record = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if !r.is_builtin && r.sub_name.is_none() => r,
                _ => return HttpResponse::text(404, "movable asset not found"),
            }
        };
        if falx_build::volume::kind(&req.new_path.to_ascii_lowercase())
            != record.kind.is_volume().then_some(record.kind)
        {
            return HttpResponse::text(
                400,
                "Volume 资产必须保留对应的 .volume-type.toml 或 .volume.toml 扩展名",
            );
        }
        if (record.kind == ResourceKind::AnimationGraph)
            != animation_graph::is_graph_path(&req.new_path)
        {
            return HttpResponse::text(400, "动画图必须保留 .animgraph.json 扩展名");
        }
        let mut rescanned = None;
        if record.source_file != req.new_path && record.kind == ResourceKind::Ibl {
            match self.edit_environment(&record, Some(&req.new_path)) {
                Ok(next) => rescanned = Some(next),
                Err(response) => return response,
            }
        } else if record.source_file != req.new_path {
            if self.store.exists(&req.new_path) {
                return HttpResponse::text(409, "target path already exists");
            }
            let src_bytes = match self.store.read_file(&record.source_file) {
                Ok(b) => b,
                Err(e) => return HttpResponse::text(500, e.0),
            };
            if let Err(e) = self.store.write_file_atomic(&req.new_path, &src_bytes) {
                return HttpResponse::text(500, e.0);
            }
            let _ = self.store.remove_file(&record.source_file);
            if let Some(old_meta) = &record.meta_file
                && let Ok(meta_bytes) = self.store.read_file(old_meta)
            {
                let new_meta = format!("{}.meta", req.new_path);
                let _ = self.store.write_file_atomic(&new_meta, &meta_bytes);
                let _ = self.store.remove_file(old_meta);
            }
        }
        match rescanned.map_or_else(|| Self::load_state(&self.store, true), Ok) {
            Ok(next) => {
                let new_pkg = next
                    .registry
                    .get(uid)
                    .map(|r| r.package_path.as_str().to_owned())
                    .unwrap_or_default();
                let change = self.publish(next);
                let files = self.changed_files(&change.registry, &[uid]);
                let payload = serde_json::json!({
                    "uid": uid.to_canonical(),
                    "package_path": new_pkg,
                    "file_hashes": crate::native_project::file_hashes(&files),
                    "files": files,
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after move failed: {e}")),
        }
    }

    fn api_delete_asset(&self, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let req: DeleteAssetRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid delete request: {e}")),
        };
        let Ok(uid) = AssetUid::parse(&req.uid) else {
            return HttpResponse::text(400, "invalid uid");
        };
        let _guard = self.import_lock.lock().unwrap();
        let record = {
            let guard = self.state.read().unwrap();
            if uid == guard.manifest.entry_scene {
                return HttpResponse::text(409, "不能删除工程入口场景");
            }
            match guard.registry.get(uid).cloned() {
                Some(r) if !r.is_builtin && r.sub_name.is_none() => r,
                _ => return HttpResponse::text(404, "deletable asset not found"),
            }
        };
        let referencers = find_referencers_in_store(&self.store, uid).unwrap_or_default();
        if !referencers.is_empty() && !req.force {
            let payload = serde_json::json!({
                "deleted": false,
                "referencers": referencers,
            });
            return HttpResponse::json(200, serde_json::to_vec(&payload).unwrap_or_default());
        }
        let rescanned = if record.kind == ResourceKind::Ibl {
            match self.edit_environment(&record, None) {
                Ok(next) => Some(next),
                Err(response) => return response,
            }
        } else {
            let _ = self.store.remove_file(&record.source_file);
            if let Some(meta) = &record.meta_file {
                let _ = self.store.remove_file(meta);
            }
            None
        };
        for platform in [CookPlatform::Web, CookPlatform::Pc, CookPlatform::Android] {
            let _ = self
                .store
                .remove_file(&cooked_cache_rel_path(platform, uid));
        }
        let _ = self
            .store
            .remove_file(&format!(".falx/thumbnails/{uid}.png"));
        match rescanned.map_or_else(|| Self::load_state(&self.store, true), Ok) {
            Ok(next) => {
                let change = self.publish(next);
                let files = BTreeMap::<String, String>::new();
                let payload = serde_json::json!({
                    "deleted": true,
                    "referencers": Vec::<String>::new(),
                    "file_hashes": crate::native_project::file_hashes(&files),
                    "files": files,
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after delete failed: {e}")),
        }
    }

    fn api_inspect_texture(&self, uid_str: &str, query: Option<&str>) -> HttpResponse {
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, "invalid texture uid");
        };
        let params = parse_query(query);
        let platform = params
            .get("platform")
            .and_then(|p| CookPlatform::parse(p).ok())
            .unwrap_or(CookPlatform::Web);
        let mip_level: usize = params.get("mip").and_then(|m| m.parse().ok()).unwrap_or(0);

        let record = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if r.kind == ResourceKind::Texture && !r.is_builtin => r,
                _ => return HttpResponse::text(404, "texture asset not found"),
            }
        };
        let meta_path = match &record.meta_file {
            Some(m) => m,
            None => return HttpResponse::text(400, "texture has no .meta file"),
        };
        let tex_meta = match self
            .store
            .read_file(meta_path)
            .and_then(|b| AssetMeta::parse(meta_path, &b))
            .ok()
            .and_then(|m| m.texture_settings(record.sub_index))
        {
            Some(t) => t,
            None => return HttpResponse::text(500, "failed to parse texture .meta"),
        };

        let cooked = match self.get_or_cook_fcook(platform, uid) {
            Ok(c) => c,
            Err(e) => return HttpResponse::text(500, format!("cook texture failed: {e}")),
        };
        let tex = match CookedAsset::decode(ResourceKind::Texture, &cooked.bytes) {
            Ok(CookedAsset::Texture(t)) => t,
            _ => return HttpResponse::text(500, "failed decoding cooked texture"),
        };
        let resp = match falx_editor::asset_ops::inspect_cooked_texture(
            &record, tex_meta, platform, &tex, mip_level,
        ) {
            Ok(resp) => resp,
            Err(e) => return HttpResponse::text(500, format!("decode mip failed: {e}")),
        };
        match serde_json::to_vec(&resp) {
            Ok(bytes) => HttpResponse::json(200, bytes),
            Err(e) => HttpResponse::text(500, e.to_string()),
        }
    }

    fn api_inspect_model(&self, uid_str: &str) -> HttpResponse {
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, "invalid model uid");
        };
        let record = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if r.kind == ResourceKind::Mesh && !r.is_builtin => r,
                _ => return HttpResponse::text(404, "model asset not found"),
            }
        };
        let meta_path = match &record.meta_file {
            Some(m) => m,
            None => return HttpResponse::text(400, "model has no .meta"),
        };
        let mut model_meta = match self
            .store
            .read_file(meta_path)
            .and_then(|b| AssetMeta::parse(meta_path, &b))
            .ok()
            .and_then(|m| m.model)
        {
            Some(mm) => mm,
            None => return HttpResponse::text(500, "invalid model .meta"),
        };
        let cooked = match self.get_or_cook_fcook(CookPlatform::Web, uid) {
            Ok(c) => c,
            Err(e) => return HttpResponse::text(500, format!("cook model failed: {e}")),
        };
        let mesh = match CookedAsset::decode(ResourceKind::Mesh, &cooked.bytes) {
            Ok(CookedAsset::Mesh(m)) => m,
            _ => return HttpResponse::text(500, "invalid cooked mesh"),
        };
        // Old projects have no summary. Parse once instead of cooking every clip.
        let info = match model_meta
            .info
            .take()
            .filter(|info| info.material_version >= 1)
        {
            Some(info) => info,
            None => match self.store.read_file(&record.source_file).and_then(|bytes| {
                import_gltf(
                    &record.source_file,
                    &bytes,
                    model_meta.scale,
                    model_meta.generate_tangents,
                    &|path| self.store.read_file(path).ok(),
                )
            }) {
                Ok(imported) => imported.info,
                Err(e) => return HttpResponse::text(400, e.0),
            },
        };
        let insp = model_inspection(
            &self.state.read().unwrap().registry,
            &record,
            &mesh,
            &model_meta,
            info,
        );
        match serde_json::to_vec(&insp) {
            Ok(bytes) => HttpResponse::json(200, bytes),
            Err(e) => HttpResponse::text(500, e.to_string()),
        }
    }

    fn api_extract_model_sub(&self, uid_str: &str, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let Ok(model_uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, "invalid model uid");
        };
        let req: ExtractSubRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid extract payload: {e}")),
        };
        let record = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(model_uid).cloned() {
                Some(r) if r.kind == ResourceKind::Mesh && !r.is_builtin => r,
                _ => return HttpResponse::text(404, "model not found"),
            }
        };
        let Some(meta_path) = record.meta_file.clone() else {
            return HttpResponse::text(400, "model has no .meta");
        };
        let mut meta = match self
            .store
            .read_file(&meta_path)
            .and_then(|b| AssetMeta::parse(&meta_path, &b))
        {
            Ok(m) => m,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let Some(model_meta) = meta.model.as_mut() else {
            return HttpResponse::text(400, "not a model meta");
        };
        let Some(sub_pos) = model_meta
            .sub_assets
            .iter()
            .position(|s| s.sub_name == req.sub_name)
        else {
            return HttpResponse::text(404, format!("sub-asset {} not found", req.sub_name));
        };
        let sub = model_meta.sub_assets[sub_pos].clone();
        let src_bytes = match self.store.read_file(&record.source_file) {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let imported = match import_gltf(
            &record.source_file,
            &src_bytes,
            model_meta.scale,
            model_meta.generate_tangents,
            &|ext| self.store.read_file(ext).ok(),
        ) {
            Ok(i) => i,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let clean_folder = req.folder.trim_matches('/');
        let base_dir = if clean_folder.is_empty() {
            "assets/extracted".to_owned()
        } else if clean_folder.starts_with("assets/") {
            clean_folder.to_owned()
        } else {
            format!("assets/{clean_folder}")
        };
        let safe_name: String = sub
            .sub_name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let new_uid = match sub.kind {
            ResourceKind::Material => {
                let Some(mat_entry) = imported.materials.get(sub.source_index as usize) else {
                    return HttpResponse::text(404, "material sub-asset index missing");
                };
                let rel = format!("{base_dir}/{safe_name}.material.toml");
                let pkg = match source_to_package_path(&rel, ".material.toml") {
                    Ok(p) => p,
                    Err(e) => return HttpResponse::text(400, e.0),
                };
                let uid = AssetUid::deterministic("falx.extracted.mat", pkg.as_str());
                let m = mat_entry.resolve_v2_toml(uid, |image| {
                    let i = image as u32;
                    model_meta
                        .sub_assets
                        .iter()
                        .find(|s| s.kind == ResourceKind::Texture && s.source_index == i)
                        .map(|s| s.extracted_to.unwrap_or(s.uid))
                });
                let toml_bytes = match m.to_toml_bytes() {
                    Ok(b) => b,
                    Err(e) => return HttpResponse::text(500, e.0),
                };
                if let Err(e) = self.store.write_file_atomic(&rel, &toml_bytes) {
                    return HttpResponse::text(500, e.0);
                }
                uid
            }
            ResourceKind::Texture => {
                let Some(img) = imported.images.get(sub.source_index as usize) else {
                    return HttpResponse::text(404, "texture sub-asset index missing");
                };
                let ext = if img.mime_type.contains("jpeg") {
                    "jpg"
                } else {
                    "png"
                };
                let rel = format!("{base_dir}/{safe_name}.{ext}");
                let uid = AssetUid::deterministic("falx.extracted.tex", &rel);
                if let Err(e) = self.store.write_file_atomic(&rel, &img.bytes) {
                    return HttpResponse::text(500, e.0);
                }
                let mut tex_meta = AssetMeta::new_texture(uid, &rel);
                tex_meta.texture = Some(falx_build::meta::TextureMeta::for_type(
                    imported.info.texture_types[sub.source_index as usize],
                ));
                if let Ok(meta_bytes) = tex_meta.to_toml_bytes() {
                    let _ = self
                        .store
                        .write_file_atomic(&format!("{rel}.meta"), &meta_bytes);
                }
                uid
            }
            _ => return HttpResponse::text(400, "extract only supports Material and Texture"),
        };
        model_meta.sub_assets[sub_pos].extracted_to = Some(new_uid);
        if let Ok(meta_bytes) = meta.to_toml_bytes() {
            let _ = self.store.write_file_atomic(&meta_path, &meta_bytes);
        }
        match Self::load_state(&self.store, true) {
            Ok(next) => {
                let change = self.publish(next);
                let files = self.changed_files(&change.registry, &[new_uid, model_uid]);
                let payload = serde_json::json!({
                    "uid": new_uid.to_canonical(),
                    "file_hashes": crate::native_project::file_hashes(&files),
                    "files": files,
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after extract failed: {e}")),
        }
    }

    fn parse_extra_variants_param(
        params: &HashMap<String, String>,
    ) -> std::result::Result<
        Vec<BTreeMap<String, falx_runtime::fileloader::shader::VariantValue>>,
        (u16, String),
    > {
        use falx_runtime::fileloader::shader::VariantValue;
        let Some(raw) = params.get("variants").filter(|s| !s.is_empty()) else {
            return Ok(Vec::new());
        };
        if raw.len() > 4096 {
            return Err((400, "variants query parameter exceeds 4096 bytes".into()));
        }
        let val: serde_json::Value = serde_json::from_str(raw)
            .map_err(|e| (400, format!("invalid variants JSON: {e}")))?;
        let parse_obj = |obj: &serde_json::Map<String, serde_json::Value>| -> std::result::Result<
            BTreeMap<String, VariantValue>,
            (u16, String),
        > {
            let mut out = BTreeMap::new();
            for (k, v) in obj {
                let parsed = match v {
                    serde_json::Value::Bool(b) => VariantValue::Bool(*b),
                    serde_json::Value::Number(n) => {
                        let Some(i) = n.as_i64().and_then(|v| i32::try_from(v).ok()) else {
                            return Err((400, format!("invalid integer variant value for '{k}'")));
                        };
                        VariantValue::Int(i)
                    }
                    serde_json::Value::String(s) => VariantValue::Enum(s.clone()),
                    _ => return Err((400, format!("unsupported variant value type for '{k}'"))),
                };
                out.insert(k.clone(), parsed);
            }
            Ok(out)
        };
        match &val {
            serde_json::Value::Object(obj) => Ok(vec![parse_obj(obj)?]),
            serde_json::Value::Array(arr) => {
                if arr.len() > 8 {
                    return Err((400, "variants array exceeds 8 entries".into()));
                }
                let mut out = Vec::with_capacity(arr.len());
                for item in arr {
                    let Some(obj) = item.as_object() else {
                        return Err((400, "variants array entries must be JSON objects".into()));
                    };
                    out.push(parse_obj(obj)?);
                }
                Ok(out)
            }
            _ => Err((400, "variants must be a JSON object or array of objects".into())),
        }
    }

    fn resolve_shader_compile_request(
        &self,
        uid: AssetUid,
        target: export::Target,
        extra_variants: &[BTreeMap<String, falx_runtime::fileloader::shader::VariantValue>],
    ) -> std::result::Result<
        (
            String,
            BTreeMap<String, Vec<u8>>,
            falx_shader_build::v2::ShaderCompileRequestV2,
        ),
        (u16, String),
    > {
        use falx_runtime::fileloader::shader::VariantValue;
        let registry = self.state.read().unwrap().registry.clone();
        let manifest_path = if uid == falx_runtime::fileloader::uid::builtin_uids::lit_shader() {
            project_assets::LIT.to_owned()
        } else if uid == falx_runtime::fileloader::uid::builtin_uids::unlit_shader() {
            project_assets::UNLIT.to_owned()
        } else if let Some(rec) = registry
            .get(uid)
            .filter(|r| r.kind == ResourceKind::ShaderLibrary)
        {
            rec.source_file.clone()
        } else {
            return Err((404, format!("shader uid {uid} not found")));
        };
        let (sources, requests) = project_assets::collect_project_shader_requests_v2(
            &self.store,
            &registry,
            target,
            None,
        )
        .map_err(|e| (500, format!("collect shader requests failed: {e}")))?;
        let mut req = requests
            .into_iter()
            .find(|r| r.manifest_path == manifest_path)
            .unwrap_or_else(|| falx_shader_build::v2::ShaderCompileRequestV2 {
                manifest_path: manifest_path.clone(),
                variant_sets: vec![BTreeMap::new()],
                platform: Some(target.name().to_owned()),
                quality: None,
            });
        for extra in extra_variants {
            if !req.variant_sets.contains(extra) {
                req.variant_sets.push(extra.clone());
            }
            let mut clipped = extra.clone();
            clipped.insert("USE_PLANAR_CLIP".into(), VariantValue::Bool(true));
            if !req.variant_sets.contains(&clipped) {
                req.variant_sets.push(clipped);
            }
        }
        Ok((manifest_path, sources, req))
    }

    fn api_compile_single_shader(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let name = params.get("target").map(String::as_str).unwrap_or("web");
        let target = match name {
            "web" => export::Target::Web,
            "dx12" => export::Target::Dx12,
            "vulkan" => export::Target::Vulkan,
            _ => return HttpResponse::text(400, "unknown shader target"),
        };
        let Some(uid_str) = params.get("uid").filter(|s| !s.is_empty()) else {
            return HttpResponse::text(400, "missing uid query parameter");
        };
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, format!("invalid shader uid: {uid_str}"));
        };
        let extra_variants = match Self::parse_extra_variants_param(&params) {
            Ok(v) => v,
            Err((status, msg)) => return HttpResponse::text(status, msg),
        };
        let (manifest_path, sources, req) =
            match self.resolve_shader_compile_request(uid, target, &extra_variants) {
                Ok(v) => v,
                Err((status, msg)) => return HttpResponse::text(status, msg),
            };
        let started = std::time::Instant::now();
        match crate::shader_cook::single(
            &self.workspace_root,
            &self.store,
            &sources,
            &req,
            target.shader_target(),
        ) {
            Ok(single) => {
                let variant_count = single.entry.variants.len();
                let mut patch = falx_runtime::fileloader::shader_v2::ShaderLibraryV2 {
                    blobs: Vec::new(),
                    shaders: Vec::new(),
                    ui_schemas: Some(Vec::new()),
                };
                if let Err(e) = patch.upsert_shader(single.entry, &single.blobs, Some(single.ui_schema)) {
                    return HttpResponse::text(500, format!("pack single shader failed: {e}"));
                }
                let encoded = match patch.encode() {
                    Ok(b) => b,
                    Err(e) => return HttpResponse::text(500, format!("encode FLXSHD02 failed: {e}")),
                };
                let body = if name == "web" {
                    encoded
                } else {
                    match crate::native_project::sign_library(&self.project_root, name, encoded) {
                        Ok(signed) => signed,
                        Err(e) => return HttpResponse::text(500, format!("sign shader failed: {e}")),
                    }
                };
                let elapsed_ms = started.elapsed().as_millis();
                HttpResponse::bytes(200, "application/octet-stream", body)
                    .with_header("X-Falx-Shader-Compile-Ms", elapsed_ms.to_string())
                    .with_header("X-Falx-Shader-Variants", variant_count.to_string())
            }
            Err(diag) => {
                let payload = serde_json::json!({
                    "ok": false,
                    "uid": uid.to_canonical(),
                    "path": manifest_path,
                    "fallback": "default_material",
                    "diagnostic": diag,
                });
                HttpResponse::json(422, serde_json::to_vec(&payload).unwrap_or_default())
            }
        }
    }

    fn api_watch_shaders(&self, query: Option<&str>) -> HttpResponse {
        let Ok(files) = self.store.list_files() else {
            return HttpResponse::text(500, "failed listing workspace files");
        };
        let registry = self.state.read().unwrap().registry.clone();
        let mut wesl_hashes: BTreeMap<String, String> = BTreeMap::new();
        let mut shaders = Vec::new();
        let mut digest_input = Vec::new();
        for rel in files {
            if rel == falx_runtime::environment::SHADER_GLOBALS_PATH {
                if let Ok(h) = self.store.file_hash_prefix(&rel) {
                    digest_input.extend_from_slice(rel.as_bytes());
                    digest_input.push(b'=');
                    digest_input.extend_from_slice(h.as_bytes());
                    digest_input.push(b'\n');
                    wesl_hashes.insert(rel.clone(), h);
                }
                continue;
            }
            if !rel.starts_with("assets/") {
                continue;
            }
            let lower = rel.to_ascii_lowercase();
            if lower.ends_with(".wesl") || lower.ends_with(".shader.toml") || lower.ends_with(".material.toml") {
                if let Ok(h) = self.store.file_hash_prefix(&rel) {
                    digest_input.extend_from_slice(rel.as_bytes());
                    digest_input.push(b'=');
                    digest_input.extend_from_slice(h.as_bytes());
                    digest_input.push(b'\n');
                    wesl_hashes.insert(rel.clone(), h);
                }
            }
        }
        for rec in registry.records.values() {
            if rec.kind == ResourceKind::ShaderLibrary && !rec.is_builtin {
                let hash = wesl_hashes
                    .get(&rec.source_file)
                    .cloned()
                    .unwrap_or_else(|| rec.source_hash.clone());
                shaders.push(serde_json::json!({
                    "uid": rec.uid.to_canonical(),
                    "path": rec.source_file,
                    "package_path": rec.package_path.as_str(),
                    "hash": hash,
                }));
            }
        }
        // The shared include tree can change without touching project sources.
        // Emit a dedicated `engine_fingerprint` so native editors detect built-in shader edits
        // without polluting the project `wesl_hashes` list sent to the inspector.
        let mut engine_digest_input = Vec::new();
        if let Ok(engine) = DiskWorkspaceStore::new(self.workspace_root.join("engine/assets/shaders"))
            && let Ok(files) = engine.list_files()
        {
            for rel in files {
                if (rel.ends_with(".wesl") || rel.ends_with(".shader.toml"))
                    && let Ok(hash) = engine.file_hash_prefix(&rel)
                {
                    let line = format!("engine/{rel}={hash}\n");
                    digest_input.extend_from_slice(line.as_bytes());
                    engine_digest_input.extend_from_slice(line.as_bytes());
                }
            }
        }
        let fingerprint = hex_encode(&sha256(&digest_input)[..16]);
        let engine_fingerprint = hex_encode(&sha256(&engine_digest_input)[..16]);
        let mut payload = serde_json::json!({
            "fingerprint": fingerprint,
            "engine_fingerprint": engine_fingerprint,
            "project_revision": self.state.read().unwrap().revision,
        });
        let params = parse_query(query);
        if !params.contains_key("summary") && params.get("previous") != Some(&fingerprint) {
            payload["shaders"] = serde_json::json!(shaders);
            payload["wesl_hashes"] = serde_json::json!(wesl_hashes);
        }
        HttpResponse::json(200, serde_json::to_vec(&payload).unwrap_or_default())
    }

    fn api_inspect_shader(&self, uid_str: &str, query: Option<&str>) -> HttpResponse {
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, format!("invalid shader uid: {uid_str}"));
        };
        let params = parse_query(query);
        let name = params.get("target").map(String::as_str).unwrap_or("web");
        let target = match name {
            "web" => export::Target::Web,
            "dx12" => export::Target::Dx12,
            "vulkan" => export::Target::Vulkan,
            _ => return HttpResponse::text(400, "unknown shader target"),
        };
        let (manifest_path, sources, req) =
            match self.resolve_shader_compile_request(uid, target, &[]) {
                Ok(v) => v,
                Err((status, msg)) => return HttpResponse::text(status, msg),
            };
        match crate::shader_cook::single(
            &self.workspace_root,
            &self.store,
            &sources,
            &req,
            target.shader_target(),
        ) {
            Ok(single) => {
                let audit = falx_shader_build::summarize_shader_audit(&single);
                let variants: Vec<serde_json::Value> = single
                    .entry
                    .variants
                    .iter()
                    .map(|v| {
                        serde_json::json!({
                            "pass": v.pass,
                            "role": v.role,
                            "variant_key_hash": format!("{:016x}", v.variant_key_hash),
                            "values": v.values,
                            "capabilities": v.capabilities,
                            "default_render_state": v.default_render_state,
                        })
                    })
                    .collect();
                let referencing_materials = {
                    let guard = self.state.read().unwrap();
                    let graph = falx_build::material_v2::MaterialInheritanceGraph::from_store(&self.store).ok();
                    let mut refs = Vec::new();
                    for rec in guard.registry.records.values() {
                        if rec.kind != ResourceKind::Material || rec.is_builtin {
                            continue;
                        }
                        let matched = graph
                            .as_ref()
                            .and_then(|g| g.resolve(rec.uid, Default::default(), |_| false).ok())
                            .is_some_and(|r| r.shader_uid == uid);
                        if matched {
                            refs.push(serde_json::json!({
                                "uid": rec.uid.to_canonical(),
                                "package_path": rec.package_path.as_str(),
                                "source_file": rec.source_file,
                            }));
                        }
                    }
                    refs.sort_by(|a, b| a["package_path"].as_str().cmp(&b["package_path"].as_str()));
                    refs
                };
                let payload = serde_json::json!({
                    "ok": true,
                    "uid": single.entry.uid.to_canonical(),
                    "path": single.entry.path,
                    "name": single.entry.name,
                    "domain": single.entry.domain,
                    "hidden": single.entry.hidden,
                    "category": single.entry.category,
                    "post_stage": single.entry.post_stage,
                    "post_order": single.entry.post_order,
                    "shading_model": single.entry.shading_model,
                    "lock_static_switches": single.entry.lock_static_switches,
                    "default_render_state": single.entry.default_render_state,
                    "layout": single.entry.layout,
                    "inferred_pass_keywords": single.entry.inferred_pass_keywords,
                    "default_keywords": single.entry.default_keywords,
                    "extra_passes": single.entry.extra_passes,
                    "ui_schema": single.ui_schema,
                    "variants": variants,
                    "referencing_materials": referencing_materials,
                    "audit": {
                        "material_stride_bytes": audit.material_stride_bytes,
                        "texture_count": audit.texture_count,
                        "sampler_count": audit.sampler_count,
                        "total_variants": audit.total_variants,
                        "raw_stages": audit.raw_stages,
                        "unique_blobs": audit.unique_blobs,
                        "dedup_ratio": audit.dedup_ratio,
                        "passes": audit.passes.iter().map(|p| serde_json::json!({
                            "pass": p.pass,
                            "role": p.role,
                            "inferred_keywords": p.inferred_keywords,
                            "variant_count": p.variant_count,
                            "fallback_default_variants": p.fallback_default_variants,
                            "custom_wpo_or_clip_variants": p.custom_wpo_or_clip_variants,
                        })).collect::<Vec<_>>(),
                    },
                });
                HttpResponse::json(200, serde_json::to_vec(&payload).unwrap_or_default())
            }
            Err(diag) => {
                let payload = serde_json::json!({
                    "ok": false,
                    "uid": uid.to_canonical(),
                    "path": manifest_path,
                    "fallback": "default_material",
                    "diagnostic": diag,
                });
                HttpResponse::json(422, serde_json::to_vec(&payload).unwrap_or_default())
            }
        }
    }

    fn api_clean_ghost_textures(&self, uid_str: &str, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        #[derive(Deserialize)]
        struct CleanRequest {
            active_slots: Vec<String>,
        }
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, format!("invalid material uid: {uid_str}"));
        };
        let req: CleanRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid payload: {e}")),
        };
        let _guard = self.import_lock.lock().unwrap();
        let rec = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if r.kind == ResourceKind::Material && r.meta_file.is_none() && !r.is_builtin => r,
                _ => return HttpResponse::text(404, "native material not found"),
            }
        };
        let raw = match self.store.read_file(&rec.source_file) {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let mut mat = if falx_build::material_v2::is_v2_material_toml(&raw) {
            match falx_build::material_v2::MaterialTomlV2::parse(&rec.source_file, &raw) {
                Ok(m) => m,
                Err(e) => return HttpResponse::text(400, e.0),
            }
        } else {
            return HttpResponse::text(400, "material must be Material 2.0 format");
        };
        let refs: Vec<&str> = req.active_slots.iter().map(String::as_str).collect();
        let removed = mat.clean_ghost_textures(&refs);
        let new_bytes = match mat.to_toml_bytes() {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        if let Err(e) = self.store.write_file_atomic(&rec.source_file, &new_bytes) {
            return HttpResponse::text(500, e.0);
        }
        let mut invalidated_uids = vec![uid];
        if let Ok(graph) = falx_build::material_v2::MaterialInheritanceGraph::from_store(&self.store) {
            for desc in graph.reverse_dependents(uid) {
                if !invalidated_uids.contains(&desc) {
                    invalidated_uids.push(desc);
                }
            }
        }
        match Self::load_state(&self.store, true) {
            Ok(next) => {
                let change = self.publish(next);
                let text = String::from_utf8(new_bytes).unwrap_or_default();
                let mut updated_files = BTreeMap::new();
                updated_files.insert(rec.source_file.clone(), text);
                let payload = serde_json::json!({
                    "ok": true,
                    "removed": removed,
                    "updated_files": updated_files,
                    "file_hashes": crate::native_project::file_hashes(&updated_files),
                    "invalidated_uids": invalidated_uids.iter().map(|u| u.to_canonical()).collect::<Vec<_>>(),
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after ghost cleanup failed: {e}")),
        }
    }

    fn api_fix_texture_srgb(&self, uid_str: &str, body: &[u8]) -> HttpResponse {
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        #[derive(Deserialize)]
        struct FixRequest {
            expect_srgb: bool,
        }
        let Ok(uid) = AssetUid::parse(uid_str) else {
            return HttpResponse::text(400, format!("invalid texture uid: {uid_str}"));
        };
        let req: FixRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid payload: {e}")),
        };
        let _guard = self.import_lock.lock().unwrap();
        let rec = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if r.kind == ResourceKind::Texture && r.meta_file.is_some() => r,
                _ => return HttpResponse::text(404, "texture asset not found"),
            }
        };
        let meta_path = rec.meta_file.unwrap();
        let raw = match self.store.read_file(&meta_path) {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let mut meta = match AssetMeta::parse(&meta_path, &raw) {
            Ok(m) => m,
            Err(e) => return HttpResponse::text(400, e.0),
        };
        let mut tex_meta = meta.texture.clone().unwrap_or_else(|| {
            falx_build::meta::TextureMeta::for_type(falx_build::meta::TextureType::infer(
                &rec.source_file,
            ))
        });
        if req.expect_srgb {
            tex_meta.texture_type = falx_build::meta::TextureType::Color;
        } else if matches!(
            tex_meta.texture_type,
            falx_build::meta::TextureType::Color | falx_build::meta::TextureType::Ui
        ) {
            tex_meta.texture_type = falx_build::meta::TextureType::Masks;
        }
        for rule in tex_meta.platforms.values_mut() {
            if let Some(fmt) = rule.format
                && fmt.is_srgb() != req.expect_srgb
            {
                rule.format = None;
            }
        }
        meta.texture = Some(tex_meta);
        let new_bytes = match meta.to_toml_bytes() {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        if let Err(e) = self.store.write_file_atomic(&meta_path, &new_bytes) {
            return HttpResponse::text(500, e.0);
        }
        match Self::load_state(&self.store, true) {
            Ok(next) => {
                let change = self.publish(next);
                let text = String::from_utf8(new_bytes).unwrap_or_default();
                let mut updated_files = BTreeMap::new();
                updated_files.insert(meta_path.clone(), text);
                let payload = serde_json::json!({
                    "ok": true,
                    "meta_path": meta_path,
                    "updated_files": updated_files,
                    "file_hashes": crate::native_project::file_hashes(&updated_files),
                    "invalidated_uids": [uid.to_canonical()],
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after sRGB fix failed: {e}")),
        }
    }

    fn api_animation_compression_stats(&self, body: &[u8]) -> HttpResponse {
        use falx_build::anim_compress::{CompressionTier, compress_for_cook};
        #[derive(Deserialize)]
        struct StatsRequest {
            clip_uid: String,
            #[serde(default)]
            tier: Option<CompressionTier>,
            #[serde(default)]
            apply: bool,
        }
        let req: StatsRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid payload: {e}")),
        };
        let Ok(uid) = AssetUid::parse(&req.clip_uid) else {
            return HttpResponse::text(400, format!("invalid clip uid: {}", req.clip_uid));
        };
        if req.apply && self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        let _guard = if req.apply {
            Some(self.import_lock.lock().unwrap())
        } else {
            None
        };
        let rec = {
            let guard = self.state.read().unwrap();
            match guard.registry.get(uid).cloned() {
                Some(r) if r.kind == ResourceKind::AnimationClip && !r.is_builtin => r,
                _ => return HttpResponse::text(404, "animation clip not found"),
            }
        };
        let src_bytes = match self.store.read_file(&rec.source_file) {
            Ok(b) => b,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let (raw_clip, rest_rig, current_tier, meta_opt) = if let Some(meta_path) = &rec.meta_file {
            let meta_bytes = match self.store.read_file(meta_path) {
                Ok(b) => b,
                Err(e) => return HttpResponse::text(500, e.0),
            };
            let meta = match AssetMeta::parse(meta_path, &meta_bytes) {
                Ok(m) => m,
                Err(e) => return HttpResponse::text(400, e.0),
            };
            let model_meta = meta.model.as_ref().cloned().unwrap_or_default();
            let (raw, rig) = match falx_build::import_model_clip_with_rest_rig(
                &rec.source_file,
                &src_bytes,
                model_meta.scale,
                rec.sub_index.unwrap_or(0) as usize,
                &|ext| self.store.read_file(ext).ok(),
            ) {
                Ok(pair) => pair,
                Err(e) => return HttpResponse::text(500, e.0),
            };
            let tier = model_meta.animation_compression.tier_for(&raw.name);
            (raw, Some(rig), tier, Some((meta_path.clone(), meta)))
        } else {
            let raw = match falx_build::project::AnimationToml::parse(&rec.source_file, &src_bytes)
                .and_then(|t| t.to_cooked())
            {
                Ok(c) => c,
                Err(e) => return HttpResponse::text(500, e.0),
            };
            (raw, None, CompressionTier::Standard, None)
        };

        let active_tier = req.tier.unwrap_or(current_tier);
        let mut all_tiers = serde_json::Map::new();
        let mut active_stats = None;
        for (key, tier) in [
            ("lossless", CompressionTier::Lossless),
            ("high", CompressionTier::High),
            ("standard", CompressionTier::Standard),
            ("compact", CompressionTier::Compact),
        ] {
            match compress_for_cook(&raw_clip, rest_rig.as_ref(), tier) {
                Ok((_, stats)) => {
                    if tier == active_tier {
                        active_stats = Some(stats.clone());
                    }
                    all_tiers.insert(key.into(), serde_json::to_value(stats).unwrap_or_default());
                }
                Err(e) => return HttpResponse::text(500, e.0),
            }
        }
        let Some(stats) = active_stats else {
            return HttpResponse::text(500, "failed to compute compression stats");
        };

        if req.apply
            && let Some(target_tier) = req.tier
        {
            let Some((meta_path, mut meta)) = meta_opt else {
                return HttpResponse::text(
                    400,
                    "standalone .anim.toml clips use Standard tier and have no model .meta",
                );
            };
            let mut model_meta = meta.model.clone().unwrap_or_default();
            model_meta
                .animation_compression
                .clip_overrides
                .insert(raw_clip.name.clone(), target_tier);
            meta.model = Some(model_meta);
            let new_bytes = match meta.to_toml_bytes() {
                Ok(b) => b,
                Err(e) => return HttpResponse::text(500, e.0),
            };
            if let Err(e) = self.store.write_file_atomic(&meta_path, &new_bytes) {
                return HttpResponse::text(500, e.0);
            }
            return match Self::load_state(&self.store, true) {
                Ok(next) => {
                    let change = self.publish(next);
                    let text = String::from_utf8(new_bytes).unwrap_or_default();
                    let mut updated_files = BTreeMap::new();
                    updated_files.insert(meta_path.clone(), text);
                    let payload = serde_json::json!({
                        "ok": true,
                        "clip_uid": uid.to_canonical(),
                        "clip_name": raw_clip.name,
                        "tier": target_tier,
                        "can_override": true,
                        "stats": stats,
                        "tiers": all_tiers,
                        "meta_path": meta_path,
                        "updated_files": updated_files,
                        "file_hashes": crate::native_project::file_hashes(&updated_files),
                        "invalidated_uids": [uid.to_canonical()],
                    });
                    change.response(payload)
                }
                Err(e) => HttpResponse::text(500, format!("rescan after tier update failed: {e}")),
            };
        }

        let payload = serde_json::json!({
            "ok": true,
            "clip_uid": uid.to_canonical(),
            "clip_name": raw_clip.name,
            "tier": active_tier,
            "can_override": meta_opt.is_some(),
            "stats": stats,
            "tiers": all_tiers,
        });
        match serde_json::to_vec(&payload) {
            Ok(bytes) => HttpResponse::json(200, bytes),
            Err(e) => HttpResponse::text(500, e.to_string()),
        }
    }

    fn api_animation_retarget(&self, body: &[u8]) -> HttpResponse {
        use falx_runtime::animation::retarget::{
            ChainMapping, IkRig, RetargetChain, RetargetProfile, RootScaleMode, retarget_clip,
        };
        if self.read_only {
            return HttpResponse::text(403, "server is running in read-only mode");
        }
        #[derive(Deserialize)]
        struct ChainPreviewInput {
            source_chain: String,
            target_chain: String,
            #[serde(default = "default_one")]
            ik_blend: f32,
            #[serde(default = "default_one")]
            rotation_alpha: f32,
        }
        fn default_one() -> f32 {
            1.0
        }
        #[derive(Deserialize)]
        struct RetargetApiRequest {
            #[serde(default)]
            source_skeleton: String,
            #[serde(default)]
            target_skeleton: String,
            clip_uid: String,
            #[serde(default)]
            source_ikrig_path: String,
            #[serde(default)]
            target_ikrig_path: String,
            #[serde(default)]
            profile_path: String,
            output_path: String,
            #[serde(default)]
            sample_rate: Option<f32>,
            #[serde(default)]
            chain_mappings: Vec<ChainPreviewInput>,
        }
        let req: RetargetApiRequest = match serde_json::from_slice(body) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("invalid retarget payload: {e}")),
        };
        let output_path = req.output_path.trim().replace('\\', "/");
        if validate_path(&output_path).is_err()
            || !output_path.starts_with("assets/")
            || !output_path.to_ascii_lowercase().ends_with(".anim.toml")
        {
            return HttpResponse::text(
                400,
                "output_path must be under assets/ and end with .anim.toml",
            );
        }
        let Ok(clip_uid) = AssetUid::parse(req.clip_uid.trim()) else {
            return HttpResponse::text(400, format!("invalid clip_uid: {}", req.clip_uid));
        };
        let _guard = self.import_lock.lock().unwrap();

        let load_rig_by_uid = |uid_str: &str| -> std::result::Result<falx_runtime::rig::Rig, String> {
            let uid = AssetUid::parse(uid_str.trim())
                .map_err(|_| format!("invalid skeleton uid: {uid_str}"))?;
            let cooked = self.get_or_cook_fcook(CookPlatform::Web, uid)?;
            let CookedAsset::Mesh(mesh) =
                CookedAsset::decode(ResourceKind::Mesh, &cooked.bytes).map_err(|e| e.0)?
            else {
                return Err(format!("asset {uid} is not a mesh"));
            };
            let binding = mesh
                .binding
                .ok_or_else(|| format!("mesh {uid} has no skeleton rig"))?;
            if binding.rig.nodes.is_empty() {
                return Err(format!("mesh {uid} has an empty skeleton"));
            }
            Ok(binding.rig)
        };

        let clip_cooked = match self.get_or_cook_fcook(CookPlatform::Web, clip_uid) {
            Ok(c) => c,
            Err(e) => return HttpResponse::text(404, format!("failed to load clip: {e}")),
        };
        let decoded_clip = match CookedAsset::decode(ResourceKind::AnimationClip, &clip_cooked.bytes) {
            Ok(c) => c,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let CookedAsset::AnimationClip(input_clip) = decoded_clip else {
            return HttpResponse::text(400, "asset is not an animation clip");
        };

        let read_opt_json = |path: &str| -> Option<String> {
            let p = path.trim().replace('\\', "/");
            if p.is_empty() || validate_path(&p).is_err() || !self.store.exists(&p) {
                return None;
            }
            self.store
                .read_file(&p)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
        };

        let profile_opt = read_opt_json(&req.profile_path)
            .and_then(|text| RetargetProfile::from_json(&text).ok());
        let src_ik_opt = read_opt_json(&req.source_ikrig_path)
            .or_else(|| {
                profile_opt
                    .as_ref()
                    .and_then(|p| read_opt_json(&p.source_rig))
            })
            .and_then(|text| IkRig::from_json(&text).ok());
        let tgt_ik_opt = read_opt_json(&req.target_ikrig_path)
            .or_else(|| {
                profile_opt
                    .as_ref()
                    .and_then(|p| read_opt_json(&p.target_rig))
            })
            .and_then(|text| IkRig::from_json(&text).ok());

        let src_uid_str = if !req.source_skeleton.trim().is_empty() {
            req.source_skeleton.clone()
        } else if let Some(ik) = &src_ik_opt
            && !ik.skeleton.is_nil()
        {
            ik.skeleton.to_canonical()
        } else {
            return HttpResponse::text(400, "source_skeleton is required");
        };
        let tgt_uid_str = if !req.target_skeleton.trim().is_empty() {
            req.target_skeleton.clone()
        } else if let Some(ik) = &tgt_ik_opt
            && !ik.skeleton.is_nil()
        {
            ik.skeleton.to_canonical()
        } else {
            return HttpResponse::text(400, "target_skeleton is required");
        };

        let source_rig = match load_rig_by_uid(&src_uid_str) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("source skeleton: {e}")),
        };
        let target_rig = match load_rig_by_uid(&tgt_uid_str) {
            Ok(r) => r,
            Err(e) => return HttpResponse::text(400, format!("target skeleton: {e}")),
        };

        // Fallback IkRig builder when user runs direct skeleton-to-skeleton retarget without sidecar files.
        let synthesize_ik = |rig: &falx_runtime::rig::Rig, uid_str: &str| -> IkRig {
            let root_idx = rig.motion_root().unwrap_or(0);
            let root_bone = rig
                .nodes
                .get(root_idx)
                .map(|n| n.name.clone())
                .unwrap_or_default();
            let mut chains = Vec::new();
            for (idx, node) in rig.nodes.iter().enumerate() {
                if idx == root_idx || node.name.is_empty() {
                    continue;
                }
                chains.push(RetargetChain {
                    name: node.name.clone(),
                    start_bone: node.name.clone(),
                    end_bone: node.name.clone(),
                    ik_blend: 0.0,
                    pole_hint: None,
                });
            }
            IkRig {
                version: 1,
                name: format!("auto_{uid_str}"),
                skeleton: AssetUid::parse(uid_str.trim()).unwrap_or_default(),
                root_bone: root_bone.clone(),
                pelvis_bone: root_bone,
                reference_pose_offsets: BTreeMap::new(),
                chains,
            }
        };

        let src_ik = src_ik_opt.unwrap_or_else(|| synthesize_ik(&source_rig, &src_uid_str));
        let tgt_ik = tgt_ik_opt.unwrap_or_else(|| synthesize_ik(&target_rig, &tgt_uid_str));
        let profile = if let Some(mut p) = profile_opt {
            if let Some(sr) = req.sample_rate
                && sr.is_finite()
                && sr > 0.0
            {
                p.sample_rate = sr;
            }
            p
        } else {
            let src_names: std::collections::HashSet<&str> =
                src_ik.chains.iter().map(|c| c.name.as_str()).collect();
            let tgt_names: std::collections::HashSet<&str> =
                tgt_ik.chains.iter().map(|c| c.name.as_str()).collect();
            let mut mappings: Vec<ChainMapping> = req
                .chain_mappings
                .iter()
                .filter(|m| {
                    src_names.contains(m.source_chain.as_str())
                        && tgt_names.contains(m.target_chain.as_str())
                })
                .map(|m| ChainMapping {
                    source_chain: m.source_chain.clone(),
                    target_chain: m.target_chain.clone(),
                    ik_blend: Some(m.ik_blend.clamp(0.0, 1.0)),
                    rotation_alpha: m.rotation_alpha.clamp(0.0, 1.0),
                })
                .collect();
            if mappings.is_empty() {
                for chain in &src_ik.chains {
                    if tgt_names.contains(chain.name.as_str()) {
                        mappings.push(ChainMapping {
                            source_chain: chain.name.clone(),
                            target_chain: chain.name.clone(),
                            ik_blend: Some(0.0),
                            rotation_alpha: 1.0,
                        });
                    }
                }
            }
            RetargetProfile {
                version: 1,
                name: "editor_retarget".into(),
                source_rig: req.source_ikrig_path.clone(),
                target_rig: req.target_ikrig_path.clone(),
                root_scale_mode: RootScaleMode::GloballyScaled,
                sample_rate: req.sample_rate.unwrap_or(30.0).clamp(5.0, 120.0),
                stride_scale: 1.0,
                chain_mappings: mappings,
            }
        };

        let (retargeted, report) = match retarget_clip(
            &source_rig,
            &src_ik,
            &target_rig,
            &tgt_ik,
            &profile,
            &input_clip,
        ) {
            Ok(pair) => pair,
            Err(e) => return HttpResponse::text(422, format!("retarget failed: {e}")),
        };
        let out_uid = AssetUid::deterministic("retarget", &output_path);
        let toml_bytes =
            match falx_build::project::AnimationToml::from_cooked(out_uid, &retargeted)
                .to_toml_bytes()
            {
                Ok(b) => b,
                Err(e) => return HttpResponse::text(500, e.0),
            };
        if let Err(e) = self.store.write_file_atomic(&output_path, &toml_bytes) {
            return HttpResponse::text(500, e.0);
        }
        match self.rescanned_state() {
            Ok(next) => {
                let change = self.publish(next);
                let payload = serde_json::json!({
                    "ok": true,
                    "output_path": output_path,
                    "clip_uid": out_uid.to_canonical(),
                    "frames_sampled": report.frames_sampled,
                    "pelvis_height_ratio": report.pelvis_height_ratio,
                    "effective_root_scale": report.effective_root_scale,
                    "max_end_effector_error": report.max_end_effector_error,
                    "chain_reports": report.chain_reports,
                    "message": format!("已生成重定向动画 {} ({} 帧)", output_path, report.frames_sampled),
                });
                change.response(payload)
            }
            Err(e) => HttpResponse::text(500, format!("rescan after retarget failed: {e}")),
        }
    }

    // Editors start with the engine paths and project variants of Lit/Unlit.
    // Only include explicitly requested project programs, even when an unused
    // shader would fail to compile. Export still uses the complete inventory.
    fn editor_shader_requests(
        &self,
        registry: &falx_build::registry::AssetRegistry,
        target: export::Target,
        include: &str,
    ) -> Result<(BTreeMap<String, Vec<u8>>, Vec<falx_shader_build::v2::ShaderCompileRequestV2>)> {
        let (sources, mut requests) = project_assets::collect_project_shader_requests_v2(
            &self.store, registry, target, None,
        )?;
        let mut paths = std::collections::BTreeSet::new();
        for uid in include.split(',').filter(|id| !id.is_empty()) {
            let uid = AssetUid::parse(uid)?;
            if let Some(record) = registry.get(uid)
                && record.kind == ResourceKind::ShaderLibrary
            {
                paths.insert(record.source_file.as_str());
            }
        }
        requests.retain(|req| {
            let path = req.manifest_path.as_str();
            matches!(path, project_assets::LIT | project_assets::UNLIT)
                || falx_shader_build::BUILTIN_SYSTEM_SHADERS.contains(&path)
                || paths.contains(path)
        });
        Ok((sources, requests))
    }

    fn api_shader_manifest(&self, query: Option<&str>) -> HttpResponse {
        // Concurrent page opens share the just-cooked objects. Do not hold the
        // project lock across scans, compilation, compression or downloads.
        let _guard = self.shader_build.lock().unwrap();
        let started = std::time::Instant::now();
        let params = parse_query(query);
        let single = if let Some(uid) = params.get("uid") {
            let Ok(uid) = AssetUid::parse(uid) else {
                return HttpResponse::text(400, "invalid shader uid");
            };
            let extra_variants = match Self::parse_extra_variants_param(&params) {
                Ok(v) => v,
                Err((status, msg)) => return HttpResponse::text(status, msg),
            };
            match self.resolve_shader_compile_request(uid, export::Target::Web, &extra_variants) {
                Ok((_, sources, req)) => Some((sources, vec![req])),
                Err((status, message)) => return HttpResponse::text(status, message),
            }
        } else {
            None
        };
        let result = (|| -> Result<Vec<u8>> {
            let (sources, requests) = match single {
                Some(inputs) => inputs,
                None => {
                    let registry = self.state.read().unwrap().registry.clone();
                    if params.get("base").is_some_and(|v| v == "1") {
                        let include = params.get("include").map_or("", String::as_str);
                        self.editor_shader_requests(&registry, export::Target::Web, include)?
                    } else {
                        project_assets::collect_project_shader_requests_v2(
                            &self.store, &registry, export::Target::Web, None,
                        )?
                    }
                }
            };
            let cooked = crate::shader_cook::cook(
                &self.workspace_root, &self.store, &sources, &requests,
                falx_shader_build::ShaderTarget::Web,
            )?;
            let compiled = cooked.iter().filter(|shader| !shader.hit).count();
            let engine = self.workspace_root.canonicalize()?;
            let mut files = HashMap::new();
            let mut objects = Vec::new();
            let mut shaders = Vec::new();
            for shader in cooked {
                let entry = &shader.library.shaders[0];
                let root = if shader.shared { &engine } else { &self.project_root };
                let path = root.join(&shader.relative);
                let canonical = path.canonicalize()?;
                if canonical != path || !canonical.starts_with(root) {
                    return Err("invalid shader cache path".into());
                }
                let url = format!("/.falx/cache/shaders/web/{}.fshader", shader.hash);
                let modified = path.metadata()?.modified()?;
                if ["br", "gz"].iter().any(|ext| {
                    !path.with_added_extension(ext).symlink_metadata().is_ok_and(|m| {
                        m.is_file() && m.len() > 0 && m.modified().is_ok_and(|time| time >= modified)
                    })
                }) {
                    objects.push(path.clone());
                }
                shaders.push(serde_json::json!({
                    "uid": entry.uid.to_canonical(), "name": entry.name,
                    "hash": shader.hash, "url": url, "variants": entry.variants.len(),
                }));
                files.insert(url, path);
            }
            crate::web_build::precompress_shaders(&self.workspace_root, &objects)?;
            self.shader_files.write().unwrap().extend(files);
            Ok(serde_json::to_vec(&serde_json::json!({
                "shaders": shaders, "compiled": compiled, "elapsed_ms": started.elapsed().as_millis(),
            }))?)
        })();
        match result {
            Ok(bytes) => HttpResponse::json(200, bytes),
            Err(e) => {
                if let Some(diag) = e.downcast_ref::<falx_shader_build::frontend::ShaderCompileDiagnostic>() {
                    let body = serde_json::json!({
                        "uid": params.get("uid"), "path": diag.file, "fallback": "default_material",
                        "diagnostic": diag,
                    });
                    HttpResponse::json(422, body.to_string().into_bytes())
                } else {
                    HttpResponse::text(500, format!("shader build failed: {e}"))
                }
            }
        }
    }

    fn api_compile_shaders(&self, query: Option<&str>) -> HttpResponse {
        let params = parse_query(query);
        let name = params.get("target").map(String::as_str).unwrap_or("web");
        let target = match name {
            "web" => export::Target::Web,
            "dx12" => export::Target::Dx12,
            "vulkan" => export::Target::Vulkan,
            _ => return HttpResponse::text(400, "unknown shader target"),
        };
        let registry = self.state.read().unwrap().registry.clone();
        let library = if params.get("base").is_some_and(|v| v == "1") {
            self.editor_shader_requests(&registry, target, "").and_then(|(sources, requests)| {
                let cooked = crate::shader_cook::cook(
                    &self.workspace_root, &self.store, &sources, &requests, target.shader_target(),
                )?;
                crate::shader_cook::combine(cooked, true)
            })
        } else {
            project_assets::project_shader_library_v2_from_store(
                &self.workspace_root, &self.store, &registry, target, None,
            )
        };
        match library.and_then(|lib| {
            let bytes = lib.encode()?;
            if name == "web" {
                Ok(bytes)
            } else {
                crate::native_project::sign_library(&self.project_root, name, bytes)
            }
        }) {
            Ok(body) => HttpResponse::bytes(200, "application/octet-stream", body),
            Err(err) => HttpResponse::text(400, format!("shader compile failed: {err}")),
        }
    }

    fn api_export(&self, target_str: &str, query: Option<&str>, body: &[u8]) -> HttpResponse {
        let target = match export::Target::parse(target_str) {
            Ok(t) => t,
            Err(err) => return HttpResponse::text(400, err.to_string()),
        };
        let mut opts = export::ExportOptions::default();
        if let Some(q) = query {
            for pair in q.split('&') {
                if let Some((k, v)) = pair.split_once('=') {
                    match k {
                        "profiler" => {
                            opts.profiler = matches!(v, "1" | "true" | "yes");
                        }
                        "profilerPort" | "profiler_port" => {
                            if let Ok(p) = v.parse::<u16>() {
                                opts.profiler_port = Some(p);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if !body.is_empty() {
            let Ok(serde_json::Value::Object(val)) = serde_json::from_slice(body) else {
                return HttpResponse::text(400, "invalid export options");
            };
            if let Some(server) = val.get("cloudServer") {
                let addr = match falx_runtime::fileloader::cloud::parse_origin(
                    server.as_str().unwrap_or(""),
                ) {
                    Ok(addr) => addr,
                    Err(err) => return HttpResponse::text(400, err),
                };
                if self.read_only {
                    return HttpResponse::text(403, "read-only project");
                }
                opts.cloud = Some((addr, self.project_root.clone()));
            }
            if let Some(p) = val.get("profiler").and_then(|v| v.as_bool()) {
                opts.profiler = p;
            }
            if let Some(port) = val
                .get("profilerPort")
                .or_else(|| val.get("profiler_port"))
                .and_then(|v| v.as_u64())
                .and_then(|v| u16::try_from(v).ok())
            {
                opts.profiler_port = Some(port);
            }
        }
        let Ok(_guard) = self.export_lock.try_lock() else {
            return HttpResponse::text(503, "another export is in progress");
        };
        let (manifest, settings, registry) = {
            let g = self.state.read().unwrap();
            (g.manifest.clone(), g.settings.clone(), g.registry.clone())
        };
        match export::bundle_from_store_with_options(
            &self.workspace_root,
            target,
            &self.store,
            &manifest,
            &settings,
            &registry,
            opts,
        ) {
            Ok(body) => HttpResponse::bytes(200, target.content_type(), body),
            Err(err) => HttpResponse::text(500, format!("{} export failed: {err}", target.name())),
        }
    }

    fn api_download_archive(&self) -> HttpResponse {
        let files = match self.store.list_files() {
            Ok(f) => f,
            Err(e) => return HttpResponse::text(500, e.0),
        };
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = ZipWriter::new(&mut cursor);
            let opts =
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for rel in files {
                if rel.starts_with(".falx/") {
                    continue;
                }
                let Ok(bytes) = self.store.read_file(&rel) else {
                    continue;
                };
                if zip.start_file(&rel, opts).is_err() || zip.write_all(&bytes).is_err() {
                    return HttpResponse::text(500, format!("failed archiving {rel}"));
                }
            }
            if zip.finish().is_err() {
                return HttpResponse::text(500, "failed finishing archive");
            }
        }
        let name = self
            .state
            .read()
            .unwrap()
            .manifest
            .name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect::<String>();
        HttpResponse::bytes(200, "application/zip", cursor.into_inner()).with_header(
            "Content-Disposition",
            format!("attachment; filename=\"{name}.zip\""),
        )
    }
}

fn is_lightweight_authoring_file(rel: &str) -> bool {
    if rel.starts_with(".falx/") {
        return false;
    }
    if matches!(
        rel,
        "project.toml"
            | "settings/render.toml"
            | "settings/window.toml"
            | "settings/views.json"
            | TEXTURE_SETTINGS_PATH
            | "cameras.json"
    ) {
        return true;
    }
    let lower = rel.to_ascii_lowercase();
    lower.ends_with(".toml")
        || lower.ends_with(".meta")
        || lower.ends_with(".wesl")
        || lower.ends_with(".ikrig.json")
        || lower.ends_with(".retarget.json")
        || animation_graph::is_graph_path(rel)
        || (lower.starts_with("gameplay/") && lower.ends_with(".rs"))
}

fn parse_query(query: Option<&str>) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Some(q) = query else {
        return map;
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(input: &str) -> String {
    let mut bytes = Vec::with_capacity(input.len());
    let mut iter = input.as_bytes().iter().copied();
    while let Some(b) = iter.next() {
        if b == b'%' {
            if let (Some(h), Some(l)) = (iter.next(), iter.next())
                && let (Some(hv), Some(lv)) = ((h as char).to_digit(16), (l as char).to_digit(16))
            {
                bytes.push((hv * 16 + lv) as u8);
                continue;
            }
        } else if b == b'+' {
            bytes.push(b' ');
            continue;
        }
        bytes.push(b);
    }
    String::from_utf8(bytes).unwrap_or_else(|_| input.to_owned())
}

fn encode_png_rgba8(rgba: &[u8], w: u32, h: u32) -> std::result::Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut buf, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut writer = enc
            .write_header()
            .map_err(|e| format!("png header error: {e}"))?;
        writer
            .write_image_data(rgba)
            .map_err(|e| format!("png write error: {e}"))?;
    }
    Ok(buf)
}

fn render_material_sphere_rgba8(surface: &mesh_thumbnail::Surface, size: u32) -> Vec<u8> {
    use falx_runtime::foundation::math::Vec2;
    let s = size as usize;
    let mut out = vec![0_u8; s * s * 4];
    let cx = s as f32 * 0.5;
    let cy = s as f32 * 0.47;
    let r_sph = s as f32 * 0.36;
    let lx = -0.45_f32;
    let ly = -0.58_f32;
    let lz = 0.68_f32;
    let metal = surface.metallic().clamp(0.0, 1.0);
    let rough = surface.roughness().clamp(0.05, 1.0);
    let shininess = 2.0_f32.powf((1.0 - rough) * 8.0 + 1.5);
    let base_c = surface.base_color();
    let (br0, bg0, bb0) = (
        base_c[0].clamp(0.0, 1.0) * 255.0,
        base_c[1].clamp(0.0, 1.0) * 255.0,
        base_c[2].clamp(0.0, 1.0) * 255.0,
    );
    let is_unlit = surface.is_unlit();
    for y in 0..s {
        for x in 0..s {
            let idx = (y * s + x) * 4;
            let dx = (x as f32 - cx) / r_sph;
            let dy = (y as f32 - cy) / r_sph;
            let r2 = dx * dx + dy * dy;
            if r2 > 1.0 {
                out[idx] = 18;
                out[idx + 1] = 21;
                out[idx + 2] = 28;
                out[idx + 3] = 255;
                continue;
            }
            let dz = (1.0 - r2).sqrt();
            let (mut br, mut bg, mut bb) = (br0, bg0, bb0);
            let uv = if surface.albedo.is_some() || surface.emissive.is_some() {
                Vec2::new(
                    0.5 + dx.atan2(dz) / std::f32::consts::TAU,
                    0.5 - dy.clamp(-1.0, 1.0).asin() / std::f32::consts::PI,
                )
            } else {
                Vec2::ZERO
            };
            if let Some(map) = &surface.albedo {
                let (color, _) = map.sample(uv);
                br *= color.x;
                bg *= color.y;
                bb *= color.z;
            }
            if is_unlit {
                let rgb = [br, bg, bb].map(|v| v as u8);
                out[idx..idx + 3].copy_from_slice(&rgb);
                out[idx + 3] = 255;
                continue;
            }
            let [er, eg, eb] = surface
                .emission(uv)
                .to_array()
                .map(|e| e.clamp(0., 1.) * 255.);
            let ndotl = (dx * lx + dy * ly + dz * lz).max(0.0);
            let hx = lx;
            let hy = ly;
            let hz = lz + 1.0;
            let hl = (hx * hx + hy * hy + hz * hz).sqrt();
            let ndoth = ((dx * hx + dy * hy + dz * hz) / hl).max(0.0);
            let spec = ndoth.powf(shininess) * (0.25 + (1.0 - rough) * 1.35);
            let diff = (1.0 - metal * 0.82) * (0.22 + ndotl * 0.88);
            let pr = (br * diff + (255.0 * (1.0 - metal) + br * metal) * spec + er * 0.85)
                .clamp(0.0, 255.0) as u8;
            let pg = (bg * diff + (255.0 * (1.0 - metal) + bg * metal) * spec + eg * 0.85)
                .clamp(0.0, 255.0) as u8;
            let pb = (bb * diff + (255.0 * (1.0 - metal) + bb * metal) * spec + eb * 0.85)
                .clamp(0.0, 255.0) as u8;
            out[idx] = pr;
            out[idx + 1] = pg;
            out[idx + 2] = pb;
            out[idx + 3] = 255;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_editor::project::DirectoryProject;
    use falx_runtime::fileloader::cooked::CookedPixelFormat;
    use falx_runtime::platform::http_server::StaticServer;
    use std::{fs, io::Read, net::TcpStream, sync::atomic::Ordering, thread, time::UNIX_EPOCH};

    #[test]
    fn sphere_thumbnail_keeps_unlit_parts_of_an_emission_map_dark() {
        use falx_runtime::fileloader::material_v2::{ParamValue, ResolvedMaterialV2};
        let mut mat = ResolvedMaterialV2::default_standard_lit();
        mat.params
            .insert("base_color".into(), ParamValue::Vec4([0., 0., 0., 1.]));
        mat.params
            .insert("metallic".into(), ParamValue::F32(1.));
        mat.params
            .insert("emissive_factor".into(), ParamValue::Vec4([1., 1., 1., 1.]));
        let surface = mesh_thumbnail::Surface {
            material: mat,
            albedo: None,
            emissive: Some(mesh_thumbnail::Texture {
                width: 2,
                height: 1,
                rgba: vec![0, 0, 0, 255, 255, 0, 0, 255],
            }),
        };
        let sphere = render_material_sphere_rgba8(&surface, 32);
        let rgb = |x: usize| &sphere[(16 * 32 + x) * 4..][..3];
        assert_eq!(rgb(10), [0, 0, 0]);
        assert!(rgb(22)[0] > 128);
        assert_eq!(&rgb(22)[1..], [0, 0]);
    }

    fn make_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let pixels: Vec<u8> = std::iter::repeat_n(rgba, (w * h) as usize)
            .flatten()
            .collect();
        encode_png_rgba8(&pixels, w, h).unwrap()
    }

    pub(super) fn create_temp_project(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../build/verification/ecs-cell-layout")
            .join(format!(
                "falx-proj-srv-{name}-{}-{stamp}",
                std::process::id()
            ));
        fs::create_dir_all(&dir).unwrap();
        let proj = DirectoryProject::new(name);
        for (rel, bytes) in &proj.files {
            if rel.starts_with(".falx/") {
                continue;
            }
            let full = dir.join(rel);
            if let Some(p) = full.parent() {
                fs::create_dir_all(p).unwrap();
            }
            fs::write(full, bytes).unwrap();
        }
        fs::create_dir_all(dir.join("assets/textures")).unwrap();
        fs::write(
            dir.join("assets/textures/brick_albedo.png"),
            make_png(16, 16, [220, 80, 60, 255]),
        )
        .unwrap();
        dir
    }

    pub(super) fn http_req(addr: std::net::SocketAddr, raw: &str) -> (String, Vec<u8>) {
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(raw.as_bytes()).unwrap();
        let _ = s.shutdown(std::net::Shutdown::Write);
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let sep = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (
            String::from_utf8(out[..sep].to_vec()).unwrap(),
            out[sep + 4..].to_vec(),
        )
    }

    #[test]
    fn irradiance_and_local_reflection_companions_follow_ibl_edits_without_overwrites() {
        use falx_editor::asset_ops::{delete_asset, move_or_rename_asset};
        const HDR: &str = "assets/env/sky.hdr";
        const GRID: &str = "assets/env/sky.hdr.irradiance.bin";
        const NEW_HDR: &str = "assets/env/moved.hdr";
        const NEW_GRID: &str = "assets/env/moved.hdr.irradiance.bin";
        const SPEC: &str = "assets/env/sky.hdr.reflections.bin";
        const NEW_SPEC: &str = "assets/env/moved.hdr.reflections.bin";
        let hdr = falx_build::ibl::generate_studio_hdr(8, 4);
        let mut project = DirectoryProject::new("irradiance");
        project.set_file(HDR.into(), hdr.clone());
        project.set_file(GRID.into(), b"probes".to_vec());
        project.set_file(SPEC.into(), b"local".to_vec());
        project.set_file(NEW_GRID.into(), b"unrelated".to_vec());
        project.rescan().unwrap();
        let uid = project.registry.resolve_path("/assets/env/sky").unwrap();
        let hash = hex_encode(&sha256(&hdr)[..16]);
        assert_eq!(project.file_hash(HDR), Some(hash.as_str()));
        assert_ne!(project.registry.get(uid).unwrap().source_hash, hash);
        assert!(move_or_rename_asset(&mut project, uid, NEW_HDR).is_err());
        assert_eq!(project.files[NEW_GRID], b"unrelated");
        project.remove_file(NEW_GRID);
        move_or_rename_asset(&mut project, uid, NEW_HDR).unwrap();
        assert!(!project.files.contains_key(GRID));
        assert_eq!(project.files[NEW_GRID], b"probes");
        assert_eq!(project.files[NEW_SPEC], b"local");
        assert!(!project.files.contains_key(SPEC));
        delete_asset(&mut project, uid, false).unwrap();
        assert!(!project.files.contains_key(NEW_GRID));
        assert!(!project.files.contains_key(NEW_SPEC));

        let dir = create_temp_project("irradiance");
        let store = DiskWorkspaceStore::new(&dir).unwrap();
        store.write_file_atomic(HDR, &hdr).unwrap();
        store.write_file_atomic(GRID, b"probes").unwrap();
        store.write_file_atomic(SPEC, b"local").unwrap();
        store.write_file_atomic(NEW_GRID, b"unrelated").unwrap();
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let body = serde_json::to_vec(&serde_json::json!({
            "uid": uid.to_canonical(), "new_path": NEW_HDR
        })).unwrap();
        assert_eq!(srv.api_move_asset(&body).status, 409);
        assert_eq!(store.read_file(NEW_GRID).unwrap(), b"unrelated");
        assert_eq!(store.read_file(GRID).unwrap(), b"probes");
        store.remove_file(NEW_GRID).unwrap();
        // An existing PNG with the same package path fails the post-move
        // scan. All original files must still be available afterwards.
        let conflicting = serde_json::to_vec(&serde_json::json!({
            "uid": uid.to_canonical(), "new_path": "assets/textures/brick_albedo.hdr"
        })).unwrap();
        assert_eq!(srv.api_move_asset(&conflicting).status, 500);
        assert_eq!(store.read_file(HDR).unwrap(), hdr);
        assert_eq!(store.read_file(GRID).unwrap(), b"probes");
        assert!(store.exists("assets/env/sky.hdr.meta"));
        assert!(!store.exists("assets/textures/brick_albedo.hdr.irradiance.bin"));
        assert_eq!(store.read_file(SPEC).unwrap(), b"local");
        assert!(!store.exists("assets/textures/brick_albedo.hdr.reflections.bin"));
        store.write_file_atomic(NEW_SPEC, b"unrelated").unwrap();
        assert_eq!(srv.api_move_asset(&body).status, 409);
        store.remove_file(NEW_SPEC).unwrap();
        // Reflection-only IBLs must not be moved into the absent grid slot.
        store.remove_file(GRID).unwrap();
        assert_eq!(srv.api_move_asset(&body).status, 200);
        assert!(!store.exists(GRID));
        assert!(!store.exists(NEW_GRID));
        assert_eq!(store.read_file(NEW_SPEC).unwrap(), b"local");
        assert_eq!(srv.api_delete_asset(&body).status, 200);
        assert!(!store.exists(NEW_HDR));
        assert!(!store.exists(NEW_GRID));
        assert!(!store.exists(NEW_SPEC));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn web_shader_manifest_reuses_cooked_files_across_restarts() {
        let dir = create_temp_project("shader-manifest");
        let request = |path: &str| HttpRequest {
            method: "GET".into(), target: path.into(), path: path.into(),
            query: None, headers: HashMap::new(), body: vec![],
        };
        let manifest = |srv: &ProjectServer| {
            let RouteResult::Handled(response) = srv.route(request("/api/shaders/manifest")) else {
                panic!("missing shader manifest");
            };
            assert_eq!(response.status, 200, "{}", String::from_utf8_lossy(&response.body));
            serde_json::from_slice::<serde_json::Value>(&response.body).unwrap()
        };
        let open = || ProjectServer::open(crate::workspace_root(), dir.clone(), true).unwrap();
        let first = manifest(&open());
        let srv = open();
        let next = manifest(&srv);
        assert_eq!(next["compiled"], 0);
        assert_eq!(first["shaders"], next["shaders"]);
        let shaders = next["shaders"].as_array().unwrap();
        assert!(shaders.len() >= falx_shader_build::BUILTIN_SYSTEM_SHADERS.len() + 2);
        for shader in shaders {
            let url = shader["url"].as_str().unwrap();
            assert!(url.ends_with(".fshader"));
            let RouteResult::StaticFile(path) = srv.route(request(url)) else { panic!("{url}") };
            let bytes = fs::read(&path).unwrap();
            assert_eq!(hex_encode(&sha256(&bytes)), shader["hash"]);
            assert!(path.with_added_extension("br").is_file());
            assert!(path.with_added_extension("gz").is_file());
            let lib = falx_runtime::fileloader::shader_v2::ShaderLibraryV2::decode(&bytes).unwrap();
            assert_eq!(lib.shaders.len(), 1);
            assert_eq!(shader["uid"], lib.shaders[0].uid.to_canonical());
        }
        assert!(matches!(srv.route(request("/.falx/cache/shaders/web/../../project.toml")),
                         RouteResult::Handled(r) if r.status >= 400));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(windows)]
    fn native_shader_routes_sign_only_the_compiled_backend() {
        use ring::signature::{ED25519, UnparsedPublicKey};
        let dir = create_temp_project("signed");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), true).unwrap();
        let doc = crate::native_project::capabilities(
            &srv.project_root,
            &srv.state.read().unwrap().revision,
        )
        .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&doc).unwrap();
        let key: Vec<u8> = serde_json::from_value(json["builder"].clone()).unwrap();
        let verifier = UnparsedPublicKey::new(&ED25519, key);
        assert_eq!(srv.api_compile_shaders(Some("target=other")).status, 400);
        for target in ["dx12", "vulkan"] {
            let response = srv.api_compile_shaders(Some(&format!("target={target}")));
            assert_eq!(
                response.status,
                200,
                "{}",
                String::from_utf8_lossy(&response.body)
            );
            let (sig, data) = response.body.split_at(64);
            let manifest = format!(
                "FalxEditor/1/{}/{target}/{}",
                json["project"].as_str().unwrap(),
                hex_encode(&sha256(data))
            );
            verifier.verify(manifest.as_bytes(), sig).unwrap();
            assert!(verifier.verify(b"tampered", sig).is_err());
        }
    }

    #[test]
    fn project_save_cannot_supply_executable_code() {
        let dir = create_temp_project("trusted-gameplay");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let req = serde_json::json!({"writes":{"gameplay/upload.rs":"pub struct Behavior;"}});
        assert_eq!(srv.api_save_files(req.to_string().as_bytes()).status, 403);
        assert!(!dir.join("gameplay/upload.rs").exists());
    }

    #[test]
    fn bootstrap_is_a_summary_and_document_is_scoped() {
        let dir = create_temp_project("document");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let info: serde_json::Value = serde_json::from_slice(&srv.api_bootstrap().body).unwrap();
        for private in ["registry", "files", "file_hashes"] {
            assert!(info.get(private).is_none(), "bootstrap included {private}");
        }
        let uid = info["editor_startup_scene"].as_str().unwrap();
        let res = srv.handle_api(&HttpRequest {
            method: "GET".into(),
            path: "/api/project/document".into(),
            target: String::new(),
            query: Some(format!("uid={uid}&root=1")),
            headers: HashMap::new(),
            body: vec![],
        });
        assert_eq!(res.status, 200);
        let doc: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(doc["project_id"], info["project_id"]);
        assert!(doc["files"]["project.toml"].is_string());
        assert!(doc["files"]["assets/scenes/main.scene.toml"].is_string());
        assert!(
            doc["files"]
                .get("assets/textures/brick_albedo.png.meta")
                .is_none()
        );
        assert!(
            doc["registry"]["path_to_uid"]
                .get("/assets/textures/brick_albedo")
                .is_none()
        );
        assert_eq!(srv.cook_counter.load(Ordering::SeqCst), 0);
        let registry = serde_json::from_value(doc["registry"].clone()).unwrap();
        let files = doc["files"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().as_bytes().to_vec()))
            .collect();
        assert!(
            DirectoryProject::from_bootstrap(registry, files)
                .unwrap()
                .active_scene_toml()
                .is_ok()
        );
    }

    #[test]
    fn scoped_catalog_refresh_and_partial_save_preserve_unread_files() {
        let dir = create_temp_project("refresh");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let info: serde_json::Value = serde_json::from_slice(&srv.api_bootstrap().body).unwrap();
        let uid = info["editor_startup_scene"].as_str().unwrap();
        assert_eq!(
            srv.api_document(Some(&format!("uid={uid}&revision=wrong")))
                .status,
            409
        );
        assert_eq!(srv.api_document(Some("uid=../project.toml")).status, 400);
        let doc: serde_json::Value =
            serde_json::from_slice(&srv.api_document(Some(&format!("uid={uid}&root=1"))).body)
                .unwrap();
        let rows: serde_json::Value =
            serde_json::from_slice(&srv.api_catalog(Some("folder=/assets/textures")).body).unwrap();
        assert_eq!(rows["registry"]["records"].as_object().unwrap().len(), 1);
        assert_eq!(rows["folders"]["/assets/scenes"], 1);
        assert!(rows.get("files").is_none());
        let matches: serde_json::Value =
            serde_json::from_slice(&srv.api_catalog(Some("search=brick&kind=Texture")).body)
                .unwrap();
        assert_eq!(rows["registry"], matches["registry"]);
        let unread = dir.join("assets/materials/ground.material.toml");
        let before = fs::read(&unread).unwrap();
        let request = serde_json::json!({
            "project_id": info["project_id"], "active":uid, "versions":doc["versions"],
            "documents":[uid], "hashes":doc["file_hashes"],
        });
        let refresh = || -> serde_json::Value {
            let resp = srv.api_refresh(request.to_string().as_bytes());
            assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
            serde_json::from_slice(&resp.body).unwrap()
        };
        assert_eq!(refresh()["files"], serde_json::json!({}));
        fs::write(dir.join("cameras.json"), "{\"x\":1}").unwrap();
        let changed = refresh();
        assert_eq!(
            changed["files"],
            serde_json::json!({"cameras.json":"{\"x\":1}"})
        );
        let save = serde_json::json!({
            "project_id":info["project_id"], "base_hashes":changed["file_hashes"],
            "writes":{"cameras.json":"{\"x\":2}"}
        });
        let saved = srv.api_save_files(save.to_string().as_bytes());
        assert_eq!(saved.status, 200);
        let receipt: serde_json::Value = serde_json::from_slice(&saved.body).unwrap();
        assert_eq!(receipt["registry"]["records"], serde_json::json!({}));
        assert_ne!(receipt["file_hashes"], changed["file_hashes"]);
        assert_eq!(srv.api_save_files(save.to_string().as_bytes()).status, 409);
        assert_eq!(fs::read(unread).unwrap(), before);
        assert_eq!(srv.cook_counter.load(Ordering::SeqCst), 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn native_save_compares_all_versions_before_writing() {
        let dir = create_temp_project("conflict");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let before = fs::read(dir.join("project.toml")).unwrap();
        let req = serde_json::json!({
            "project_id":crate::native_project::project_id(&srv.project_root),
            "writes":{"project.toml":"invalid"},
            "base_hashes":{"project.toml":"wrong"}
        });
        assert_eq!(srv.api_save_files(req.to_string().as_bytes()).status, 409);
        assert_eq!(fs::read(dir.join("project.toml")).unwrap(), before);
        let uid = srv.state.read().unwrap().startup_scene();
        let doc: serde_json::Value =
            serde_json::from_slice(&srv.api_document(Some(&format!("uid={uid}&root=1"))).body)
                .unwrap();
        assert_eq!(
            doc["file_hashes"]["project.toml"],
            hex_encode(&sha256(&before))
        );
    }

    #[test]
    fn model_import_is_recoverable_and_inspection_is_lazy() {
        use falx_build::import_gltf::{build_sample_glb, builtin_cube_mesh};
        let dir = create_temp_project("gltf");
        let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
        let mut req = HttpRequest {
            method: "POST".into(),
            target: String::new(),
            path: "/api/assets/import".into(),
            query: Some("filename=prop.glb".into()),
            headers: HashMap::new(),
            body: vec![0],
        };
        let path = dir.join("assets/prop.glb");
        assert_eq!(srv.api_import_asset(&req).status, 400);
        assert!(!path.exists());
        let glb = build_sample_glb(&[("Box", &builtin_cube_mesh(), None)], &[], Some(0));
        req.body = glb.clone();
        let res = srv.api_import_asset(&req);
        assert_eq!(res.status, 200);
        let data: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        let uid = data["uid"].as_str().unwrap();
        let meta = fs::read(dir.join("assets/prop.glb.meta")).unwrap();
        let parsed_meta = AssetMeta::parse("assets/prop.glb.meta", &meta).unwrap();
        let imported: Vec<_> = srv
            .state
            .read()
            .unwrap()
            .registry
            .records
            .values()
            .filter(|r| r.source_file == "assets/prop.glb" && r.kind == ResourceKind::Mesh)
            .map(|r| r.uid)
            .collect();
        assert!(imported.len() >= 2);
        for &id in &imported {
            let model_path = falx_build::mesh_source::model_path(id);
            let model_bytes = fs::read(dir.join(&model_path)).unwrap();
            let model = falx_build::mesh_source::parse_model(&model_path, &model_bytes).unwrap();
            assert_eq!(model.levels[0].geometry, id);
            let response = srv.api_document(Some(&format!("uid={id}")));
            let doc: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert!(doc["files"][&model_path].is_string());
            assert!(doc["files"]["assets/prop.glb"].is_null());
        }
        assert!(
            !parsed_meta
                .model
                .as_ref()
                .and_then(|m| m.info.as_ref())
                .map_or(true, |info| info.animations.is_empty())
        );
        req.body = vec![0];
        assert_eq!(srv.api_import_asset(&req).status, 400);
        assert_eq!(fs::read(&path).unwrap(), glb);
        assert_eq!(fs::read(dir.join("assets/prop.glb.meta")).unwrap(), meta);
        let res = srv.api_inspect_model(uid);
        assert_eq!(res.status, 200);
        let data: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(data["animations"].as_array().unwrap().len(), 1);
        assert_eq!(srv.cook_counter.load(Ordering::SeqCst), 1);
        req.method = "GET".into();
        let png = srv.handle_thumbnail_route(&req, &format!("{uid}.png"));
        assert_eq!(png.status, 200);
        assert!(png.body.starts_with(b"\x89PNG"));
        assert_eq!(
            fs::read(dir.join(format!(".falx/thumbnails/{uid}.png"))).unwrap(),
            png.body
        );
        // Updating a source refreshes its summary without changing the model or shared mesh UID.
        let old_mesh = data["sub_assets"][0]["uid"].clone();
        let logical = AssetUid::parse(uid).unwrap();
        let source = falx_build::mesh_source::model_path(logical);
        let mut authored = srv
            .state
            .read()
            .unwrap()
            .registry
            .model(logical)
            .unwrap()
            .clone();
        authored.slots[0].display_name = "Body".into();
        authored.slots[0].default_material =
            Some(falx_runtime::fileloader::uid::builtin_uids::default_material());
        authored.lod.lod_range = Some(300.);
        fs::write(
            dir.join(&source),
            falx_build::mesh_source::encode_model(&authored).unwrap(),
        )
        .unwrap();
        fs::write(
            &path,
            build_sample_glb(&[("Box", &builtin_cube_mesh(), None)], &[], None),
        )
        .unwrap();
        assert_eq!(srv.api_rescan().status, 200);
        let updated: serde_json::Value =
            serde_json::from_slice(&srv.api_inspect_model(uid).body).unwrap();
        assert_eq!(updated["sub_assets"][0]["uid"], old_mesh);
        let imported =
            falx_build::mesh_source::parse_model(&source, &fs::read(dir.join(&source)).unwrap())
                .unwrap();
        assert_eq!(imported.slots, authored.slots);
        assert_eq!(imported.lod, authored.lod);
        assert_eq!(updated["animations"], serde_json::json!([]));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn served_scene_refreshes_behavior_defaults_without_editing_scene() {
        use falx_build::project::{SceneToml, UiLayoutToml};
        let dir = create_temp_project("bindings");
        let scene = AssetUid::deterministic("served", "map");
        let behavior = AssetUid::deterministic("served", "behavior");
        let hud = AssetUid::deterministic("served", "hud");
        let popup = AssetUid::deterministic("served", "popup");
        fs::create_dir_all(dir.join("gameplay")).unwrap();
        fs::create_dir_all(dir.join("assets/ui")).unwrap();
        fs::create_dir_all(dir.join("assets/scenes")).unwrap();
        for (name, uid) in [("hud", hud), ("popup", popup)] {
            fs::write(
                dir.join(format!("assets/ui/{name}.ui.toml")),
                UiLayoutToml::new(uid, name.into(), None, vec![])
                    .to_toml_bytes()
                    .unwrap(),
            )
            .unwrap();
        }
        fs::write(
            dir.join("assets/scenes/served.scene.toml"),
            SceneToml::new(scene, "Served".into(), vec![])
                .with_controller(behavior, hud)
                .to_toml_bytes()
                .unwrap(),
        )
        .unwrap();
        fs::write(
            dir.join("gameplay/served.rs.meta"),
            format!("uid = \"{behavior}\"\nimporter_version = 1\nkind = \"behavior\"\n"),
        )
        .unwrap();
        for target in [popup, hud] {
            fs::write(
                dir.join("gameplay/served.rs"),
                format!(
                    "// @property window asset = {{\"asset\":\"{target}\"}}\npub struct Behavior;"
                ),
            )
            .unwrap();
            let srv = ProjectServer::open(crate::workspace_root(), dir.clone(), false).unwrap();
            let partial = srv.api_document(Some(&format!("uid={scene}")));
            let query: serde_json::Value = serde_json::from_slice(&partial.body).unwrap();
            assert_eq!(query["files"].as_object().unwrap().len(), 1);
            assert!(query["files"]["assets/scenes/served.scene.toml"].is_string());
            assert_eq!(
                query["behavior_schemas"]["gameplay/served.rs"][0]["name"],
                "window"
            );
            assert!(!String::from_utf8_lossy(&partial.body).contains("pub struct Behavior"));
            let play: serde_json::Value =
                serde_json::from_slice(&srv.api_play_index().body).unwrap();
            assert_eq!(play["ui_layouts"]["/assets/ui/popup"], popup.to_canonical());
            assert_eq!(
                play["scenes"]["/assets/scenes/served"],
                scene.to_canonical()
            );
            assert!(play.get("files").is_none());
            assert!(
                srv.try_fresh_cache_file_path(CookPlatform::Web, scene)
                    .is_none()
            );
            let data = srv.get_or_cook_fcook(CookPlatform::Web, scene).unwrap();
            let doc = CookedAsset::decode(ResourceKind::Scene, &data.bytes).unwrap();
            assert_eq!(doc.dependencies().contains(&popup), target == popup);
            assert!(
                srv.try_fresh_cache_file_path(CookPlatform::Web, scene)
                    .is_some()
            );
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn lazy_cook_singleflight_cache_hit_blocks_raw_assets_and_respects_readonly() {
        let proj_dir = create_temp_project("singleflight");
        let static_dir = proj_dir.join("_static");
        fs::create_dir_all(&static_dir).unwrap();
        fs::write(static_dir.join("index.html"), b"editor").unwrap();

        let ws_root = crate::workspace_root();
        let srv = Arc::new(ProjectServer::open(ws_root.clone(), proj_dir.clone(), false).unwrap());
        // Startup auto-generated `.meta` with empty `platforms` and `.falx/registry.json`, no `manifest.json`.
        assert!(
            proj_dir
                .join("assets/textures/brick_albedo.png.meta")
                .is_file()
        );
        assert!(proj_dir.join(".falx/registry.json").is_file());
        assert!(!proj_dir.join(".falx/manifest.json").exists());
        let meta_txt =
            fs::read_to_string(proj_dir.join("assets/textures/brick_albedo.png.meta")).unwrap();
        assert!(!meta_txt.contains("[texture.platforms"));

        let tex_uid = srv
            .state
            .read()
            .unwrap()
            .registry
            .resolve_path("/assets/textures/brick_albedo")
            .unwrap();

        let http = StaticServer::bind_addr("127.0.0.1", 0, &static_dir).unwrap();
        let addr = http.address();
        let shutdown = http.shutdown_handle();
        let srv_bg = Arc::clone(&srv);
        let worker = thread::spawn(move || http.run_router(move |req| srv_bg.route(req)));

        // Raw PNG source must be forbidden (403).
        let (raw_hdr, _) = http_req(
            addr,
            "GET /assets/textures/brick_albedo.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(raw_hdr.starts_with("HTTP/1.1 403"), "raw_hdr={raw_hdr}");

        // Bootstrap returns lightweight docs only (zero PNG bytes).
        let (boot_hdr, boot_body) = http_req(
            addr,
            "GET /api/project/bootstrap HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n",
        );
        assert!(boot_hdr.starts_with("HTTP/1.1 200"));
        let boot_json: serde_json::Value = serde_json::from_slice(&boot_body).unwrap();
        assert!(boot_json.get("files").is_none());
        let document = srv.api_document(Some(&format!("uid={tex_uid}")));
        let doc: serde_json::Value = serde_json::from_slice(&document.body).unwrap();
        assert!(
            doc["files"]
                .get("assets/textures/brick_albedo.png")
                .is_none()
        );
        assert!(doc["files"]["assets/textures/brick_albedo.png.meta"].is_string());

        // Fire 6 concurrent requests for the same uncached UID -> singleflight cooks EXACTLY ONCE.
        let mut handles = Vec::new();
        for _ in 0..6 {
            let path = format!("/.falx/cache/web/{tex_uid}.fcook");
            handles.push(thread::spawn(move || {
                http_req(
                    addr,
                    &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
                )
            }));
        }
        for h in handles {
            let (hdr, body) = h.join().unwrap();
            assert!(hdr.starts_with("HTTP/1.1 200"), "hdr={hdr}");
            match CookedAsset::decode_auto(&body).unwrap() {
                CookedAsset::Texture(t) => {
                    assert_eq!(t.format, CookedPixelFormat::Bc3RgbaUnormSrgb)
                }
                other => panic!("expected texture, got {other:?}"),
            }
        }
        assert_eq!(
            srv.cook_counter.load(Ordering::SeqCst),
            1,
            "singleflight must cook once"
        );
        assert!(
            proj_dir
                .join(format!(".falx/cache/web/{tex_uid}.fcook"))
                .is_file()
        );

        // Subsequent request hits disk cache without re-cooking.
        let (hdr2, _) = http_req(
            addr,
            &format!("GET /.falx/cache/web/{tex_uid}.fcook HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(hdr2.starts_with("HTTP/1.1 200"));
        assert_eq!(srv.cook_counter.load(Ordering::SeqCst), 1);

        // Backend thumbnail endpoint returns PNG and caches to `.falx/thumbnails/<uid>.png`.
        let (th_hdr, th_body) = http_req(
            addr,
            &format!("GET /.falx/thumbnails/{tex_uid}.png HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(th_hdr.starts_with("HTTP/1.1 200"));
        assert!(th_body.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert!(
            proj_dir
                .join(format!(".falx/thumbnails/{tex_uid}.png"))
                .is_file()
        );

        // Texture inspect reports `is_override: false` and default BC7.
        let (insp_hdr, insp_body) = http_req(
            addr,
            &format!(
                "GET /api/textures/{tex_uid}/inspect?platform=web&mip=0 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
            ),
        );
        assert!(insp_hdr.starts_with("HTTP/1.1 200"));
        let insp_json: serde_json::Value = serde_json::from_slice(&insp_body).unwrap();
        assert_eq!(insp_json["is_override"], false);
        assert_eq!(insp_json["effective_format"], "bc3_rgba_unorm_srgb");

        shutdown.stop();
        worker.join().unwrap().unwrap();

        // Verify `--read-only` rejects PUT /api/project/files with 403.
        let ro_srv = Arc::new(ProjectServer::open(ws_root, proj_dir.clone(), true).unwrap());
        let http_ro = StaticServer::bind_addr("127.0.0.1", 0, &static_dir).unwrap();
        let ro_addr = http_ro.address();
        let ro_stop = http_ro.shutdown_handle();
        let ro_bg = Arc::clone(&ro_srv);
        let ro_worker = thread::spawn(move || http_ro.run_router(move |req| ro_bg.route(req)));
        let body = r#"{"writes":{"project.toml":"x"}}"#;
        let (ro_hdr, _) = http_req(
            ro_addr,
            &format!(
                "PUT /api/project/files HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert!(ro_hdr.starts_with("HTTP/1.1 403"), "ro_hdr={ro_hdr}");
        ro_stop.stop();
        ro_worker.join().unwrap().unwrap();

        let _ = fs::remove_dir_all(&proj_dir);
    }

    #[test]
    fn single_shader_hot_reload_error_diagnostics_watch_cascade_ghost_cleanup_and_srgb_fix() {
        use falx_build::material_v2::{MATERIAL_TOML_SCHEMA_V2, MaterialTomlV2};
        use falx_runtime::fileloader::{
            material_v2::{MaterialRenderStateOverrides, ParamValue},
            shader_v2::ShaderLibraryV2,
        };

        let proj_dir = create_temp_project("shader-hot-reload");
        let shader_uid = AssetUid::deterministic("falx.shader", "/assets/shaders/test_custom");
        fs::create_dir_all(proj_dir.join("assets/shaders")).unwrap();
        fs::write(
            proj_dir.join("assets/shaders/test_custom.shader.toml"),
            format!(
                "uid = \"{}\"\nname = \"TestCustom\"\nsource = \"test_custom.wesl\"\n",
                shader_uid.to_canonical()
            ),
        )
        .unwrap();
        let good_wesl = r#"
import falx::surface::{FragmentIn, SurfaceData, default_surface};

@shader(shading_model(default_lit), blend(opaque), cull(back), depth_write(true))
@material_params
struct MaterialParams {
    /// 基础色 | group: 表面 | order: 10
    @default(vec4(0.8, 0.5, 0.2, 1.0))
    @color
    base_color: vec4<f32>,
};

fn eval_surface(in_f: FragmentIn, mat: MaterialParams) -> SurfaceData {
    var s = default_surface(in_f);
    s.base_color = mat.base_color.rgb;
    s.alpha = mat.base_color.a;
    return s;
}
"#;
        fs::write(proj_dir.join("assets/shaders/test_custom.wesl"), good_wesl).unwrap();

        let master_uid = AssetUid::deterministic("falx.test", "/assets/materials/m_master");
        let child_uid = AssetUid::deterministic("falx.test", "/assets/materials/m_child");
        let tex_uid_probe = {
            let tmp_store = DiskWorkspaceStore::new(&proj_dir).unwrap();
            let (tmp_reg, _) = falx_build::registry::scan_store(&tmp_store).unwrap();
            tmp_reg.resolve_path("/assets/textures/brick_albedo").unwrap()
        };
        let master = MaterialTomlV2 {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid: master_uid,
            shader: Some(shader_uid),
            parent: None,
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::from([(
                "base_color".into(),
                ParamValue::Vec4([0.2, 0.4, 0.6, 1.0]),
            )]),
            textures: BTreeMap::from([("ghost_unused".into(), Some(tex_uid_probe))]),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        let child = MaterialTomlV2 {
            schema_version: MATERIAL_TOML_SCHEMA_V2,
            uid: child_uid,
            shader: None,
            parent: Some(master_uid),
            lock_static_switches: false,
            render_state: MaterialRenderStateOverrides::default(),
            params: BTreeMap::new(),
            textures: BTreeMap::new(),
            samplers: BTreeMap::new(),
            keywords: BTreeMap::new(),
        };
        fs::write(
            proj_dir.join("assets/materials/m_master.material.toml"),
            master.to_toml_bytes().unwrap(),
        )
        .unwrap();
        fs::write(
            proj_dir.join("assets/materials/m_child.material.toml"),
            child.to_toml_bytes().unwrap(),
        )
        .unwrap();

        let srv = ProjectServer::open(crate::workspace_root(), proj_dir.clone(), false).unwrap();

        // 1. Single-shader compile returns valid 1-shader FLXSHD02 with UI schema.
        let one_res = srv.api_compile_single_shader(Some(&format!(
            "uid={}&target=web",
            shader_uid.to_canonical()
        )));
        assert_eq!(one_res.status, 200, "{}", String::from_utf8_lossy(&one_res.body));
        let patch = ShaderLibraryV2::decode(&one_res.body).unwrap();
        assert_eq!(patch.shaders.len(), 1);
        assert_eq!(patch.shaders[0].uid, shader_uid);
        assert!(patch.ui_schemas.as_ref().is_some_and(|u| u.len() == 1));
        let query = format!("uid={}", shader_uid.to_canonical());
        let base = srv.api_shader_manifest(Some("base=1"));
        assert_eq!(base.status, 200);
        let inventory: serde_json::Value = serde_json::from_slice(&base.body).unwrap();
        let custom = shader_uid.to_canonical();
        assert!(!inventory["shaders"].as_array().unwrap().iter().any(|s| s["uid"] == custom));
        let selected = srv.api_shader_manifest(Some(&format!("base=1&include={custom}")));
        let inventory: serde_json::Value = serde_json::from_slice(&selected.body).unwrap();
        assert!(inventory["shaders"].as_array().unwrap().iter().any(|s| s["uid"] == custom));
        let one_web = srv.api_shader_manifest(Some(&query));
        assert_eq!(one_web.status, 200);
        let one_web: serde_json::Value = serde_json::from_slice(&one_web.body).unwrap();
        assert_eq!(one_web["compiled"], 0);
        assert_eq!(one_web["shaders"].as_array().unwrap().len(), 1);
        assert_eq!(one_web["shaders"][0]["hash"], hex_encode(&sha256(&one_res.body)));

        // 2. Shader inspect endpoint returns reflection + UI schema + audit.
        let insp_res = srv.api_inspect_shader(&shader_uid.to_canonical(), Some("target=web"));
        assert_eq!(insp_res.status, 200);
        let insp_json: serde_json::Value = serde_json::from_slice(&insp_res.body).unwrap();
        assert_eq!(insp_json["ok"], true);
        assert_eq!(insp_json["name"], "TestCustom");
        assert!(insp_json["ui_schema"]["params"].as_array().unwrap().len() == 1);
        assert!(insp_json["audit"]["total_variants"].as_u64().unwrap() >= 1);

        // 3. Watch endpoint exposes engine_fingerprint and changes fingerprint when `.wesl` is edited; broken `.wesl` returns 422 structured diagnostic.
        let w1: serde_json::Value =
            serde_json::from_slice(&srv.api_watch_shaders(None).body).unwrap();
        let fp1 = w1["fingerprint"].as_str().unwrap().to_owned();
        let engine_fp1 = w1["engine_fingerprint"].as_str().unwrap().to_owned();
        assert!(!engine_fp1.is_empty(), "watch must emit non-empty engine_fingerprint");

        // 3b. On-demand single-variant compile accepts transient unsaved `variants` JSON override.
        let extra_var_res = srv.api_compile_single_shader(Some(&format!(
            "uid={}&target=web&variants=%7B%22USE_ALPHA_MASK%22%3Atrue%7D",
            shader_uid.to_canonical()
        )));
        assert_eq!(
            extra_var_res.status,
            200,
            "{}",
            String::from_utf8_lossy(&extra_var_res.body)
        );
        let extra_patch = ShaderLibraryV2::decode(&extra_var_res.body).unwrap();
        assert!(
            extra_patch.shaders[0].variants.iter().any(|v| {
                v.pass == "forward"
                    && v.values.get("USE_ALPHA_MASK")
                        == Some(&falx_runtime::fileloader::shader::VariantValue::Bool(true))
            }),
            "on-demand variants param must compile requested unsaved keyword combination"
        );
        let broken_wesl = good_wesl.replace("mat.base_color.rgb", "mat.nonexistent_field.rgb");
        fs::write(
            proj_dir.join("assets/shaders/test_custom.wesl"),
            broken_wesl,
        )
        .unwrap();
        let w2: serde_json::Value =
            serde_json::from_slice(&srv.api_watch_shaders(None).body).unwrap();
        assert_ne!(fp1, w2["fingerprint"].as_str().unwrap());
        // The broken surface is unrelated to opening a different scene.
        assert_eq!(srv.api_shader_manifest(Some("base=1")).status, 200);
        let failed = srv.api_shader_manifest(Some(&query));
        assert_eq!(failed.status, 422);
        let failed: serde_json::Value = serde_json::from_slice(&failed.body).unwrap();
        assert!(failed["diagnostic"]["line"].is_number());

        let err_res = srv.api_compile_single_shader(Some(&format!(
            "uid={}&target=web",
            shader_uid.to_canonical()
        )));
        assert_eq!(err_res.status, 422, "expected 422 diagnostic on broken WESL");
        let err_json: serde_json::Value = serde_json::from_slice(&err_res.body).unwrap();
        assert_eq!(err_json["ok"], false);
        assert_eq!(err_json["fallback"], "default_material");
        assert!(err_json["diagnostic"]["line"].as_u64().unwrap() >= 1);
        assert!(!err_json["diagnostic"]["message"].as_str().unwrap().is_empty());

        // Restore valid `.wesl`.
        fs::write(proj_dir.join("assets/shaders/test_custom.wesl"), good_wesl).unwrap();

        // 4. Editing master material via PUT /api/project/files cascades child_uid into invalidated_uids.
        let mut master2 = master.clone();
        master2
            .params
            .insert("base_color".into(), ParamValue::Vec4([0.9, 0.1, 0.1, 1.0]));
        let master_path = "assets/materials/m_master.material.toml";
        let save_body = serde_json::json!({
            "project_id":crate::native_project::project_id(&srv.project_root),
            "base_hashes":{(master_path):hex_encode(&sha256(&srv.store.read_file(master_path).unwrap()))},
            "writes": {
                "assets/materials/m_master.material.toml": String::from_utf8(master2.to_toml_bytes().unwrap()).unwrap(),
            },
            "deletes": [],
        });
        let save_res = srv.api_save_files(&serde_json::to_vec(&save_body).unwrap());
        assert_eq!(save_res.status, 200, "{}", String::from_utf8_lossy(&save_res.body));
        let save_json: serde_json::Value = serde_json::from_slice(&save_res.body).unwrap();
        let inv: Vec<&str> = save_json["invalidated_uids"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(inv.contains(&master_uid.to_canonical().as_str()));
        assert!(
            inv.contains(&child_uid.to_canonical().as_str()),
            "parent edit must invalidate child material UID: {inv:?}"
        );

        // 5. Ghost texture cleanup endpoint removes inactive `ghost_unused`.
        let clean_res = srv.api_clean_ghost_textures(
            &master_uid.to_canonical(),
            br#"{"active_slots":[]}"#,
        );
        assert_eq!(clean_res.status, 200);
        let clean_json: serde_json::Value = serde_json::from_slice(&clean_res.body).unwrap();
        assert_eq!(clean_json["removed"], serde_json::json!(["ghost_unused"]));

        // 6. 1-click sRGB fix endpoint flips texture meta from Color -> Masks.
        let fix_res = srv.api_fix_texture_srgb(
            &tex_uid_probe.to_canonical(),
            br#"{"expect_srgb":false}"#,
        );
        assert_eq!(fix_res.status, 200);
        let fix_json: serde_json::Value = serde_json::from_slice(&fix_res.body).unwrap();
        assert_eq!(fix_json["ok"], true);
        let meta_txt = fs::read_to_string(proj_dir.join("assets/textures/brick_albedo.png.meta")).unwrap();
        assert!(meta_txt.contains("masks"), "meta={meta_txt}");

        let _ = fs::remove_dir_all(&proj_dir);
    }
}
