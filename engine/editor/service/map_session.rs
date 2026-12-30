//! Transport-independent editor Map client. Workers only perform the returned
//! HTTP operations. A ticket belongs to one run and one immutable object.
use super::{
    editor_changes::{MapRequest, Publication, SaveReply},
    *,
};
use falx_runtime::{
    application::{Application, AssetCommand, WorldCommand},
    fileloader::{
        mount::{ColumnCell, ColumnMap},
        world_format::cell_codec::{MapEntry, Purpose},
    },
    foundation::WorldId,
    gameplay::{PlayConfig, WORLD_PLAY},
    scene::StreamingSource,
};
use serde::Deserialize;
use std::{
    collections::BTreeSet,
    sync::atomic::{AtomicU32, Ordering},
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
    next_id: u32,
    next_order: u32,
    entry_hash: String,
    version: String,
    entry: AssetUid,
}
struct Directory {
    runtime: ColumnMap,
    entry_hash: String,
    version: String,
    entry: ColumnMap,
}
struct PublishedFiles {
    reply: SaveReply,
    entry: ColumnMap,
    required: Vec<AssetUid>,
    received: BTreeMap<AssetUid, ColumnCell>,
}
enum Read {
    Replacement(Box<PublishedFiles>, AssetUid),
    Cook,
    Publication(SaveReply),
    Entry(Receipt),
    Persistent(Directory, u32, u32),
    Cell(AssetUid),
}
struct Pending {
    map: AssetUid,
    read: Read,
}
pub struct MapSession {
    next_id: u32,
    next_order: u32,
    base: MapRequest,
    config: Option<PlayConfig>,
    volumes: volume::Pending,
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
    instance: Option<falx_runtime::ecs::WorldInstanceId>,
}
fn verified_entry(uid: AssetUid, bytes: &[u8], hash: &str) -> Result<ColumnMap> {
    use falx_runtime::fileloader::{
        cooked::decompress_fcook_if_zstd, world_format::cell_codec::digest,
    };
    let raw = decompress_fcook_if_zstd(bytes)?;
    ensure(digest(&raw) == hash, "wrong Map entry version")?;
    ColumnMap::decode(uid, &raw)
}
fn error(e: impl ToString) -> Error {
    Error(e.to_string())
}
impl MapSession {
    pub fn new(base: MapRequest, config: Option<PlayConfig>) -> Result<Self> {
        Self::with_volumes(base, config, volume::Pending::default())
    }
    pub fn with_volumes(
        base: MapRequest,
        config: Option<PlayConfig>,
        volumes: volume::Pending,
    ) -> Result<Self> {
        ensure(
            config.is_some() || volumes.is_empty(),
            "Volume overlays require Play",
        )?;
        ensure(
            match &config {
                Some(c) => base.purpose == Purpose::Play && c.world_id == WORLD_PLAY,
                None => base.purpose == Purpose::Edit && base.patches.is_empty(),
            },
            "invalid Map destination",
        )?;
        let root = base.map;
        let mut run = Self {
            next_id: 0,
            next_order: 0,
            base,
            config,
            volumes,
            closed: false,
            queue: VecDeque::new(),
            pending: BTreeMap::new(),
            directories: BTreeMap::new(),
            manifests: BTreeMap::new(),
            cells: BTreeMap::new(),
            installed: BTreeSet::new(),
            publication: None,
            previous_pie: None,
            instance: None,
            generation: SERIAL.fetch_add(1, Ordering::Relaxed),
        };
        run.require_map(root)?;
        Ok(run)
    }
    pub fn base(&self) -> &MapRequest {
        &self.base
    }
    pub fn rebase(&mut self, revision: String) {
        self.base.revision = revision;
    }
    pub fn version(&self, map: AssetUid) -> Option<&str> {
        self.directories.get(&map).map(|d| d.version.as_str())
    }
    pub fn entry(&self, map: AssetUid) -> Option<&MapEntry> {
        self.directories.get(&map).map(|d| d.entry.entry())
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
    /// The document high-water mark also covers entities in unloaded Cells.
    pub fn allocate_order(&mut self) -> Result<u32> {
        let order = self.next_order;
        self.next_order = order
            .checked_add(1)
            .ok_or_else(|| Error("entity order exhausted".into()))?;
        Ok(order)
    }
    pub fn allocate_id(&mut self) -> Result<u32> {
        let id = self.next_id;
        ensure(id != 0 && id != u32::MAX, "invalid or exhausted entity ID")?;
        self.next_id += 1;
        Ok(id)
    }
    pub fn pending(&self, ticket: u32) -> bool {
        self.pending.contains_key(&ticket)
    }
    pub fn publication(&mut self, reply: &SaveReply, p: &Publication) -> Result<()> {
        ensure(
            !self.closed
                && self.config.is_none()
                && self.publication.is_none()
                && reply.build_error.is_none()
                && !reply.revision.is_empty()
                && reply.published.as_ref().is_some_and(|published| {
                    published.version == p.version
                        && published.entry == p.entry
                        && published.entry_hash == p.entry_hash
                        && published.cells == p.cells
                })
                && reply.map == self.base.map
                && reply.project_id == self.base.project_id
                && p.entry == falx_build::partition::world_manifest_uid_for_scene(reply.map)
                && p.version.len() == 64
                && p.version.bytes().all(|b| b.is_ascii_hexdigit())
                && p.entry_hash.len() == 64
                && p.entry_hash.bytes().all(|b| b.is_ascii_hexdigit())
                && !self
                    .pending
                    .values()
                    .any(|r| matches!(r.read, Read::Publication(_) | Read::Replacement(..))),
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
    fn advance_publication(
        &mut self,
        app: &mut Application,
        mut stage: Box<PublishedFiles>,
    ) -> Result<()> {
        let p = stage.reply.published.as_ref().unwrap();
        let map = stage.reply.map;
        // A demand may arrive (or finish) while replacements are in flight.
        // Recheck before committing, without reading other cold cells.
        if stage.required.is_empty() {
            let old = self
                .directories
                .get(&map)
                .ok_or_else(|| error("missing edited map"))?;
            let pending: BTreeSet<_> = self
                .pending
                .values()
                .filter_map(|r| match r.read {
                    Read::Cell(uid) if r.map == map => Some(uid),
                    _ => None,
                })
                .collect();
            for (&uid, hash) in &stage.entry.hashes {
                if uid == stage.entry.hierarchy_uid || stage.received.contains_key(&uid) {
                    continue;
                }
                let resident = app.assets.is_resident(ResourceKind::Cell, uid);
                let persistent = uid == stage.entry.manifest.persistent_cell;
                if (persistent && !resident)
                    || (old.entry.hashes.get(&uid) != Some(hash)
                        && (resident || pending.contains(&uid)))
                {
                    stage.required.push(uid);
                }
            }
        }
        if let Some(uid) = stage.required.pop() {
            let path = format!("/api/project/map/{}/{uid}", p.version);
            self.enqueue(map, Read::Replacement(stage, uid), path, Value::Null);
            return Ok(());
        }
        let PublishedFiles {
            reply,
            entry,
            received,
            ..
        } = *stage;
        let p = reply.published.as_ref().unwrap();
        let dir = Directory {
            runtime: entry.clone(),
            entry_hash: p.entry_hash.clone(),
            version: p.version.clone(),
            entry: entry.clone(),
        };
        let root = received.get(&entry.manifest.persistent_cell).cloned();
        app.dispatch(ReplaceDirectory(
            self.directories[&map].entry.clone(),
            entry.clone(),
            root,
        ))?;
        app.install_streamed_asset(p.entry, CookedAsset::Map(entry.shared_entry()));
        for cell in received.into_values() {
            self.install(app, cell);
        }
        self.pending.retain(|_, r| {
            r.map != map
                || matches!(r.read,Read::Cell(id)
            if self.directories[&map].entry.hashes.get(&id) == entry.hashes.get(&id))
        });
        self.queue.retain(|r| self.pending.contains_key(&r.ticket));
        self.cells.retain(|_, (owner, _)| *owner != map);
        let persistent = entry.manifest.persistent_cell;
        self.cells.insert(persistent, (map, persistent));
        for d in &entry.manifest.cells {
            self.cells.insert(d.cell_uid, (map, d.cell_uid));
        }
        self.directories.insert(map, dir);
        self.base.revision.clone_from(&reply.revision);
        self.publication = Some(reply);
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
        let mut body = if map == self.base.map {
            serde_json::to_value(&self.base).map_err(error)?
        } else {
            json!({"map":map,"project_id":self.base.project_id,"revision":self.base.revision,"platform":self.base.platform,"purpose":self.base.purpose})
        };
        if !self.volumes.is_empty() {
            body["volumes"] = json!(self.volumes);
        }
        if map != self.base.map && self.config.is_some() && !self.base.patches.is_empty() {
            // A nested binding can depend on a group declared only by the
            // edited root. Keep the same parent snapshot for lazy Level cooks.
            body["volume_root"] = json!({"map":self.base.map,"patches":self.base.patches});
        }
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
                            Read::Entry(Receipt {
                                next_id: self.next_id,
                                next_order: self.next_order,
                                entry: wire,
                                version: version.clone(),
                                entry_hash: dir.entry_hash.clone(),
                            }),
                            format!("/api/project/map/{version}/{wire}"),
                            Value::Null,
                        );
                    }
                } else {
                    self.require_map(map)?;
                }
                Ok(true)
            }
            ResourceKind::Cell => {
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
                let entry = verified_entry(p.entry, bytes, &p.entry_hash)?;
                ensure(
                    entry.manifest.world_uid == map
                        && entry.purpose == Purpose::Edit
                        && entry.platform == self.base.platform.as_str()
                        && p.cells.values().flatten().all(|uid| {
                            entry.hashes.contains_key(uid) && *uid != entry.hierarchy_uid
                        }),
                    "wrong published Map",
                )?;
                self.advance_publication(
                    app,
                    Box::new(PublishedFiles {
                        reply,
                        entry,
                        required: Vec::new(),
                        received: BTreeMap::new(),
                    }),
                )?;
            }
            Read::Replacement(mut stage, uid) => {
                let file = stage.entry.prepare_cell(uid, bytes)?;
                stage.received.insert(uid, file);
                self.advance_publication(app, stage)?;
            }
            Read::Cook => {
                let receipt: Receipt = serde_json::from_slice(bytes).map_err(error)?;
                ensure(
                    receipt.version.len() == 64
                        && receipt.version.bytes().all(|b| b.is_ascii_hexdigit())
                        && receipt.entry_hash.len() == 64
                        && receipt.entry_hash.bytes().all(|b| b.is_ascii_hexdigit())
                        && receipt.entry
                            == falx_build::partition::world_manifest_uid_for_scene(map),
                    "invalid Map receipt",
                )?;
                let path = format!("/api/project/map/{}/{}", receipt.version, receipt.entry);
                self.enqueue(map, Read::Entry(receipt), path, Value::Null);
            }
            Read::Entry(Receipt {
                version,
                entry_hash,
                next_id,
                next_order,
                entry,
            }) => {
                let entry = verified_entry(entry, bytes, &entry_hash)?;
                ensure(
                    entry.purpose == self.base.purpose
                        && entry.platform == self.base.platform.as_str()
                        && entry.manifest.world_uid == map,
                    "mismatched Map entry",
                )?;
                let path = format!(
                    "/api/project/map/{version}/{}",
                    entry.manifest.persistent_cell
                );
                self.enqueue(
                    map,
                    Read::Persistent(
                        Directory {
                            runtime: if self.config.is_some() {
                                entry.isolated_play(|id| self.alias(id))?
                            } else {
                                entry.clone()
                            },
                            version,
                            entry,
                            entry_hash,
                        },
                        next_id,
                        next_order,
                    ),
                    path,
                    Value::Null,
                );
            }
            Read::Persistent(dir, next_id, next_order) => {
                let entry = self.alias(falx_build::partition::world_manifest_uid_for_scene(map));
                let cell = dir.runtime.prepare_cell_as(
                    dir.runtime.manifest.persistent_cell,
                    dir.entry.manifest.persistent_cell,
                    bytes,
                )?;
                let boot = map == self.base.map && self.directories.is_empty();
                // A failed root transaction leaves the previous World's cache intact.
                if boot {
                    if self.config.is_some() {
                        self.previous_pie = Some(app.window_state().is_pie_embedded);
                    }
                    app.dispatch(MountRoot {
                        root: cell.clone(),
                        config: self.config.clone(),
                        width,
                        height,
                    })?;
                }
                app.install_streamed_asset(entry, CookedAsset::Map(dir.runtime.shared_entry()));
                self.install(app, cell);
                self.register(app, map);
                if boot {
                    if let Some(config) = &self.config {
                        for uid in config.scenes.values().copied().collect::<BTreeSet<_>>() {
                            self.register(app, uid);
                        }
                    }
                } else if self.config.is_some() && app.complete_pending_scene_switch()? {
                    self.pending.clear();
                    self.queue.clear();
                }
                let persistent = dir.entry.manifest.persistent_cell;
                self.cells.insert(self.alias(persistent), (map, persistent));
                for desc in &dir.entry.manifest.cells {
                    self.cells
                        .insert(self.alias(desc.cell_uid), (map, desc.cell_uid));
                }
                self.instance = app.worlds.get(&id).map(|w| w.instance_id);
                // The receipt is provisional until the directory and resident
                // file have both been verified and the root has mounted.
                if map == self.base.map {
                    self.next_id = self.next_id.max(next_id);
                    self.next_order = self.next_order.max(next_order);
                }
                self.directories.insert(map, dir);
            }
            Read::Cell(uid) => {
                let (_, wire) = self.cells[&uid];
                let decoded = self.directories[&map]
                    .runtime
                    .prepare_cell_as(uid, wire, bytes)?;
                self.install(app, decoded);
            }
        }
        Ok(())
    }
    fn install(&mut self, app: &mut Application, file: ColumnCell) {
        let (uid, asset) = file.into_cached();
        app.install_streamed_asset(uid, asset);
        self.installed.insert(uid);
    }
    pub fn stop(&mut self, app: &mut Application) {
        if self.closed {
            return;
        }
        self.sync_play_world(app);
        self.closed = true;
        self.publication = None;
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
            app.dispatch(AssetCommand::Remove(uid, ResourceKind::Cell));
        }
        if let Some(pie) = self.previous_pie.take() {
            app.set_pie_embedded(pie);
        }
        self.directories.clear();
        self.cells.clear();
    }
}

struct ReplaceDirectory(ColumnMap, ColumnMap, Option<ColumnCell>);
impl WorldCommand for ReplaceDirectory {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Result<()> {
        app.worlds
            .get_mut(&MAIN)
            .ok_or_else(|| error("edit World left"))?
            .publish_edit_map(&self.0, &self.1, self.2)
    }
}
struct MountRoot {
    root: ColumnCell,
    config: Option<PlayConfig>,
    width: u32,
    height: u32,
}
impl WorldCommand for MountRoot {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Result<()> {
        let playing = self.config.is_some();
        let previous = app.window_state().is_pie_embedded;
        if playing {
            app.set_pie_embedded(true);
        }
        if let Err(err) = app.mount_column_map(self.root, self.config, self.width, self.height) {
            if playing {
                app.set_pie_embedded(previous);
            }
            return Err(err);
        }
        if !playing {
            app.set_active_world(MAIN)?;
            let w = app.worlds.get_mut(&MAIN).unwrap();
            if let Some(view) = w.views.first() {
                w.ecs
                    .entity_mut(view.main_camera)
                    .insert(StreamingSource::default());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_build::meta::CookPlatform;

    fn edit() -> MapSession {
        MapSession::new(
            MapRequest {
                project_id: "edit".into(),
                revision: "first".into(),
                map: AssetUid::generate(13, 1),
                platform: CookPlatform::Pc,
                purpose: Purpose::Edit,
                patches: vec![],
            },
            None,
        )
        .unwrap()
    }

    #[test]
    fn rejected_entry_cannot_advance_the_editor_id_or_order() {
        let mut edit = edit();
        let mut app = Application::default();
        let cook = edit.next_fetch().unwrap();
        let receipt = json!({
            "next_id": 900, "next_order": 400, "version": "a".repeat(64),
            "entry": falx_build::partition::world_manifest_uid_for_scene(edit.base.map),
            "entry_hash": "b".repeat(64)
        });
        edit.accept(
            &mut app,
            cook.ticket,
            &serde_json::to_vec(&receipt).unwrap(),
            1,
            1,
        )
        .unwrap();
        let read = edit.next_fetch().unwrap();
        assert!(
            edit.accept(&mut app, read.ticket, b"damaged", 1, 1)
                .is_err()
        );
        assert!(edit.allocate_id().is_err());
        assert_eq!(edit.allocate_order().unwrap(), 0);
        edit.require_map(edit.base.map).unwrap();
        assert!(edit.next_fetch().is_some());
    }

    #[test]
    fn stopped_session_rejects_late_save_publication() {
        let mut edit = edit();
        let map = edit.base.map;
        let reply = SaveReply {
            project_id: edit.base.project_id.clone(),
            map,
            revision: "second".into(),
            ticket: "c".repeat(64),
            published: Some(Publication {
                entry: falx_build::partition::world_manifest_uid_for_scene(map),
                version: "a".repeat(64),
                entry_hash: "b".repeat(64),
                cells: BTreeMap::new(),
            }),
            build_error: None,
        };
        edit.stop(&mut Application::default());
        assert!(
            edit.publication(&reply, reply.published.as_ref().unwrap())
                .is_err()
        );
        assert!(edit.next_fetch().is_none());
    }
}
