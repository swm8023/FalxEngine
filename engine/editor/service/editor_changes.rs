//! One document in one edit World. Only changed components (or a created/deleted
//! row) are retained. A path is relative to the World, even for a child document.
use super::*;
use falx_runtime::{
    application::{Application, WorldCommand},
    ecs::WorldInstanceId,
    fileloader::world_format::cell_codec::Purpose,
    foundation::WorldId,
    scene::{
        Parent,
        streaming::edit_residency::{EditAddress, ResidenceAction, ResidenceEdit},
    },
};
use serde::Deserialize;

pub type Fields = BTreeMap<String, Option<Value>>;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Patch {
    pub path: Vec<u32>,
    pub change: u64,
    // None is an absent row. Inside a row None is an absent component.
    pub before: Option<Fields>,
    pub after: Option<Fields>,
}

impl Patch {
    pub fn id(&self) -> Result<u32> {
        ensure(
            !self.path.contains(&0) && self.change != 0,
            "invalid placement or change",
        )?;
        self.path
            .last()
            .copied()
            .filter(|id| *id != u32::MAX)
            .ok_or_else(|| Error("invalid entity id".into()))
    }
    fn inverse(&self) -> Self {
        Self {
            before: self.after.clone(),
            after: self.before.clone(),
            ..self.clone()
        }
    }
    fn then(mut self, next: &Self) -> Self {
        // Folding a delete needs the untouched columns from the undo row.
        if let (Some(old), Some(from)) = (&mut self.before, &next.before)
            && next.after.is_none()
        {
            for (k, v) in from {
                old.entry(k.clone()).or_insert_with(|| v.clone());
            }
            old.retain(|_, v| v.is_some());
        }
        match (&mut self.after, &next.after) {
            (Some(out), Some(to)) => {
                if let (Some(first), Some(from)) = (&mut self.before, &next.before) {
                    for (k, v) in from {
                        first.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                out.extend(to.clone());
            }
            _ => self.after = next.after.clone(),
        }
        if let (Some(old), Some(new)) = (&mut self.before, &mut self.after) {
            for k in old.keys() {
                new.entry(k.clone()).or_default();
            }
            for k in new.keys() {
                old.entry(k.clone()).or_default();
            }
            old.retain(|k, v| {
                if new.get(k) == Some(v) {
                    new.remove(k);
                    false
                } else {
                    true
                }
            });
        } else if let Some(new) = &mut self.after {
            new.retain(|_, v| v.is_some());
        }
        self.change = next.change;
        self
    }
    fn action(&self) -> ResidenceAction {
        if self.after.is_none() {
            ResidenceAction::Delete
        } else {
            ResidenceAction::Detach
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct MapRequest {
    pub project_id: String,
    pub revision: String,
    pub map: AssetUid,
    pub platform: CookPlatform,
    pub purpose: Purpose,
    #[serde(default)]
    pub patches: Vec<Patch>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Publication {
    pub entry_hash: String,
    pub version: String,
    pub entry: AssetUid,
    pub cells: BTreeMap<u32, Option<AssetUid>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SaveReply {
    pub project_id: String,
    pub map: AssetUid,
    pub revision: String,
    pub ticket: String,
    pub published: Option<Publication>,
    pub build_error: Option<String>,
}

impl MapRequest {
    pub fn ticket(&self) -> Result<String> {
        let mut key = serde_json::to_value(self).map_err(|e| Error(e.to_string()))?;
        normalize_wire_numbers(&mut key);
        Ok(hex_encode(&sha256(
            &serde_json::to_vec(&key).map_err(|e| Error(e.to_string()))?,
        )))
    }
}

// JSON.stringify drops the decimal point of integer-valued floats (including
// -0.0). Only normalize that exact, JS-safe subset, never coerce integer IDs
// to f64 or change the data that we persist.
fn normalize_wire_numbers(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64()
                && f.fract() == 0.
                && f.abs() < (1_u64 << 53) as f64
            {
                *n = (f as i64).into();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(normalize_wire_numbers),
        Value::Object(o) => o.values_mut().for_each(normalize_wire_numbers),
        _ => {}
    }
}

/// Same numeric semantics as the save ticket. Do not conflate absence with null.
pub fn component_matches(a: Option<&Value>, b: Option<&Value>) -> bool {
    if a == b {
        return true;
    }
    let (Some(a), Some(b)) = (a, b) else {
        return false;
    };
    let (mut a, mut b) = (a.clone(), b.clone());
    normalize_wire_numbers(&mut a);
    normalize_wire_numbers(&mut b);
    a == b
}

struct Frozen {
    request: MapRequest,
    ticket: String,
    written: Option<String>,
}
pub struct EditorChanges {
    base: MapRequest,
    world: WorldId,
    instance: WorldInstanceId,
    readonly: bool,
    serial: u64,
    dirty: BTreeMap<Vec<u32>, Patch>,
    // Original file for a detached placement, retained through the queued
    // return. Cell instance numbers never escape the World.
    origins: BTreeMap<Vec<u32>, AssetUid>,
    gesture: Option<Patch>,
    undo: Vec<Patch>,
    redo: Vec<Patch>,
    saving: Option<Frozen>,
    // Structural completion belongs to the World. In particular an accepted
    // Saved command does not clear this set.
    awaiting: BTreeMap<Vec<u32>, (u64, ResidenceAction)>,
}

impl EditorChanges {
    pub fn attach(
        app: &Application,
        world: WorldId,
        base: MapRequest,
        readonly: bool,
    ) -> Result<Self> {
        let w = app
            .worlds
            .get(&world)
            .ok_or_else(|| Error("missing edit World".into()))?;
        ensure(
            world != falx_runtime::gameplay::WORLD_PLAY
                && base.purpose == Purpose::Edit
                && base.patches.is_empty()
                && !base.map.is_nil(),
            "invalid edit base",
        )?;
        Ok(Self {
            world,
            instance: w.instance_id,
            base,
            readonly,
            serial: 0,
            dirty: BTreeMap::new(),
            origins: BTreeMap::new(),
            gesture: None,
            undo: vec![],
            redo: vec![],
            saving: None,
            awaiting: BTreeMap::new(),
        })
    }
    pub fn base(&self) -> &MapRequest {
        &self.base
    }
    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn dirty(&self) -> bool {
        !self.dirty.is_empty()
    }
    pub fn original_cell(&self, path: &[u32]) -> Option<AssetUid> {
        self.origins.get(path).copied()
    }
    pub fn pending_returns(&self) -> usize {
        self.awaiting.len()
    }
    pub fn structural_commit(&mut self, edit: &ResidenceEdit) -> bool {
        if edit.world != self.world
            || edit.instance != self.instance
            || edit.address.map != self.base.map
            || self.awaiting.get(&edit.address.path) != Some(&(edit.change, edit.action))
        {
            return false;
        }
        self.awaiting.remove(&edit.address.path);
        self.origins.remove(&edit.address.path);
        true
    }
    /// Only the structural system can complete a return. Drain even with no
    /// outstanding saves so errors from detach/delete reach the user too.
    pub fn collect_receipts(&mut self, app: &mut Application) -> Result<()> {
        let Some(w) = app
            .worlds
            .get_mut(&self.world)
            .filter(|w| w.instance_id == self.instance)
        else {
            return Ok(());
        };
        let mut errors = Vec::new();
        for receipt in w.take_residence_receipts() {
            if let Some(reason) = receipt.error {
                errors.push(format!(
                    "{:?} ({:?}) {reason}",
                    receipt.edit.address.path, receipt.edit.action
                ));
            } else {
                self.structural_commit(&receipt.edit);
            }
        }
        ensure(errors.is_empty(), &errors.join(", "))
    }
    fn live(&self, app: &Application) -> Result<()> {
        ensure(
            !self.readonly
                && app
                    .worlds
                    .get(&self.world)
                    .is_some_and(|w| w.instance_id == self.instance)
                && app.play_session().is_none(),
            "read-only, playing or replaced World",
        )
    }
    fn command(&self, path: &[u32], change: u64, action: ResidenceAction) -> ResidenceEdit {
        ResidenceEdit {
            world: self.world,
            instance: self.instance,
            address: EditAddress {
                map: self.base.map,
                path: path.to_vec(),
            },
            change,
            action,
        }
    }
    fn frozen(&self, path: &[u32]) -> Option<&Patch> {
        let patches = &self.saving.as_ref()?.request.patches;
        patches
            .binary_search_by(|p| p.path.as_slice().cmp(path))
            .ok()
            .map(|i| &patches[i])
    }
    fn apply(&mut self, app: &mut Application, mut edit: Patch) -> Result<()> {
        self.live(app)?;
        if edit.before == edit.after {
            return Ok(());
        }
        self.serial += 1;
        edit.change = self.serial;
        edit.id()?;
        let path = &edit.path;
        let old = self.dirty.get(path);
        let mut net = old.cloned().map_or_else(|| edit.clone(), |p| p.then(&edit));
        let frozen = self.frozen(path);
        let clean = net.before == net.after && frozen.is_none();
        let action = if clean {
            ResidenceAction::Restore
        } else {
            net.action()
        };
        let send = old
            .is_none_or(|p| action != p.action() || frozen.is_some_and(|f| f.change == p.change));
        if !send || clean {
            net.change = old.unwrap().change;
        }
        let origin = if old.is_none() && edit.before.is_some() {
            let w = &app.worlds[&self.world];
            w.resolve_instance_path(path).and_then(|e| {
                let id = w.ecs.get::<falx_runtime::scene::CellMembership>(e)?.0;
                let state = w.streaming_state()?;
                if id.is_persistent() {
                    Some(state.manifest.persistent_section)
                } else {
                    Some(
                        state
                            .boxes
                            .get(*state.section_to_box_index.get(&id)?)?
                            .desc
                            .section_uid,
                    )
                }
            })
        } else {
            None
        };
        let command = self.command(path, net.change, action);
        app.dispatch(ApplyPatch {
            edit: edit.clone(),
            command,
            send,
        })?;
        if let Some(uid) = origin.filter(|id| !id.is_nil()) {
            self.origins.entry(path.clone()).or_insert(uid);
        }
        if clean {
            self.awaiting.insert(path.clone(), (net.change, action));
            self.dirty.remove(path);
        } else {
            self.awaiting.remove(path);
            self.dirty.insert(path.clone(), net);
        }
        Ok(())
    }

    /// Read only the target component in the authoritative World.
    pub fn component(
        &mut self,
        app: &mut Application,
        path: Vec<u32>,
        key: &str,
        commit: bool,
        edit: impl FnOnce(&mut Option<Value>) -> Result<()>,
    ) -> Result<()> {
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let entity = w
            .resolve_instance_path(&path)
            .ok_or_else(|| Error("component target left World".into()))?;
        let desc = registry().get(key)?;
        let before = if key == falx_runtime::scene::MeshRenderer::KEY
            && let Some(mr) = w
                .ecs
                .get::<falx_runtime::scene::CompactMeshRenderer>(entity)
        {
            let spec = mr.project(
                w.ecs.resource::<falx_runtime::scene::MeshDescriptors>(),
                w.ecs.get::<falx_runtime::scene::MeshExtras>(entity),
            )?;
            Some(falx_runtime::fileloader::ecs_asset::encode(&spec)?)
        } else {
            (desc.read)(&w.ecs, entity)?
        };
        let mut after = before.clone();
        edit(&mut after)?;
        let after = after.as_ref().map(desc.canonicalize).transpose()?;
        let field = |value| Some(BTreeMap::from([(key.to_owned(), value)]));
        self.edit(
            app,
            Patch {
                path,
                change: 0,
                before: field(before),
                after: field(after),
            },
            commit,
        )
    }

    pub fn delete(&mut self, app: &mut Application, path: Vec<u32>) -> Result<()> {
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let entity = w
            .resolve_instance_path(&path)
            .ok_or_else(|| Error("missing delete target".into()))?;
        let mut row = Record::capture(&w.ecs, entity)?;
        if let Some(mr) = w
            .ecs
            .get::<falx_runtime::scene::CompactMeshRenderer>(entity)
        {
            let spec = mr.project(
                w.ecs.resource::<falx_runtime::scene::MeshDescriptors>(),
                w.ecs.get::<falx_runtime::scene::MeshExtras>(entity),
            )?;
            row.put(spec);
        }
        self.row(app, path, row, false)
    }

    pub fn transform(
        &mut self,
        app: &mut Application,
        path: Vec<u32>,
        value: Transform,
        commit: bool,
    ) -> Result<()> {
        self.live(app)?;
        ensure(value.valid(), "invalid transform")?;
        let w = &app.worlds[&self.world];
        let e = w
            .resolve_instance_path(&path)
            .ok_or_else(|| Error("missing transform target".into()))?;
        let old = w
            .ecs
            .get::<LocalTransform>(e)
            .ok_or_else(|| Error("missing transform".into()))?;
        if old.0 == value {
            if commit {
                self.commit_gesture();
            }
            return Ok(());
        }
        let field = |value: LocalTransform| -> Result<_> {
            Ok(Some(BTreeMap::from([(
                LocalTransform::KEY.into(),
                Some(falx_runtime::fileloader::ecs_asset::encode(&value)?),
            )])))
        };
        self.edit(
            app,
            Patch {
                path,
                change: 0,
                before: field(*old)?,
                after: field(LocalTransform(value))?,
            },
            commit,
        )
    }
    pub fn edit(&mut self, app: &mut Application, patch: Patch, commit: bool) -> Result<()> {
        ensure(
            self.gesture.as_ref().is_none_or(|p| p.path == patch.path),
            "finish active gesture first",
        )?;
        self.apply(app, patch.clone())?;
        let gesture = self
            .gesture
            .take()
            .map_or_else(|| patch.clone(), |g| g.then(&patch));
        if gesture.before != gesture.after {
            self.gesture = Some(gesture);
        }
        if commit {
            self.commit_gesture();
        }
        Ok(())
    }
    pub fn commit_gesture(&mut self) {
        if let Some(g) = self.gesture.take() {
            self.undo.push(g);
            self.redo.clear();
        }
    }
    pub fn cancel(&mut self, app: &mut Application) -> Result<()> {
        if let Some(g) = &self.gesture {
            self.apply(app, g.inverse())?;
            self.gesture = None;
        }
        Ok(())
    }
    pub fn undo(&mut self, app: &mut Application) -> Result<()> {
        self.commit_gesture();
        if let Some(p) = self.undo.last() {
            self.apply(app, p.inverse())?;
            self.redo.push(self.undo.pop().unwrap());
        }
        Ok(())
    }
    pub fn redo(&mut self, app: &mut Application) -> Result<()> {
        if let Some(p) = self.redo.last() {
            self.apply(app, p.clone())?;
            self.undo.push(self.redo.pop().unwrap());
        }
        Ok(())
    }
    /// Called after a project refresh. The next write still compares every
    /// touched component against its pre-edit value on the server.
    pub fn rebase(&mut self, app: &Application, revision: String) -> Result<()> {
        self.live(app)?;
        ensure(
            self.saving.is_none() && !revision.is_empty(),
            "unresolved save",
        )?;
        self.base.revision = revision;
        Ok(())
    }
    pub fn play_request(&self) -> Result<MapRequest> {
        ensure(self.saving.is_none(), "finish save before Play")?;
        Ok(MapRequest {
            purpose: Purpose::Play,
            patches: self.dirty.values().cloned().collect(),
            ..self.base.clone()
        })
    }
    pub fn freeze(&mut self, app: &Application) -> Result<MapRequest> {
        self.live(app)?;
        if let Some(f) = &self.saving {
            return Ok(f.request.clone());
        }
        self.commit_gesture();
        ensure(self.dirty(), "no changes")?;
        let request = MapRequest {
            patches: self.dirty.values().cloned().collect(),
            ..self.base.clone()
        };
        self.saving = Some(Frozen {
            ticket: request.ticket()?,
            request: request.clone(),
            written: None,
        });
        Ok(request)
    }
    /// Only after a definite pre-write rejection. For disconnects resend the
    /// identical ticket, including after a successful write and failed Cook.
    pub fn rejected(&mut self, app: &mut Application, ticket: &str) -> Result<()> {
        self.live(app)?;
        ensure(
            self.saving
                .as_ref()
                .is_some_and(|f| f.ticket == ticket && f.written.is_none()),
            "stale rejection",
        )?;
        for p in &self.saving.take().unwrap().request.patches {
            let current = &self.dirty[&p.path];
            if current.before == current.after {
                let cmd = self.command(&p.path, current.change, ResidenceAction::Restore);
                ensure(app.dispatch(cmd.clone()), "restore rejected")?;
                self.awaiting
                    .insert(p.path.clone(), (cmd.change, cmd.action));
                self.dirty.remove(&p.path);
            }
        }
        Ok(())
    }
    pub fn matches_save(&self, reply: &SaveReply) -> bool {
        self.saving.as_ref().is_some_and(|f| {
            reply.ticket == f.ticket
                && reply.project_id == self.base.project_id
                && reply.map == self.base.map
                && !reply.revision.is_empty()
                && f.written.as_ref().is_none_or(|r| r == &reply.revision)
        })
    }
    pub fn acknowledge(&mut self, app: &mut Application, reply: &SaveReply) -> Result<()> {
        self.live(app)?;
        ensure(self.matches_save(reply), "stale save")?;
        let f = self.saving.as_mut().unwrap();
        f.written = Some(reply.revision.clone());
        let published = reply.published.as_ref().ok_or_else(|| {
            Error(
                reply
                    .build_error
                    .clone()
                    .unwrap_or_else(|| "map not published".into()),
            )
        })?;
        ensure(
            published.entry == falx_build::partition::world_manifest_uid_for_scene(reply.map)
                && published.entry_hash.len() == 64
                && published.entry_hash.bytes().all(|b| b.is_ascii_hexdigit())
                && published.version.len() == 64
                && published.version.bytes().all(|b| b.is_ascii_hexdigit())
                && reply.build_error.is_none(),
            "invalid publication",
        )?;
        for p in &f.request.patches {
            ensure(
                published
                    .cells
                    .get(&p.id()?)
                    .is_some_and(|cell| match cell {
                        None => p.after.is_none(),
                        Some(id) => !id.is_nil() && p.after.is_some(),
                    }),
                "missing published owner",
            )?;
        }
        let frozen = self.saving.take().unwrap();
        self.base.revision.clone_from(&reply.revision);
        for p in frozen.request.patches {
            let current = self.dirty.remove(&p.path).unwrap();
            let remaining = p.inverse().then(&current);
            if let Some(uid) = published.cells[&p.id()?] {
                self.origins.insert(p.path.clone(), uid);
            } else {
                self.origins.remove(&p.path);
            }
            if remaining.before != remaining.after {
                self.dirty.insert(p.path, remaining);
                continue;
            }
            let action = ResidenceAction::Saved {
                cell: published.cells[&p.id()?],
            };
            // If a later gesture returned to the published value, its own
            // detach is cancelled. Never tag a stale Saved with a new serial.
            let action = if current.change == p.change {
                action
            } else {
                ResidenceAction::Restore
            };
            ensure(
                app.dispatch(self.command(&p.path, current.change, action)),
                "return rejected",
            )?;
            self.awaiting.insert(p.path, (current.change, action));
        }
        Ok(())
    }
}

struct ApplyPatch {
    edit: Patch,
    command: ResidenceEdit,
    send: bool,
}
impl WorldCommand for ApplyPatch {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Result<()> {
        use falx_runtime::{
            fileloader::ecs_asset::{PersistentId, decode},
            scene::{
                CompactMeshRenderer, Level, MeshDescriptors, MeshRenderer, WorldTransform,
                components::MeshRendererSpec,
            },
        };
        let Self {
            edit,
            command,
            send,
        } = self;
        let world = command.world;
        let w = &app.worlds[&world];
        let id = edit.id()?;
        let path = &edit.path;
        let prefix = &path[..path.len() - 1];
        let placement = w.resolve_instance_path(prefix);
        let source = if prefix.is_empty() {
            Some(w.root_scene_uid())
        } else {
            placement
                .and_then(|p| w.ecs.get::<Level>(p))
                .map(|l| l.scene)
        };
        ensure(
            source == Some(command.address.map),
            "wrong source map or placement",
        )?;
        let target = w.resolve_instance_path(path);
        if edit.before.is_some() {
            ensure(target.is_some(), "edit target is not mounted")?;
        }
        let mut parent = None;
        let mut mesh = None;
        if let Some(fields) = &edit.after {
            if let Some(old) = &edit.before {
                ensure(old.keys().eq(fields.keys()), "mismatched component patch")?;
            } else {
                ensure(
                    prefix.is_empty() || target.is_some(),
                    "new child requires a placement index",
                )?;
            }
            for (key, v) in fields {
                let desc = registry().get(key)?;
                if let Some(v) = v {
                    (desc.validate)(v)?;
                    if key == MeshRenderer::KEY
                        && let Some(renderer) =
                            target.and_then(|e| w.ecs.get::<CompactMeshRenderer>(e))
                    {
                        let spec = decode::<MeshRendererSpec>(v)?;
                        let model = renderer.handle();
                        let def = w
                            .ecs
                            .resource::<MeshDescriptors>()
                            .get(model)
                            .ok_or_else(|| Error("stale Mesh".into()))?;
                        def.validate_renderer("edit", id, &spec)?;
                        mesh = Some((model, spec));
                    }
                    if key == LocalTransform::KEY {
                        ensure(decode::<LocalTransform>(v)?.0.valid(), "invalid transform")?;
                    }
                    if key == Hierarchy::KEY {
                        let h = decode::<Hierarchy>(v)?;
                        let dest = match h.parent {
                            Some(id) => {
                                let mut addr = prefix.to_vec();
                                addr.push(id);
                                Some(
                                    w.resolve_instance_path(&addr)
                                        .ok_or_else(|| Error("missing parent".into()))?,
                                )
                            }
                            None => placement,
                        };
                        let mut current = dest;
                        while let Some(p) = current {
                            ensure(Some(p) != target, "hierarchy cycle")?;
                            current = w.ecs.get::<Parent>(p).map(|p| p.parent());
                        }
                        parent = Some(dest);
                    }
                } else {
                    ensure(
                        ![Hierarchy::KEY, LocalTransform::KEY, Name::KEY].contains(&key.as_str()),
                        "required component",
                    )?;
                }
            }
        }
        let discard_new = command.action == ResidenceAction::Restore && edit.after.is_none();
        if send {
            ensure(app.dispatch(command), "residence edit rejected")?;
        }
        let w = app.worlds.get_mut(&world).unwrap();
        if let Some(fields) = edit.after {
            let entity = target.unwrap_or_else(|| {
                let e = w
                    .ecs
                    .spawn((
                        PersistentId(id),
                        WorldTransform::default(),
                        Visibility(true),
                    ))
                    .id();
                w.source_id_to_entity.insert(id, e);
                e
            });
            for (key, v) in fields {
                if key == MeshRenderer::KEY
                    && let Some((model, spec)) = mesh.take()
                {
                    CompactMeshRenderer::install(&mut w.ecs, entity, model, spec)?;
                    continue;
                }
                let desc = registry().get(&key)?;
                if let Some(v) = v {
                    (desc.insert)(&mut w.ecs, entity, &v)?;
                } else {
                    (desc.remove)(&mut w.ecs, entity);
                }
            }
            if let Some(parent) = parent {
                if let Some(p) = parent {
                    w.set_parent(entity, p)?;
                } else {
                    w.ecs.entity_mut(entity).remove::<Parent>();
                }
            }
        } else if discard_new
            && w.streaming_state().is_none()
            && let Some(e) = target
        {
            w.source_id_to_entity.remove(&id);
            w.ecs.despawn(e);
        }
        Ok(())
    }
}

impl EditorChanges {
    /// The caller supplies only the selected source row on delete, including
    /// overrides that are stored indirectly after a Cell mount.
    pub fn row(
        &mut self,
        app: &mut Application,
        path: Vec<u32>,
        row: Record,
        create: bool,
    ) -> Result<()> {
        self.live(app)?;
        ensure(path.last() == Some(&row.id), "row identity mismatch")?;
        ensure(
            !create
                || app.worlds[&self.world]
                    .resolve_instance_path(&path)
                    .is_none(),
            "duplicate entity",
        )?;
        let fields = Some(
            row.components
                .into_iter()
                .map(|(k, v)| (k, Some(v)))
                .collect(),
        );
        let patch = Patch {
            path,
            change: 0,
            before: None,
            after: fields,
        };
        self.edit(app, if create { patch } else { patch.inverse() }, true)
    }

    pub fn reparent(
        &mut self,
        app: &mut Application,
        path: Vec<u32>,
        parent: Option<u32>,
        order: u32,
    ) -> Result<()> {
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let missing = || Error("missing hierarchy target".into());
        let e = w.resolve_instance_path(&path).ok_or_else(missing)?;
        let h = w.ecs.get::<Hierarchy>(e).ok_or_else(missing)?;
        let local = w.ecs.get::<LocalTransform>(e).ok_or_else(missing)?;
        let mut dest = path[..path.len() - 1].to_vec();
        dest.extend(parent);
        let new_parent = if dest.is_empty() {
            None
        } else {
            Some(w.resolve_instance_path(&dest).ok_or_else(missing)?)
        };
        let model = |mut cursor| -> Result<Mat4> {
            let mut m = Mat4::IDENTITY;
            while let Some(a) = cursor {
                let pose = w.ecs.get::<LocalTransform>(a).ok_or_else(missing)?;
                m = pose.0.matrices().0 * m;
                cursor = w.ecs.get::<Parent>(a).map(|p| p.parent());
            }
            Ok(m)
        };
        let m = model(new_parent)?.inverse() * model(Some(e))?;
        let (scale, rotation, t) = m.to_scale_rotation_translation();
        let r = falx_runtime::foundation::math::Mat3::from_quat(rotation);
        let y = (-r.x_axis.z).clamp(-1., 1.).asin();
        let (x, z) = if y.cos().abs() > 1e-5 {
            (r.y_axis.z.atan2(r.z_axis.z), r.x_axis.y.atan2(r.x_axis.x))
        } else {
            (0., (-r.y_axis.x).atan2(r.y_axis.y))
        };
        let pose = Transform {
            translation: t.to_array(),
            rotation: [x, y, z],
            scale: scale.to_array(),
        };
        ensure(
            pose.valid() && pose.matrices().0.abs_diff_eq(m, 0.0005),
            "cannot preserve world pose",
        )?;
        let fields = |h: &Hierarchy, local: &LocalTransform| -> Result<_> {
            use falx_runtime::fileloader::ecs_asset::encode;
            Ok(Some(BTreeMap::from([
                (Hierarchy::KEY.into(), Some(encode(h)?)),
                (LocalTransform::KEY.into(), Some(encode(local)?)),
            ])))
        };
        let before = fields(h, local)?;
        let after = fields(&Hierarchy { parent, order }, &LocalTransform(pose))?;
        self.edit(
            app,
            Patch {
                path,
                change: 0,
                before,
                after,
            },
            true,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::scene::World;
    #[test]
    fn save_ticket_survives_browser_numbers_without_rounding_other_values() {
        use serde_json::json;
        let make = |v: Value| MapRequest {
            project_id: "test".into(),
            revision: "r".into(),
            map: AssetUid::generate(52, 1),
            platform: CookPlatform::Web,
            purpose: Purpose::Edit,
            patches: vec![Patch {
                path: vec![7],
                change: 1,
                before: Some(BTreeMap::from([("c".into(), Some(v))])),
                after: None,
            }],
        };
        let wire = json!({"nested":[0, -18, 0.5, 1]});
        let rust = json!({"nested":[-0.0, -18.0, 0.5, 1.0]});
        assert!(component_matches(Some(&wire), Some(&rust)));
        assert_eq!(make(wire).ticket().unwrap(), make(rust).ticket().unwrap());
        for (a, b) in [
            (json!(0.5), json!(0.5000000000000001)),
            (json!(9007199254740992_u64), json!(9007199254740993_u64)),
            (json!(9007199254740992.0), json!(9007199254740993_u64)),
            (json!("0"), json!(0)),
        ] {
            assert!(!component_matches(Some(&a), Some(&b)));
            assert_ne!(make(a).ticket().unwrap(), make(b).ticket().unwrap());
        }
        assert!(!component_matches(None, Some(&Value::Null)));
    }

    #[test]
    fn sparse_creation_parent_delete_and_generation() {
        let id = WorldId(1);
        let map = AssetUid::generate(52, 1);
        let mut app = Application::default();
        let mut w = World::new(id);
        w.set_root_scene_uid(map);
        let e = w
            .ecs
            .spawn((
                Hierarchy {
                    parent: None,
                    order: 1,
                },
                LocalTransform(Transform {
                    translation: [10., 0., 0.],
                    ..Default::default()
                }),
            ))
            .id();
        w.source_id_to_entity.insert(1, e);
        app.worlds.insert(id, w);
        let base = MapRequest {
            project_id: "p".into(),
            revision: "v".into(),
            map,
            platform: CookPlatform::Pc,
            purpose: Purpose::Edit,
            patches: vec![],
        };
        let mut tx = EditorChanges::attach(&app, id, base, false).unwrap();
        crate::project::SCENE_WORK.set([0; 4]);
        for n in 1..=100 {
            tx.transform(
                &mut app,
                vec![1],
                Transform {
                    translation: [10. + n as f32, 0., 0.],
                    ..Default::default()
                },
                n == 100,
            )
            .unwrap();
        }
        assert_eq!(tx.undo_len(), 1);
        assert_eq!(crate::project::SCENE_WORK.get(), [0; 4]);
        tx.undo(&mut app).unwrap();
        let mut row = Record::new(2);
        row.put(Name("tower".into()));
        row.put(Hierarchy {
            parent: None,
            order: 2,
        });
        row.put(LocalTransform(Transform::default()));
        row.put(Visibility(true));
        tx.row(&mut app, vec![2], row.clone(), true).unwrap();
        tx.reparent(&mut app, vec![2], Some(1), 1).unwrap();
        let child = app.worlds[&id].source_id_to_entity[&2];
        assert_eq!(
            app.worlds[&id].ecs.get::<Parent>(child).unwrap().parent(),
            e
        );
        assert_eq!(
            app.worlds[&id]
                .ecs
                .get::<LocalTransform>(child)
                .unwrap()
                .0
                .translation,
            [-10., 0., 0.]
        );
        assert!(tx.reparent(&mut app, vec![1], Some(2), 0).is_err());
        tx.undo(&mut app).unwrap();
        assert!(app.worlds[&id].ecs.get::<Parent>(child).is_none());
        tx.row(&mut app, vec![2], row, false).unwrap();
        assert!(!tx.dirty());
        assert!(!app.worlds[&id].source_id_to_entity.contains_key(&2));
        tx.undo(&mut app).unwrap();
        assert!(tx.dirty());
        app.worlds.insert(id, World::new(id));
        assert!(tx.redo(&mut app).is_err());
    }
}
