//! Transport-independent editor Map client. Workers only perform the returned
//! HTTP operations. A ticket belongs to one run and one immutable object.
use super::{
    editor_changes::{MapRequest, Publication, SaveReply},
    *,
};
use falx_runtime::{
    application::{Application, AssetCommand, WorldCommand},
    fileloader::world_format::cell_codec::{DecodedCell, MapEntry, Purpose},
    foundation::WorldId,
    gameplay::{PlayConfig, WORLD_PLAY},
    scene::{StreamingSource, streaming::install_cell_models},
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
};

const MAIN: WorldId = WorldId(1);
static SERIAL: AtomicU32 = AtomicU32::new(1);

#[derive(Serialize)]
pub struct Fetch {
    pub ticket: u32,
    pub method: &'static str,
    pub path: String,
    pub body: Value,
}
#[derive(Deserialize)]
struct Receipt {
    entry_hash: String,
    version: String,
    entry: AssetUid,
}
struct Directory {
    entry_hash: String,
    version: String,
    entry: Arc<MapEntry>,
}
enum Read {
    Cook,
    Publication(SaveReply),
    Entry(String, String),
    Persistent(Directory),
    Cell(AssetUid),
}
struct Pending {
    map: AssetUid,
    read: Read,
}
pub struct MapSession {
    base: MapRequest,
    config: Option<PlayConfig>,
    closed: bool,
    queue: VecDeque<Fetch>,
    pending: BTreeMap<u32, Pending>,
    directories: BTreeMap<AssetUid, Directory>,
    // Play uses private cache keys to avoid replacing an edit Cell of the
    // same UID. The wire address and stable entity path never use those keys.
    manifests: BTreeMap<AssetUid, (AssetUid, Option<AssetUid>)>,
    cells: BTreeMap<AssetUid, (AssetUid, AssetUid)>,
    installed: BTreeSet<AssetUid>,
    generation: u32,
    publication: Option<SaveReply>,
    previous_pie: Option<bool>,
    commit: CellCommit,
    instance: Option<falx_runtime::ecs::WorldInstanceId>,
}
fn verified_entry(bytes: &[u8], hash: &str) -> Result<Arc<MapEntry>> {
    use falx_runtime::fileloader::{
        cooked::decompress_fcook_if_zstd, world_format::cell_codec::digest,
    };
    let raw = decompress_fcook_if_zstd(bytes)?;
    ensure(digest(&raw) == hash, "wrong Map entry version")?;
    Ok(Arc::new(MapEntry::decode(&raw)?))
}
fn error(e: impl ToString) -> Error {
    Error(e.to_string())
}
impl MapSession {
    pub fn new(base: MapRequest, config: Option<PlayConfig>) -> Result<Self> {
        ensure(
            match &config {
                Some(c) => base.purpose == Purpose::Play && c.world_id == WORLD_PLAY,
                None => base.purpose == Purpose::Edit && base.patches.is_empty(),
            },
            "invalid Map destination",
        )?;
        let root = base.map;
        let mut run = Self {
            base,
            config,
            closed: false,
            queue: VecDeque::new(),
            pending: BTreeMap::new(),
            directories: BTreeMap::new(),
            manifests: BTreeMap::new(),
            cells: BTreeMap::new(),
            installed: BTreeSet::new(),
            publication: None,
            previous_pie: None,
            commit: install_compatible,
            instance: None,
            generation: SERIAL.fetch_add(1, Ordering::Relaxed),
        };
        run.require_map(root)?;
        Ok(run)
    }
    pub fn base(&self) -> &MapRequest {
        &self.base
    }
    pub fn version(&self, map: AssetUid) -> Option<&str> {
        self.directories.get(&map).map(|d| d.version.as_str())
    }
    pub fn entry(&self, map: AssetUid) -> Option<&MapEntry> {
        self.directories.get(&map).map(|d| d.entry.as_ref())
    }
    // A switch to an already resident map may finish inside the game frame
    // without a transport callback. Only adopt a World using this run's alias.
    pub fn sync_play_world(&mut self, app: &Application) {
        if self.config.is_none() || self.closed || self.instance.is_none() {
            return;
        }
        let Some(w) = app.worlds.get(&WORLD_PLAY) else {
            return;
        };
        if self.instance == Some(w.instance_id) {
            return;
        }
        let map = w.root_scene_uid();
        if self.directories.contains_key(&map)
            && app
                .play_session()
                .is_some_and(|s| s.active_scene_uid == Some(map))
            && self
                .manifests
                .get(&map)
                .is_some_and(|(alias, _)| app.assets.manifest_for_scene(map) == Some(*alias))
        {
            self.instance = Some(w.instance_id);
            self.pending.clear();
            self.queue.clear();
        }
    }
    pub fn pending(&self, ticket: u32) -> bool {
        self.pending.contains_key(&ticket)
    }
    pub fn set_cell_commit(&mut self, commit: CellCommit) {
        self.commit = commit;
    }
    pub fn publication(&mut self, reply: &SaveReply, p: &Publication) -> Result<()> {
        ensure(
            self.config.is_none()
                && reply.map == self.base.map
                && reply.project_id == self.base.project_id
                && p.entry == falx_build::partition::world_manifest_uid_for_scene(reply.map)
                && p.version.len() == 64
                && p.version.bytes().all(|b| b.is_ascii_hexdigit())
                && !self
                    .pending
                    .values()
                    .any(|r| matches!(r.read, Read::Publication(_))),
            "invalid or pending publication",
        )?;
        self.enqueue(
            reply.map,
            Read::Publication(reply.clone()),
            format!("/api/project/map/{}/{}", p.version, p.entry),
            Value::Null,
        );
        Ok(())
    }
    pub fn take_publication(&mut self) -> Option<SaveReply> {
        self.publication.take()
    }
    pub fn next_fetch(&mut self) -> Option<Fetch> {
        self.queue.pop_front()
    }
    fn enqueue(&mut self, map: AssetUid, read: Read, path: String, body: Value) {
        let ticket = SERIAL.fetch_add(1, Ordering::Relaxed);
        let method = if matches!(read, Read::Cook) {
            "POST"
        } else {
            "GET"
        };
        self.queue.push_back(Fetch {
            ticket,
            method,
            path,
            body,
        });
        self.pending.insert(ticket, Pending { map, read });
    }
    pub fn require_map(&mut self, map: AssetUid) -> Result<()> {
        ensure(!self.closed && !map.is_nil(), "inactive Map session")?;
        if self.directories.contains_key(&map)
            || self
                .pending
                .values()
                .any(|p| p.map == map && !matches!(p.read, Read::Cell(_)))
        {
            return Ok(());
        }
        let body = if map == self.base.map {
            serde_json::to_value(&self.base).map_err(error)?
        } else {
            json!({"map":map,"project_id":self.base.project_id,"revision":self.base.revision,"platform":self.base.platform,"purpose":self.base.purpose})
        };
        self.enqueue(map, Read::Cook, "/api/project/map".into(), body);
        Ok(())
    }
    pub fn demand(&mut self, uid: AssetUid, kind: ResourceKind) -> Result<bool> {
        if self.closed {
            return Ok(false);
        }
        match kind {
            ResourceKind::Scene => {
                self.require_map(uid)?;
                Ok(true)
            }
            ResourceKind::WorldManifest => {
                let Some((&map, _)) = self.manifests.iter().find(|(_, v)| v.0 == uid) else {
                    return Ok(false);
                };
                if let Some(dir) = self.directories.get(&map) {
                    if !self
                        .pending
                        .values()
                        .any(|p| p.map == map && !matches!(p.read, Read::Cell(_)))
                    {
                        let version = dir.version.clone();
                        let wire = falx_build::partition::world_manifest_uid_for_scene(map);
                        self.enqueue(
                            map,
                            Read::Entry(version.clone(), dir.entry_hash.clone()),
                            format!("/api/project/map/{version}/{wire}"),
                            Value::Null,
                        );
                    }
                } else {
                    self.require_map(map)?;
                }
                Ok(true)
            }
            ResourceKind::Section => {
                let Some(&(map, wire)) = self.cells.get(&uid) else {
                    return Ok(false);
                };
                if !self
                    .pending
                    .values()
                    .any(|p| matches!(p.read,Read::Cell(id) if id==uid))
                {
                    let version = &self.directories[&map].version;
                    self.enqueue(
                        map,
                        Read::Cell(uid),
                        format!("/api/project/map/{version}/{wire}"),
                        Value::Null,
                    );
                }
                Ok(true)
            }
            _ => Ok(false),
        }
    }
    fn alias(&self, uid: AssetUid) -> AssetUid {
        if self.config.is_none() {
            uid
        } else {
            AssetUid::deterministic("editor.play", &format!("{}/{uid}", self.generation))
        }
    }
    fn register(&mut self, app: &mut Application, map: AssetUid) -> AssetUid {
        let alias = self.alias(falx_build::partition::world_manifest_uid_for_scene(map));
        self.manifests.entry(map).or_insert_with(|| {
            let old = app.assets.manifest_for_scene(map);
            app.dispatch(AssetCommand::Manifest(map, Some(alias)));
            (alias, old)
        });
        alias
    }
    pub fn failed(&mut self, ticket: u32) -> Result<AssetUid> {
        let p = self
            .pending
            .remove(&ticket)
            .ok_or_else(|| error("late Map response"))?;
        Ok(match p.read {
            Read::Cell(uid) => uid,
            _ => self.manifests.get(&p.map).map_or(p.map, |v| v.0),
        })
    }
    pub fn accept(
        &mut self,
        app: &mut Application,
        ticket: u32,
        bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<()> {
        let Pending { map, read } = self
            .pending
            .remove(&ticket)
            .ok_or_else(|| error("late Map response"))?;
        let id = if self.config.is_some() {
            WORLD_PLAY
        } else {
            MAIN
        };
        ensure(
            self.instance.is_none_or(|expected| {
                app.worlds
                    .get(&id)
                    .is_some_and(|w| w.instance_id == expected)
            }),
            "stale World response",
        )?;
        match read {
            Read::Publication(reply) => {
                let p = reply
                    .published
                    .as_ref()
                    .ok_or_else(|| error("missing publication"))?;
                let entry = verified_entry(bytes, &p.entry_hash)?;
                ensure(
                    entry.manifest.world_uid == map
                        && entry.purpose == Purpose::Edit
                        && entry.platform == self.base.platform.as_str()
                        && p.cells.values().flatten().all(|uid| {
                            entry.hashes.contains_key(uid) && *uid != entry.hierarchy_uid
                        }),
                    "wrong published Map",
                )?;
                self.pending.retain(|_, r| r.map != map);
                self.queue.retain(|r| self.pending.contains_key(&r.ticket));
                self.cells.retain(|_, (owner, _)| *owner != map);
                let persistent = entry.manifest.persistent_section;
                self.cells.insert(persistent, (map, persistent));
                for desc in &entry.manifest.sections {
                    self.cells.insert(desc.section_uid, (map, desc.section_uid));
                }
                self.directories.insert(
                    map,
                    Directory {
                        entry_hash: p.entry_hash.clone(),
                        version: p.version.clone(),
                        entry,
                    },
                );
                self.base.revision.clone_from(&reply.revision);
                self.publication = Some(reply);
            }
            Read::Cook => {
                let Receipt {
                    version,
                    entry,
                    entry_hash,
                } = serde_json::from_slice(bytes).map_err(error)?;
                ensure(
                    version.len() == 64
                        && version.bytes().all(|b| b.is_ascii_hexdigit())
                        && entry == falx_build::partition::world_manifest_uid_for_scene(map),
                    "invalid Map receipt",
                )?;
                let path = format!("/api/project/map/{version}/{entry}");
                self.enqueue(map, Read::Entry(version, entry_hash), path, Value::Null);
            }
            Read::Entry(version, entry_hash) => {
                let entry = verified_entry(bytes, &entry_hash)?;
                ensure(
                    entry.purpose == self.base.purpose
                        && entry.platform == self.base.platform.as_str()
                        && entry.manifest.world_uid == map,
                    "mismatched Map entry",
                )?;
                let path = format!(
                    "/api/project/map/{version}/{}",
                    entry.manifest.persistent_section
                );
                self.enqueue(
                    map,
                    Read::Persistent(Directory {
                        version,
                        entry,
                        entry_hash,
                    }),
                    path,
                    Value::Null,
                );
            }
            Read::Persistent(dir) => {
                let cell = dir
                    .entry
                    .decode_cell(dir.entry.manifest.persistent_section, bytes)?;
                let mut manifest = dir.entry.manifest.clone();
                manifest.persistent_section = self.alias(manifest.persistent_section);
                for desc in &mut manifest.sections {
                    desc.section_uid = self.alias(desc.section_uid);
                }
                if map == self.base.map && self.directories.is_empty() {
                    if self.config.is_some() {
                        self.previous_pie = Some(app.window_state().is_pie_embedded);
                    }
                    app.dispatch(MountRoot {
                        cell,
                        manifest,
                        config: self.config.clone(),
                        width,
                        height,
                        platform: self.base.platform,
                    })?;
                    self.register(app, map);
                    if let Some(config) = &self.config {
                        for uid in config.scenes.values().copied().collect::<BTreeSet<_>>() {
                            self.register(app, uid);
                        }
                    }
                } else {
                    let entry = self.register(app, map);
                    // Existing AssetStore adapter for scene switches and placed Levels.
                    // D takes ownership of the full decoded file at this boundary.
                    self.install(app, manifest.persistent_section, cell)?;
                    app.install_streamed_asset(entry, CookedAsset::WorldManifest(manifest));
                    if self.config.is_some() && app.complete_pending_scene_switch()? {
                        self.pending.clear();
                        self.queue.clear();
                    }
                }
                let persistent = dir.entry.manifest.persistent_section;
                self.cells.insert(self.alias(persistent), (map, persistent));
                for desc in &dir.entry.manifest.sections {
                    self.cells
                        .insert(self.alias(desc.section_uid), (map, desc.section_uid));
                }
                self.instance = app.worlds.get(&id).map(|w| w.instance_id);
                self.directories.insert(map, dir);
            }
            Read::Cell(uid) => {
                let (_, wire) = self.cells[&uid];
                let decoded = self.directories[&map].entry.decode_cell(wire, bytes)?;
                self.install(app, uid, decoded)?;
            }
        }
        Ok(())
    }
    fn install(&mut self, app: &mut Application, uid: AssetUid, file: DecodedCell) -> Result<()> {
        let world = if self.config.is_some() {
            WORLD_PLAY
        } else {
            MAIN
        };
        (self.commit)(app, world, uid, file)?;
        self.installed.insert(uid);
        Ok(())
    }
    pub fn stop(&mut self, app: &mut Application) {
        if self.closed {
            return;
        }
        self.sync_play_world(app);
        self.closed = true;
        self.pending.clear();
        self.queue.clear();
        if self.config.is_some()
            && self.instance.is_some_and(|expected| {
                app.worlds
                    .get(&WORLD_PLAY)
                    .is_some_and(|w| w.instance_id == expected)
            })
        {
            app.stop_play_session(Some(MAIN));
        }
        for (map, (uid, old)) in std::mem::take(&mut self.manifests) {
            if app.assets.manifest_for_scene(map) == Some(uid) {
                app.dispatch(AssetCommand::Manifest(map, old));
            }
            if self.directories.contains_key(&map) {
                app.dispatch(AssetCommand::Remove(uid, ResourceKind::WorldManifest));
            }
        }
        for uid in std::mem::take(&mut self.installed) {
            app.dispatch(AssetCommand::Remove(uid, ResourceKind::Section));
        }
        if let Some(pie) = self.previous_pie.take() {
            app.set_pie_embedded(pie);
        }
        self.directories.clear();
        self.cells.clear();
    }
}

/// The structural owner receives the validated file, including all local
/// tables. Cache key may be private to Play. file.uid remains the wire UID.
pub type CellCommit = fn(&mut Application, WorldId, AssetUid, DecodedCell) -> Result<()>;
fn install_compatible(
    app: &mut Application,
    _: WorldId,
    uid: AssetUid,
    file: DecodedCell,
) -> Result<()> {
    app.install_streamed_asset(uid, CookedAsset::Section(file.cell));
    Ok(())
}

struct MountRoot {
    manifest: falx_runtime::fileloader::world_format::WorldManifest,
    cell: DecodedCell,
    config: Option<PlayConfig>,
    platform: CookPlatform,
    width: u32,
    height: u32,
}
impl WorldCommand for MountRoot {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Result<()> {
        let Self {
            manifest,
            cell,
            config,
            platform,
            width,
            height,
        } = self;
        let mut base = cell.cell.clone();
        for (row, local) in base.entities.iter_mut().zip(&cell.instances) {
            if local.model.is_some() {
                row.components
                    .remove(falx_runtime::scene::MeshRenderer::KEY);
                row.components.remove(falx_runtime::scene::Lod::KEY);
            }
        }
        let id = if let Some(config) = config {
            app.set_pie_embedded(true);
            app.start_play_session_world_manifest(
                config,
                Some(cell.owner),
                manifest,
                &base,
                width,
                height,
            )?;
            WORLD_PLAY
        } else {
            app.load_world_manifest_in_slot(MAIN, manifest, &base, width, height)?;
            app.set_active_world(MAIN)?;
            MAIN
        };
        let w = app.worlds.get_mut(&id).unwrap();
        let rows = base
            .entities
            .iter()
            .map(|r| w.source_id_to_entity.get(&r.id).copied())
            .collect::<Vec<_>>();
        if let Err(e) = install_cell_models(&mut w.ecs, platform.as_str(), &cell, &rows) {
            if id == WORLD_PLAY {
                app.stop_play_session(Some(MAIN));
            }
            return Err(e);
        }
        if id == MAIN
            && let Some(view) = w.views.first()
        {
            w.ecs
                .entity_mut(view.main_camera)
                .insert(StreamingSource::default());
        }
        Ok(())
    }
}
