//! One document in one edit World. Only changed components (or a created/deleted
//! row) are retained. A path is relative to the World, even for a child document.
use super::*;
use falx_runtime::scene::{
    MeshDescriptors, MeshRenderer,
    components::{LodSpec, MeshDefinition},
};
use falx_runtime::{
    application::{Application, WorldCommand},
    ecs::WorldInstanceId,
    fileloader::world_format::cell_codec::Purpose,
    foundation::WorldId,
    render::SunCascades,
    scene::{
        hierarchy,
        streaming::edit_residency::{EditAddress, ResidenceAction, ResidenceEdit},
    },
};
use serde::Deserialize;
use std::sync::Arc;

pub type Fields = BTreeMap<String, Option<Value>>;

fn live_parent_model(
    w: &falx_runtime::scene::World,
    entity: falx_runtime::ecs::Entity,
) -> Result<Mat4> {
    hierarchy::pose_basis(&w.ecs, entity, hierarchy::parent(&w.ecs, entity))
}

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
    sun_version: u64,
    dirty: BTreeMap<Vec<u32>, Patch>,
    // Original file for a detached placement, retained through the queued
    // return. Cell instance numbers never escape the World.
    origins: BTreeMap<Vec<u32>, AssetUid>,
    gesture: Option<Patch>,
    undo: Vec<Batch>,
    redo: Vec<Batch>,
    // Retain only descriptors actually referenced by edits. Undo must not
    // depend on an old Cell (and its descriptor remap) still being resident.
    models: BTreeMap<AssetUid, Arc<MeshDefinition>>,
    saving: Option<Frozen>,
    // Structural completion belongs to the World. In particular an accepted
    // Saved command does not clear this set.
    awaiting: BTreeMap<Vec<u32>, (u64, ResidenceAction)>,
}

#[derive(Default)]
struct Batch {
    rows: Vec<Patch>,
    volumes: Vec<volume::Change>,
    post: Option<Box<PostEdit>>,
    sun: Option<Box<SunEdit>>,
    material: Option<Box<MaterialEdit>>,
}

/// A native `.material.toml` edit (update, create, instance, or ghost-texture cleanup)
/// recorded on the unified Map Editor undo/redo timeline so Ctrl+Z / Ctrl+Y restores both
/// authoring files and live GPU `ResolvedMaterialV2` assets (plus cascaded descendants).
pub(crate) struct MaterialEdit {
    pub uids: Vec<AssetUid>,
    pub delta: Option<UndoDelta>,
}

impl MaterialEdit {
    fn apply(&mut self, app: &mut Application, editor: &mut Editor) -> Result<()> {
        let delta = self
            .delta
            .take()
            .ok_or_else(|| Error("missing material history delta".into()))?;
        let inverse = editor.apply_material_delta(delta)?;
        self.delta = Some(inverse);
        let mut to_hot_swap = self.uids.clone();
        if let Ok(graph) =
            falx_build::material_v2::MaterialInheritanceGraph::from_files(&editor.project.files)
        {
            for &u in &self.uids {
                for desc in graph.reverse_dependents(u) {
                    if !to_hot_swap.contains(&desc) {
                        to_hot_swap.push(desc);
                    }
                }
            }
            for u in to_hot_swap {
                if editor.project.registry.get(u).is_some_and(|r| {
                    r.kind == ResourceKind::Material && r.meta_file.is_none() && !r.is_builtin
                }) && let Ok((resolved, _)) = graph.resolve_with_hints(u, |suid| {
                    falx_build::material_v2::shader_material_hints_from_files(
                        &editor.project.files,
                        &editor.project.registry,
                        suid,
                    )
                }) {
                    app.install_streamed_asset(u, CookedAsset::Material(resolved));
                }
            }
        }
        Ok(())
    }
}

/// A project baseline is edited alongside scene and Profile commands. Preserve
/// the exact original text (or absence), including any tool-specific settings.
struct SunEdit {
    before: (SunCascades, Option<Vec<u8>>),
    after: (SunCascades, Option<Vec<u8>>),
}

impl SunEdit {
    fn apply(&self, editor: &mut Editor, forward: bool) -> Result<()> {
        let project = &mut editor.project;
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        ensure(project.settings.sun_cascades == from.0, "过期的级联阴影修改")?;
        let current = project.files.get(RENDER_SETTINGS_PATH);
        let mut settings = project.settings.clone();
        settings.sun_cascades = to.0;
        let bytes = if current == from.1.as_ref() {
            // Restore the exact source (including absence) when nothing else changed.
            to.1.clone()
        } else {
            Some(settings.with_sun_cascades_bytes(current.map(Vec::as_slice))?)
        };
        project.settings = settings;
        if let Some(bytes) = bytes {
            project.set_file(RENDER_SETTINGS_PATH.into(), bytes);
        } else {
            project.remove_file(RENDER_SETTINGS_PATH);
        }
        Ok(())
    }
}

struct PostEdit {
    before: (RenderQualitySettings, Option<Vec<u8>>),
    after: (RenderQualitySettings, Option<Vec<u8>>),
}

impl PostEdit {
    const PATH: &'static str = RENDER_SETTINGS_PATH;

    fn apply(
        &self,
        app: &mut Application,
        world: WorldId,
        editor: &mut Editor,
        forward: bool,
    ) -> Result<()> {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let project = &mut editor.project;
        let current = project.files.get(Self::PATH);
        let mut settings = project.settings.clone();
        settings.post_process = to.0;
        let bytes = if from.1.as_ref() == current {
            to.1.clone()
        } else {
            // A lighting-path edit may have changed this file independently.
            Some(settings.with_post_process_bytes(current.map(Vec::as_slice))?)
        };
        app.set_post_process(world, to.0, editor.post_process_bypass)?;
        project.settings = settings;
        if let Some(bytes) = bytes {
            project.set_file(Self::PATH.into(), bytes);
        } else {
            project.remove_file(Self::PATH);
        }
        Ok(())
    }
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
            sun_version: 0,
            models: BTreeMap::new(),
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

    pub fn sun_token(&self) -> String {
        format!("{}:{}", self.instance.0, self.sun_version)
    }

    pub fn sun_writable(&self, app: &Application) -> bool {
        self.live(app).is_ok()
    }

    /// An accepted external replacement supersedes only the edits for these keys.
    pub fn external_sun_change(&mut self) {
        self.undo.retain(|batch| batch.sun.is_none());
        self.redo.retain(|batch| batch.sun.is_none());
        self.sun_version += 1;
    }

    pub fn set_sun_cascades(
        &mut self,
        app: &Application,
        editor: &mut Editor,
        token: &str,
        value: SunCascades,
    ) -> Result<()> {
        self.live(app)?;
        ensure(token == self.sun_token(), "级联阴影设置已更新，请重新编辑")?;
        value.validate()?;
        let project = &editor.project;
        let old = project.settings.sun_cascades;
        if old == value {
            return Ok(());
        }
        let mut settings = project.settings.clone();
        settings.sun_cascades = value;
        let original = project.files.get(RENDER_SETTINGS_PATH);
        let bytes = settings.with_sun_cascades_bytes(original.map(Vec::as_slice))?;
        let edit = Box::new(SunEdit {
            before: (old, original.cloned()),
            after: (value, Some(bytes)),
        });
        edit.apply(editor, true)?;
        self.commit_gesture();
        self.undo.push(Batch {
            sun: Some(edit),
            ..Default::default()
        });
        self.redo.clear();
        self.sun_version += 1;
        Ok(())
    }

    pub fn dirty(&self) -> bool {
        !self.dirty.is_empty()
    }
    pub fn original_cell(&self, path: &[u32]) -> Option<AssetUid> {
        self.origins.get(path).copied()
    }
    pub fn deleted_rows(&self) -> Vec<u32> {
        self.dirty
            .values()
            .filter(|patch| patch.after.is_none())
            .map(|patch| patch.path[0])
            .collect()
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
    pub fn remember_model(&mut self, model: MeshDefinition) {
        self.models.insert(model.uid, Arc::new(model));
    }

    pub fn remember_entity_model(&mut self, app: &Application, id: u32) -> Result<()> {
        let w = &app.worlds[&self.world];
        if let Some(entity) = w.resolve_instance_path(&[id])
            && let Some(renderer) = w.ecs.get::<MeshRenderer>(entity)
        {
            let model = w
                .ecs
                .resource::<MeshDescriptors>()
                .get(renderer.handle())
                .ok_or_else(|| Error("stale model".into()))?;
            self.models
                .entry(model.uid)
                .or_insert_with(|| Arc::new(model.clone()));
        }
        Ok(())
    }

    pub fn set_material(
        &mut self,
        app: &mut Application,
        id: u32,
        index: usize,
        material: Option<AssetUid>,
    ) -> Result<()> {
        let w = &app.worlds[&self.world];
        let slot = w
            .resolve_instance_path(&[id])
            .and_then(|e| w.ecs.get::<MeshRenderer>(e))
            .and_then(|renderer| w.ecs.resource::<MeshDescriptors>().get(renderer.handle()))
            .and_then(|model| model.slots.get(index))
            .map(|slot| slot.id.clone())
            .ok_or_else(|| Error("missing material slot".into()))?;
        self.component(app, vec![id], MeshRendererToml::KEY, true, |value| {
            let mut spec = falx_runtime::fileloader::ecs_asset::decode::<MeshRendererToml>(
                value
                    .as_ref()
                    .ok_or_else(|| Error("missing renderer".into()))?,
            )?;
            spec.set_material(&slot, None, material);
            *value = Some(falx_runtime::fileloader::ecs_asset::encode(&spec)?);
            Ok(())
        })
    }

    fn apply(&mut self, app: &mut Application, mut edit: Patch) -> Result<()> {
        self.live(app)?;
        if edit.before == edit.after {
            return Ok(());
        }
        self.serial += 1;
        edit.change = self.serial;
        let id = edit.id()?;
        ensure(edit.path.len() == 1, "open the owning Level before editing")?;
        let model_change = edit.before.iter().chain(&edit.after).any(|fields| {
            fields.contains_key(MeshRenderer::KEY) || fields.contains_key(LodSpec::KEY)
        });
        let model = if model_change {
            self.remember_entity_model(app, id)?;
            let w = &app.worlds[&self.world];
            let existing = w
                .resolve_instance_path(&edit.path)
                .and_then(|entity| w.ecs.get::<MeshRenderer>(entity))
                .and_then(|r| w.ecs.resource::<MeshDescriptors>().get(r.handle()))
                .map(|m| m.uid);
            let uid = match edit
                .after
                .as_ref()
                .and_then(|fields| fields.get(MeshRenderer::KEY))
            {
                Some(Some(data)) => Some(
                    falx_runtime::fileloader::ecs_asset::decode::<MeshRendererToml>(data)?.mesh,
                ),
                Some(None) => None,
                None => existing,
            };
            uid.map(|uid| {
                self.models
                    .get(&uid)
                    .cloned()
                    .ok_or_else(|| Error(format!("missing model {uid}")))
            })
            .transpose()?
        } else {
            None
        };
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
                    Some(state.manifest.persistent_cell)
                } else {
                    Some(state.cells.get(*state.cell_index.get(&id)?)?.desc.cell_uid)
                }
            })
        } else {
            None
        };
        let command = self.command(path, net.change, action);
        app.dispatch(ApplyPatch {
            model,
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
        let before = (desc.read)(&w.ecs, entity)?;
        let mut after = before.clone();
        edit(&mut after)?;
        let after = after.as_ref().map(desc.canonicalize).transpose()?;
        let mut previous = BTreeMap::from([(key.to_owned(), before)]);
        let mut next = BTreeMap::from([(key.to_owned(), after)]);
        if key == CameraToml::KEY
            && let Some(camera) = &next[key]
        {
            use falx_runtime::fileloader::ecs_asset::{decode, encode};
            let camera = decode::<CameraToml>(camera)?;
            validate_camera(&camera)?;
            let pose = w
                .ecs
                .get::<Pose>(entity)
                .ok_or_else(|| Error("missing camera transform".into()))?;
            let mut local = *pose;
            local.translation = live_parent_model(w, entity)?
                .inverse()
                .transform_point3(Vec3::from_array(camera.eye))
                .to_array();
            previous.insert(Pose::KEY.into(), Some(encode(pose)?));
            next.insert(Pose::KEY.into(), Some(encode(&local)?));
        }
        self.edit(
            app,
            Patch {
                path,
                change: 0,
                before: Some(previous),
                after: Some(next),
            },
            commit,
        )
    }

    /// Snapshot the mounted descendants of this placement only. A child Level
    /// owns a separate document even when its root is parented to this entity.
    pub fn subtree(&mut self, app: &Application, id: u32) -> Result<Vec<Record>> {
        use falx_runtime::fileloader::ecs_asset::PersistentId;
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let root = w
            .resolve_instance_path(&[id])
            .ok_or_else(|| Error("missing edit target".into()))?;
        let mut rows = Vec::new();
        for entity in hierarchy::subtree_if(&w.ecs, root, |e| {
            w.ecs
                .get::<PersistentId>(e)
                .is_some_and(|source| w.resolve_instance_path(&[source.0]) == Some(e))
        }) {
            self.remember_entity_model(app, w.ecs.get::<PersistentId>(entity).unwrap().0)?;
            rows.push(Record::capture(&w.ecs, entity)?);
        }
        Ok(rows)
    }

    pub fn delete(&mut self, app: &mut Application, path: Vec<u32>) -> Result<()> {
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let entity = w
            .resolve_instance_path(&path)
            .ok_or_else(|| Error("missing delete target".into()))?;
        self.row(app, path, Record::capture(&w.ecs, entity)?, false)
    }

    pub fn transform(
        &mut self,
        app: &mut Application,
        path: Vec<u32>,
        value: Pose,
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
            .get::<Pose>(e)
            .ok_or_else(|| Error("missing transform".into()))?;
        if *old == value {
            if commit {
                self.commit_gesture();
            }
            return Ok(());
        }
        use falx_runtime::fileloader::ecs_asset::{decode, encode};
        let mut before = BTreeMap::from([(Pose::KEY.into(), Some(encode(old)?))]);
        let mut after = BTreeMap::from([(Pose::KEY.into(), Some(encode(&value)?))]);
        if w.ecs.get::<falx_runtime::scene::Camera>(e).is_some()
            && let Some(data) = (registry().get(CameraToml::KEY)?.read)(&w.ecs, e)?
        {
            let mut camera = decode::<CameraToml>(&data)?;
            move_camera(&mut camera, live_parent_model(w, e)?, *old, value)?;
            before.insert(CameraToml::KEY.into(), Some(data));
            after.insert(CameraToml::KEY.into(), Some(encode(&camera)?));
        }
        self.edit(
            app,
            Patch {
                path,
                change: 0,
                before: Some(before),
                after: Some(after),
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
            self.undo.push(Batch {
                rows: vec![g],
                ..Default::default()
            });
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
    /// A subtree operation is one command. Restore earlier rows if a later
    /// command fails, and never expose a partially completed undo entry.
    pub fn group<T>(
        &mut self,
        app: &mut Application,
        f: impl FnOnce(&mut Self, &mut Application) -> Result<T>,
    ) -> Result<T> {
        self.commit_gesture();
        let start = self.undo.len();
        let redo = std::mem::take(&mut self.redo);
        let result = f(self, app);
        let batch: Vec<_> = self.undo.drain(start..).flat_map(|b| b.rows).collect();
        if result.is_err() {
            for p in batch.iter().rev() {
                self.apply(app, p.inverse())?;
            }
            self.redo = redo;
        } else if batch.is_empty() {
            self.redo = redo;
        } else {
            self.undo.push(Batch {
                rows: batch,
                ..Default::default()
            });
        }
        result
    }

    fn replay(&mut self, app: &mut Application, changes: Vec<Patch>) -> Result<()> {
        for (index, patch) in changes.iter().enumerate() {
            if let Err(error) = self.apply(app, patch.clone()) {
                for applied in changes[..index].iter().rev() {
                    self.apply(app, applied.inverse())?;
                }
                return Err(error);
            }
        }
        Ok(())
    }

    pub fn undo(&mut self, app: &mut Application) -> Result<()> {
        self.history(app, None, false)
    }
    pub fn redo(&mut self, app: &mut Application) -> Result<()> {
        self.history(app, None, true)
    }

    pub fn set_post_process(
        &mut self,
        app: &mut Application,
        editor: &mut Editor,
        value: RenderQualitySettings,
    ) -> Result<()> {
        self.live(app)?;
        let project = &editor.project;
        let old = project.settings.post_process;
        if old == value {
            return app.set_post_process(self.world, value, editor.post_process_bypass);
        }
        let mut settings = project.settings.clone();
        settings.post_process = value;
        let original = project.files.get(PostEdit::PATH);
        let bytes = settings.with_post_process_bytes(original.map(Vec::as_slice))?;
        let edit = Box::new(PostEdit {
            before: (old, original.cloned()),
            after: (value, Some(bytes)),
        });
        edit.apply(app, self.world, editor, true)?;
        self.commit_gesture();
        self.undo.push(Batch {
            post: Some(edit),
            ..Default::default()
        });
        self.redo.clear();
        Ok(())
    }

    #[cfg(any(test, target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn push_material_edit(&mut self, edit: MaterialEdit) {
        self.commit_gesture();
        self.undo.push(Batch {
            material: Some(Box::new(edit)),
            ..Default::default()
        });
        self.redo.clear();
    }

    pub fn history(
        &mut self,
        app: &mut Application,
        mut editor: Option<&mut Editor>,
        redo: bool,
    ) -> Result<()> {
        self.commit_gesture();
        let Some(batch) = (if redo {
            self.redo.last()
        } else {
            self.undo.last()
        }) else {
            return Ok(());
        };
        if let Some(sun) = &batch.sun {
            self.live(app)?;
            let ed = editor
                .as_deref_mut()
                .ok_or_else(|| Error("missing project history".into()))?;
            sun.apply(ed, redo)?;
            self.sun_version += 1;
        }
        if let Some(post) = &batch.post {
            self.live(app)?;
            let ed = editor
                .as_deref_mut()
                .ok_or_else(|| Error("missing project history".into()))?;
            post.apply(app, self.world, ed, redo)?;
        }
        if batch.material.is_some() {
            self.live(app)?;
            ensure(editor.is_some(), "missing project history")?;
        }
        let prepared = if batch.volumes.is_empty() {
            None
        } else {
            self.live(app)?;
            let ed = editor
                .as_deref_mut()
                .ok_or_else(|| Error("missing project history".into()))?;
            Some(ed.prepare_volumes(&batch.volumes, redo)?)
        };
        let rows = if redo {
            batch.rows.clone()
        } else {
            batch.rows.iter().rev().map(Patch::inverse).collect()
        };
        self.replay(app, rows)?;
        let (from, to) = if redo {
            (&mut self.redo, &mut self.undo)
        } else {
            (&mut self.undo, &mut self.redo)
        };
        let mut batch = from.pop().unwrap();
        if let Some(mat_edit) = batch.material.as_deref_mut() {
            let ed = editor
                .as_deref_mut()
                .ok_or_else(|| Error("missing project history".into()))?;
            if let Err(err) = mat_edit.apply(app, ed) {
                from.push(batch);
                return Err(err);
            }
        }
        if let (Some(ed), Some(index)) = (editor, prepared) {
            ed.install_volumes(app, index, &batch.volumes, redo);
        }
        to.push(batch);
        Ok(())
    }

    /// A repair can change several assets and a declaration in one undo step.
    pub fn volume_edit(
        &mut self,
        app: &mut Application,
        editor: &mut Editor,
        changes: Vec<volume::Change>,
        scene: Option<volume::SceneEdit>,
        commit: bool,
    ) -> Result<()> {
        self.live(app)?;
        ensure(changes.is_empty() || commit, "asset edits require commit")?;
        let index = if changes.is_empty() {
            None
        } else {
            ensure(self.gesture.is_none(), "finish active gesture first")?;
            Some(editor.prepare_volumes(&changes, true)?)
        };
        let start = self.undo.len();
        if let Some(mut scene) = scene {
            scene.canonicalize()?;
            let w = &app.worlds[&self.world];
            let entity = w
                .resolve_instance_path(&scene.path)
                .ok_or_else(|| Error("edit target is not mounted".into()))?;
            let before = scene
                .components
                .keys()
                .map(|k| Ok((k.clone(), (registry().get(k)?.read)(&w.ecs, entity)?)))
                .collect::<Result<Fields>>()?;
            self.edit(
                app,
                Patch {
                    path: scene.path,
                    change: 0,
                    before: Some(before),
                    after: Some(scene.components),
                },
                commit,
            )?;
        }
        if let Some(index) = index {
            editor.install_volumes(app, index, &changes, true);
            if self.undo.len() == start {
                self.undo.push(Batch::default());
            }
            self.undo.last_mut().unwrap().volumes = changes;
            self.redo.clear();
        }
        Ok(())
    }

    pub fn volume_context(&self, editor: &Editor) -> Result<Value> {
        let patches = self.dirty.values().collect::<Vec<_>>();
        let pending = editor.pending_volumes()?;
        let token = hex_encode(&sha256(
            &serde_json::to_vec(&(&self.base, self.instance.0, self.serial, &pending))
                .map_err(|e| Error(e.to_string()))?,
        ));
        Ok(
            json!({"project_id":self.base.project_id,"revision":self.base.revision,"map":self.base.map,
            "patches":patches,"files":pending.files,"deleted":pending.deleted,"token":token}),
        )
    }

    pub fn cancel_volume(&mut self, app: &mut Application, path: &[u32]) -> Result<()> {
        if self.gesture.as_ref().is_some_and(|p| {
            p.path == path
                && p.after
                    .as_ref()
                    .is_some_and(|f| f.keys().all(|key| volume::is_component(key)))
        }) {
            self.cancel(app)?;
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
    model: Option<Arc<MeshDefinition>>,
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
                Level, Lightmap, PlanarReflection, WorldTransform, components::MeshRendererSpec,
            },
        };
        let Self {
            edit,
            model,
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
                    if key == MeshRenderer::KEY {
                        let spec = decode::<MeshRendererSpec>(v)?;
                        let definition =
                            model.as_ref().ok_or_else(|| Error("missing mesh".into()))?;
                        definition.validate_renderer("edit", id, &spec)?;
                        mesh = Some(spec);
                    }
                    if key == Lightmap::KEY {
                        decode::<Lightmap>(v)?.validate()?;
                    }
                    if key == PlanarReflection::KEY {
                        decode::<PlanarReflection>(v)?.validate()?;
                    }
                    if key == Pose::KEY {
                        ensure(decode::<Pose>(v)?.valid(), "invalid transform")?;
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
                        if let Some(child) = target {
                            hierarchy::validate_parent(&w.ecs, child, dest)?;
                        }
                        parent = Some(dest);
                    }
                } else {
                    ensure(
                        ![Hierarchy::KEY, Pose::KEY, Name::KEY].contains(&key.as_str()),
                        "required component",
                    )?;
                }
            }
        }
        if let Some(fields) = &edit.after
            && let Some(definition) = &model
            && mesh.is_none()
            && !fields.contains_key(MeshRenderer::KEY)
            && let Some(e) = target
            && let Some(renderer) = w.ecs.get::<MeshRenderer>(e)
        {
            let spec = renderer.project(w.ecs.resource::<MeshDescriptors>())?;
            definition.validate_renderer("edit", id, &spec)?;
            mesh = Some(spec);
        }
        if let Some(definition) = &model
            && let Some(fields) = &edit.after
        {
            let instance = match fields.get(LodSpec::KEY) {
                Some(v) => v.as_ref().map(decode::<LodSpec>).transpose()?,
                None => target.and_then(|e| w.ecs.get::<LodSpec>(e)).cloned(),
            };
            if let Some(lod) = instance {
                lod.validate()?;
                ensure(
                    lod.levels.is_empty() || lod.levels.len() == definition.levels.len(),
                    "LOD threshold count must match the model",
                )?;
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
                if key == MeshRenderer::KEY && mesh.is_some() {
                    continue;
                }
                let desc = registry().get(&key)?;
                if let Some(v) = v {
                    (desc.insert)(&mut w.ecs, entity, &v)?;
                } else {
                    (desc.remove)(&mut w.ecs, entity);
                }
            }
            if let Some(spec) = mesh
                && let Some(definition) = model
            {
                let lod = w.ecs.get::<LodSpec>(entity).cloned();
                falx_runtime::scene::streaming::install_source_model(
                    &mut w.ecs,
                    entity,
                    &definition,
                    spec,
                    lod.as_ref(),
                )?;
            }
            world_events::invalidate(&mut w.ecs, entity);
            if let Some(parent) = parent {
                hierarchy::apply_source_order(&mut w.ecs, entity, parent)?;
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

    /// Rotate existing order keys only within the affected range. Cold Cells
    /// keep their reserved keys. A move into a new parent also gets a fresh key.
    pub fn move_to(
        &mut self,
        app: &mut Application,
        id: u32,
        parent: Option<u32>,
        before: u32,
        last: u32,
    ) -> Result<()> {
        self.live(app)?;
        let w = &app.worlds[&self.world];
        let current = w
            .resolve_instance_path(&[id])
            .and_then(|e| w.ecs.get::<Hierarchy>(e))
            .ok_or_else(|| Error("missing hierarchy target".into()))?;
        let mut hole = if current.parent == parent {
            current.order
        } else {
            last
        };
        let mut siblings: Vec<_> = w
            .iter_edit_instances()
            .filter_map(|(key, entity)| {
                let h = w.ecs.get::<Hierarchy>(entity)?;
                (key != id
                    && h.parent == parent
                    && (before.min(hole)..before.max(hole)).contains(&h.order))
                .then_some((h.order, key))
            })
            .collect();
        siblings.sort_unstable();
        if before < hole {
            siblings.reverse();
        }
        self.group(app, |tx, app| {
            // Stage the move (including cycle and transform checks) first.
            let order = siblings.last().map_or(hole, |s| s.0);
            tx.reparent(app, vec![id], parent, order)?;
            for (old_order, sibling) in siblings {
                tx.component(app, vec![sibling], Hierarchy::KEY, true, |field| {
                    *field = Some(falx_runtime::fileloader::ecs_asset::encode(&Hierarchy {
                        parent,
                        order: hole,
                    })?);
                    Ok(())
                })?;
                hole = old_order;
            }
            Ok(())
        })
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
        if h.parent == parent {
            return self.component(app, path, Hierarchy::KEY, true, |field| {
                *field = Some(falx_runtime::fileloader::ecs_asset::encode(&Hierarchy {
                    parent,
                    order,
                })?);
                Ok(())
            });
        }
        let local = w.ecs.get::<Pose>(e).ok_or_else(missing)?;
        let mut dest = path[..path.len() - 1].to_vec();
        dest.extend(parent);
        let new_parent = if dest.is_empty() {
            None
        } else {
            Some(w.resolve_instance_path(&dest).ok_or_else(missing)?)
        };
        let pose = hierarchy::reparent_pose(&w.ecs, e, new_parent)?;
        let fields = |h: &Hierarchy, local: &Pose| -> Result<_> {
            use falx_runtime::fileloader::ecs_asset::encode;
            Ok(Some(BTreeMap::from([
                (Hierarchy::KEY.into(), Some(encode(h)?)),
                (Pose::KEY.into(), Some(encode(local)?)),
            ])))
        };
        let before = fields(h, local)?;
        let after = fields(&Hierarchy { parent, order }, &pose)?;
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
    use falx_runtime::scene::{Parent, World};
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
    fn model_edits_order_and_undo_share_the_play_snapshot() {
        let project = DirectoryProject::new("MapTest");
        let id = WorldId(1);
        let mut app = Application::default();
        let mut world = World::new(id);
        world.set_root_scene_uid(project.active_scene);
        app.worlds.insert(id, world);
        let base = MapRequest {
            project_id: "p".into(),
            revision: "v".into(),
            map: project.active_scene,
            platform: CookPlatform::Pc,
            purpose: Purpose::Edit,
            patches: vec![],
        };
        let mut tx = EditorChanges::attach(&app, id, base, false).unwrap();
        let mesh = builtin_uids::cube_mesh();
        let model = project.model(mesh).unwrap().unwrap();
        let slot = model.slots[0].id.clone();
        tx.remember_model(model);
        for key in 1..=3 {
            let mut row = Editor::create_entity_record(&project, key, "cube", None, None).unwrap();
            row.put(Hierarchy {
                parent: None,
                order: key * 100,
            });
            tx.row(&mut app, vec![key], row, true).unwrap();
        }
        let get_order = |app: &Application, key| {
            let w = &app.worlds[&id];
            w.ecs
                .get::<Hierarchy>(w.source_id_to_entity[&key])
                .unwrap()
                .order
        };
        tx.move_to(&mut app, 3, None, 100, 310).unwrap();
        assert_eq!([1, 2, 3].map(|key| get_order(&app, key)), [200, 300, 100]);
        tx.undo(&mut app).unwrap();
        assert_eq!([1, 2, 3].map(|key| get_order(&app, key)), [100, 200, 300]);
        tx.redo(&mut app).unwrap();
        let material = AssetUid::generate(52, 98);
        tx.set_material(&mut app, 1, 0, Some(material)).unwrap();
        let snapshot = tx.play_request().unwrap();
        assert_eq!(snapshot.patches.len(), 3);
        let data = snapshot.patches[0].after.as_ref().unwrap()[MeshRendererToml::KEY]
            .as_ref()
            .unwrap();
        assert_eq!(data["mesh"], json!(mesh));
        assert_eq!(data["material_overrides"][0]["slot"], slot);
        assert_eq!(data["material_overrides"][0]["material"], json!(material));
        let rows = tx.subtree(&app, 1).unwrap();
        assert_eq!(rows.len(), 1);
        tx.row(&mut app, vec![1], rows[0].clone(), false).unwrap();
        tx.undo(&mut app).unwrap();
        let restored = tx.subtree(&app, 1).unwrap();
        assert_eq!(
            restored[0]
                .require::<MeshRendererToml>()
                .unwrap()
                .material_overrides[0]
                .material,
            material
        );
    }

    #[test]
    fn physics_drag_cancel_and_model_fit_preserve_the_play_patch_and_undo_once() {
        use falx_runtime::{
            fileloader::ecs_asset::PersistentId,
            physics::{Collider, RigidBody},
        };
        let id = WorldId(1);
        let map = AssetUid::generate(52, 991);
        let mut app = Application::default();
        let mut world = World::new(id);
        world.set_root_scene_uid(map);
        let original = Collider {
            mask: 0x8000_0000,
            sensor: true,
            ..Default::default()
        };
        let e = world
            .ecs
            .spawn((
                PersistentId(7),
                Pose::default(),
                original,
                RigidBody::default(),
            ))
            .id();
        world.source_id_to_entity.insert(7, e);
        app.worlds.insert(id, world);
        let mut tx = EditorChanges::attach(
            &app,
            id,
            MapRequest {
                project_id: "physics".into(),
                revision: "r".into(),
                map,
                platform: CookPlatform::Web,
                purpose: Purpose::Edit,
                patches: vec![],
            },
            false,
        )
        .unwrap();
        let change = |tx: &mut EditorChanges, app: &mut Application, x: f32, commit| {
            tx.component(app, vec![7], "falx.collider", commit, |value| {
                let data = value.as_mut().unwrap();
                data["size"] = json!([x, 2, 3]);
                data["offset"] = json!([0, x, 0]);
                Ok(())
            })
            .unwrap();
        };
        let read = |app: &Application| *app.worlds[&id].ecs.get::<Collider>(e).unwrap();
        change(&mut tx, &mut app, 3., false);
        assert_eq!(read(&app).offset[1], 3.);
        tx.cancel(&mut app).unwrap();
        assert_eq!(read(&app), original);
        assert!(!tx.dirty());
        assert_eq!(tx.undo_len(), 0);
        change(&mut tx, &mut app, 4., false);
        change(&mut tx, &mut app, 5., false);
        change(&mut tx, &mut app, 5., true);
        assert_eq!(tx.undo_len(), 1);
        let fit = read(&app);
        assert_eq!(fit.size, [5., 2., 3.]);
        assert_eq!(fit.offset, [0., 5., 0.]);
        assert!(fit.sensor && fit.mask == original.mask);
        let play = tx.play_request().unwrap();
        let fields = play.patches[0].after.as_ref().unwrap();
        assert_eq!(fields.len(), 1);
        assert_eq!(
            fields["falx.collider"].as_ref().unwrap()["mask"],
            original.mask
        );
        tx.undo(&mut app).unwrap();
        assert_eq!(read(&app), original);
        assert!(!tx.dirty());
        tx.redo(&mut app).unwrap();
        assert_eq!(read(&app), fit);
    }

    #[test]
    fn attachment_patches_preserve_renderer_and_each_other_in_play_and_undo() {
        use falx_runtime::{
            fileloader::ecs_asset::PersistentId,
            scene::{Lightmap, PlanarReflection},
        };
        let id = WorldId(1);
        let map = AssetUid::generate(52, 9);
        let mut app = Application::default();
        let mut w = World::new(id);
        w.set_root_scene_uid(map);
        let e = w.ecs.spawn((PersistentId(1), Pose::default())).id();
        w.source_id_to_entity.insert(1, e);
        MeshRenderer::install_geometry(
            &mut w.ecs,
            e,
            MeshRendererToml::new(builtin_uids::cube_mesh()),
        )
        .unwrap();
        let handle = w.ecs.get::<MeshRenderer>(e).unwrap().handle();
        app.worlds.insert(id, w);
        let mut tx = EditorChanges::attach(
            &app,
            id,
            MapRequest {
                project_id: "p".into(),
                revision: "v".into(),
                map,
                platform: CookPlatform::Pc,
                purpose: Purpose::Edit,
                patches: vec![],
            },
            false,
        )
        .unwrap();
        let set = |tx: &mut EditorChanges, app: &mut Application, key: &str, value| {
            tx.component(app, vec![1], key, true, |v| {
                *v = value;
                Ok(())
            })
        };
        let texture = AssetUid::generate(52, 42);
        let chart = json!({"texture":texture,"uv_transform":[1,1,0,0],"scale":1,"dual_state":true});
        assert!(
            set(
                &mut tx,
                &mut app,
                PlanarReflection::KEY,
                Some(json!({"plane":[0,0,0,0]}))
            )
            .is_err()
        );
        assert!(!tx.dirty());
        set(&mut tx, &mut app, Lightmap::KEY, Some(chart)).unwrap();
        set(
            &mut tx,
            &mut app,
            PlanarReflection::KEY,
            Some(json!({"plane":[0,1,0,0]})),
        )
        .unwrap();
        for key in [Lightmap::KEY, PlanarReflection::KEY] {
            set(&mut tx, &mut app, key, None).unwrap();
            assert!(
                (registry().get(key).unwrap().read)(&app.worlds[&id].ecs, e)
                    .unwrap()
                    .is_none()
            );
            tx.undo(&mut app).unwrap();
            let snapshot = tx.play_request().unwrap();
            let patch = snapshot.patches[0].after.as_ref().unwrap();
            assert_eq!(patch.len(), 2);
            assert_eq!(
                patch[Lightmap::KEY].as_ref().unwrap()["texture"],
                json!(texture)
            );
            assert!(patch[PlanarReflection::KEY].is_some());
            assert_eq!(
                app.worlds[&id].ecs.get::<MeshRenderer>(e).unwrap().handle(),
                handle
            );
        }
    }

    #[test]
    fn hierarchy_subtree_follows_sparse_sibling_moves_and_undo() {
        let id = WorldId(1);
        let map = AssetUid::generate(52, 9);
        let mut app = Application::default();
        let mut w = World::new(id);
        w.set_root_scene_uid(map);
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
        for (key, parent, order) in [
            (1, None, 0),
            (2, Some(1), 10),
            (3, Some(1), 40),
            (4, Some(2), 6),
        ] {
            let mut row = Record::new(key);
            row.put(Name(key.to_string()));
            row.put(Hierarchy { parent, order });
            row.put(Pose::default());
            tx.row(&mut app, vec![key], row, true).unwrap();
        }
        let order = |tx: &mut EditorChanges, app: &Application| {
            tx.subtree(app, 1)
                .unwrap()
                .into_iter()
                .map(|row| row.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(&mut tx, &app), [1, 2, 4, 3]);
        tx.move_to(&mut app, 3, Some(1), 10, 50).unwrap();
        assert_eq!(order(&mut tx, &app), [1, 3, 2, 4]);
        tx.undo(&mut app).unwrap();
        assert_eq!(order(&mut tx, &app), [1, 2, 4, 3]);
        tx.redo(&mut app).unwrap();
        let before = tx.play_request().unwrap().ticket().unwrap();
        assert!(tx.reparent(&mut app, vec![1], Some(4), 0).is_err());
        assert_eq!(tx.play_request().unwrap().ticket().unwrap(), before);
        assert_eq!(order(&mut tx, &app), [1, 3, 2, 4]);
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
                Pose {
                    translation: [10., 0., 0.],
                    ..Default::default()
                },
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
                Pose {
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
        let original = Pose {
            rotation: [0.3, -0.4, 0.6],
            scale: [1., 3., 2.],
            ..Default::default()
        };
        row.put(original);
        row.put(Visibility(true));
        tx.row(&mut app, vec![2], row.clone(), true).unwrap();
        tx.reparent(&mut app, vec![2], Some(1), 1).unwrap();
        let child = app.worlds[&id].source_id_to_entity[&2];
        assert_eq!(
            app.worlds[&id].ecs.get::<Parent>(child).unwrap().parent(),
            e
        );
        let ecs = &app.worlds[&id].ecs;
        let local = *ecs.get::<Pose>(child).unwrap();
        assert_eq!(local.translation, [-10., 0., 0.]);
        let world_pose = ecs.get::<Pose>(e).unwrap().matrices().0 * local.matrices().0;
        assert!(world_pose.abs_diff_eq(original.matrices().0, 1e-5));
        assert!(tx.reparent(&mut app, vec![1], Some(2), 0).is_err());
        tx.undo(&mut app).unwrap();
        assert!(app.worlds[&id].ecs.get::<Parent>(child).is_none());
        assert_eq!(app.worlds[&id].ecs.get::<Pose>(child), Some(&original));
        tx.redo(&mut app).unwrap();
        assert_eq!(app.worlds[&id].ecs.get::<Pose>(child), Some(&local));
        tx.undo(&mut app).unwrap();
        tx.row(&mut app, vec![2], row, false).unwrap();
        assert!(!tx.dirty());
        assert!(!app.worlds[&id].source_id_to_entity.contains_key(&2));
        tx.undo(&mut app).unwrap();
        assert!(tx.dirty());
        app.worlds.insert(id, World::new(id));
        assert!(tx.redo(&mut app).is_err());
    }

    #[test]
    fn map_editor_undo_redo_reverts_and_reapplies_material_edits_and_hot_swaps_gpu() {
        use falx_runtime::fileloader::material_v2::ParamValue;
        use falx_runtime::scene::World;

        let project = DirectoryProject::new("test");
        let mut editor = Editor::new(project);
        let mat_uid = editor.create_material("/assets/materials", "undo_mat").unwrap();
        let child_uid = editor
            .create_material_instance("/assets/materials", "undo_child", mat_uid)
            .unwrap();

        let mut app = Application::default();
        let id = WorldId(1);
        let map = editor.project.active_scene;
        let mut w = World::new(id);
        w.set_root_scene_uid(map);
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

        // Commit a roughness edit on the master material and hand its delta to Map EditorChanges.
        let mut mat_doc = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        let initial_roughness = mat_doc.params.get("roughness").cloned();
        mat_doc
            .params
            .insert("roughness".into(), ParamValue::F32(0.15));
        let before_seq = editor.undo_seq();
        let (cooked, cascade) = editor.update_material_cascade(mat_uid, mat_doc).unwrap();
        let delta = editor.take_last_undo_if_advanced(before_seq).unwrap();
        app.install_streamed_asset(mat_uid, cooked);
        let mut touched = vec![mat_uid];
        for (duid, dc) in cascade {
            touched.push(duid);
            app.install_streamed_asset(duid, dc);
        }
        tx.push_material_edit(MaterialEdit {
            uids: touched,
            delta: Some(delta),
        });
        assert_eq!(tx.undo_len(), 1);
        assert_eq!(tx.redo.len(), 0);

        // Undo must revert authoring file AND hot-swap both master & child in Application::assets!
        tx.history(&mut app, Some(&mut editor), false).unwrap();
        assert_eq!(tx.undo_len(), 0);
        assert_eq!(tx.redo.len(), 1);
        let mat_after_undo = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        assert_eq!(mat_after_undo.params.get("roughness").cloned(), initial_roughness);
        let (_, gpu_child_undo) = app.assets.get_material_by_uid(child_uid).unwrap();
        assert_eq!(gpu_child_undo.params.get("roughness").cloned(), initial_roughness);

        // Redo must re-apply roughness=0.15 AND hot-swap both master & child back!
        tx.history(&mut app, Some(&mut editor), true).unwrap();
        assert_eq!(tx.undo_len(), 1);
        assert_eq!(tx.redo.len(), 0);
        let mat_after_redo = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        assert_eq!(
            mat_after_redo.params.get("roughness"),
            Some(&ParamValue::F32(0.15))
        );
        let (_, gpu_child_redo) = app.assets.get_material_by_uid(child_uid).unwrap();
        assert_eq!(
            gpu_child_redo.params.get("roughness"),
            Some(&ParamValue::F32(0.15))
        );
    }
}
