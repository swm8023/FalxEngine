pub mod animation_graph;
pub mod editor_changes;
pub mod map_session;
pub mod physics_debug;
mod scene_change;
mod streaming_commands;
pub mod volume;
pub mod world_events;

use crate::asset_ops;
use crate::project::{DirectoryProject, new_renderer};
use falx_build::{
    material_v2::MaterialTomlV2,
    meta::{CookPlatform, TextureMeta},
    project::{
        AnimatorToml, CameraToml, EnvironmentToml, LightToml, MeshRendererToml, ProjectManifest,
        RenderSettings, SceneTemplate, SceneToml,
    },
    registry::{AssetRecord, AssetRegistry},
};
use falx_runtime::{
    fileloader::{
        cooked::{CellId, CookedAsset, LightKind},
        ecs_asset::{FalxComponent, Record},
        uid::{AssetUid, ResourceKind, builtin_uids},
    },
    foundation::{
        CameraPose, Error, Result,
        binary::{hex_encode, sha256},
        ensure,
        math::{Mat4, Vec3},
    },
    render::{LightingPath, RenderQualitySettings},
    scene::{
        Name, Pose, TransformAnimator, Visibility,
        components::{Behaviors, CellBox, CellBoxMode, Hierarchy, registry},
    },
};
use scene_change::SceneChange;
use serde::Serialize;
use serde_json::{Value, json};
use streaming_commands::{EditStreaming, EvictUnused, MountEditWorld, StreamingEdit};

pub(crate) const RENDER_SETTINGS_PATH: &str = "settings/render.toml";

fn row_mut(scene: &mut SceneToml, id: u32) -> Result<&mut Record> {
    scene
        .entities
        .iter_mut()
        .find(|e| e.id == id)
        .ok_or_else(|| Error(format!("entity {id} not found")))
}
fn allocate(scene: &mut SceneToml) -> Result<u32> {
    let id = scene.next_id;
    scene.next_id = id
        .checked_add(1)
        .ok_or_else(|| Error("entity id exhausted".into()))?;
    Ok(id)
}
fn parent_id(r: &Record) -> Option<u32> {
    r.components[Hierarchy::KEY]["parent"]
        .as_u64()
        .map(|id| id as u32)
}
fn renumber(scene: &mut SceneToml) {
    let mut counts = BTreeMap::new();
    for row in &mut scene.entities {
        let parent = parent_id(row);
        let order = counts.entry(parent).or_insert(0);
        row.put(Hierarchy {
            parent,
            order: *order,
        });
        *order += 1;
    }
}
fn behavior_source(project: &DirectoryProject, uid: AssetUid) -> Result<&str> {
    let record = project
        .registry
        .get(uid)
        .filter(|r| r.kind == ResourceKind::Behavior)
        .ok_or_else(|| Error(format!("missing behavior {uid}")))?;
    let path = &record.source_file;
    std::str::from_utf8(
        project
            .files
            .get(path)
            .ok_or_else(|| Error(format!("missing {path}")))?,
    )
    .map_err(|e| Error(format!("{path}: {e}")))
}

pub(crate) fn validate_renderer_edit(
    project: &DirectoryProject,
    id: u32,
    value: &mut Value,
    replacing_model: bool,
) -> Result<()> {
    let mut renderer = falx_runtime::fileloader::ecs_asset::decode::<MeshRendererToml>(value)?;
    if renderer.mesh.is_nil() {
        return Ok(());
    }
    let model = project
        .model(renderer.mesh)?
        .ok_or_else(|| Error(format!("missing model {}", renderer.mesh)))?;
    if replacing_model {
        // Keep only assignments the new model can use. Replacing the model and
        // dropping incompatible slots form a single reversible scene edit.
        renderer.material_overrides.retain(|item| match item.lod {
            Some(lod) => model
                .levels
                .get(lod as usize)
                .is_some_and(|level| level.ranges.contains(&item.slot)),
            None => model.slots.iter().any(|slot| slot.id == item.slot),
        });
        value["material_overrides"] = json!(renderer.material_overrides);
    }
    for item in &renderer.material_overrides {
        crate::asset_ops::validate_surface_material_for_mesh(project, item.material)?;
    }
    model.validate_renderer("edit", id, &renderer)
}

fn inspector_snapshot(project: &DirectoryProject, scene: &SceneToml) -> Result<Value> {
    let mut entities = vec![];
    let mut models = BTreeMap::new();
    for r in &scene.entities {
        if let Some(renderer) = r.read::<MeshRendererToml>()?
            && !renderer.mesh.is_nil()
            && let std::collections::btree_map::Entry::Vacant(entry) = models.entry(renderer.mesh)
            && let Some(model) = project.model(renderer.mesh)?
        {
            entry.insert(model);
        }
        let h = r.require::<Hierarchy>()?;
        let pose = r.require::<Pose>()?;
        let mut v = json!({"id":r.id,"parent":h.parent,"order":h.order,"name":r.require::<Name>()?.0,
            "position":pose.translation,"rotation":pose.rotation,"scale":pose.scale,"visible":r.read::<Visibility>()?.is_none_or(|v|v.0),"components":r.components});
        for (key, data) in &r.components {
            if let Some(field) = key.strip_prefix("falx.")
                && !v.as_object().unwrap().contains_key(field)
            {
                let mut item = data.clone();
                item.as_object_mut().unwrap().remove("version");
                v[field] = item;
            }
        }
        if let Some(list) = r.read::<Behaviors>()? {
            for b in list.bindings {
                if let Err(err) = behavior_source(project, b.behavior)
                    .and_then(|src| falx_runtime::gameplay::properties::resolve(src, &b.overrides))
                {
                    v["bindingErrors"][b.key.to_string()] = json!(err.0);
                }
            }
        }
        entities.push(v);
    }
    Ok(
        json!({"uid":scene.uid,"name":scene.name,"entities":entities,"models":models,"diagnostic":scene.check_refs().err().map(|e|e.0)}),
    )
}

use std::collections::{BTreeMap, VecDeque};

// Camera poses are authored in world space, whereas gizmos edit a local TRS.
fn parent_model(entities: &[Record], mut parent: Option<u32>) -> Result<Mat4> {
    let mut model = Mat4::IDENTITY;
    let mut depth = 0;
    while let Some(id) = parent {
        depth += 1;
        ensure(depth <= entities.len(), "cycle in camera hierarchy")?;
        let e = entities
            .iter()
            .find(|e| e.id == id)
            .ok_or_else(|| Error("missing camera parent".into()))?;
        let local = e.require::<Pose>()?;
        model = local.matrices().0 * model;
        parent = parent_id(e);
    }
    Ok(model)
}

fn move_camera(camera: &mut CameraToml, parent: Mat4, pose: Pose, transform: Pose) -> Result<()> {
    let delta = Vec3::from_array(transform.translation) - Vec3::from_array(pose.translation);
    let eye = Vec3::from_array(camera.eye);
    let mut direction = Vec3::from_array(camera.look_at) - eye;
    if pose.rotation != transform.rotation {
        let basis = |rotation| {
            parent
                * Pose {
                    rotation,
                    ..Default::default()
                }
                .matrices()
                .0
        };
        let turn = basis(transform.rotation) * basis(pose.rotation).inverse();
        direction = turn.transform_vector3(direction).normalize() * direction.length();
    }
    let eye = eye + parent.transform_vector3(delta);
    camera.eye = eye.to_array();
    camera.look_at = (eye + direction).to_array();
    validate_camera(camera)
}

fn validate_camera(camera: &CameraToml) -> Result<()> {
    let pose = CameraPose {
        eye: camera.eye,
        look_at: camera.look_at,
        fov_y: camera.fov_y,
        near: camera.near,
        far: camera.far,
    };
    ensure(pose.valid(), "invalid camera pose")?;
    ensure(
        camera.exposure.is_finite() && camera.exposure > 0.,
        "invalid exposure",
    )
}

#[derive(Clone, Debug, Serialize)]
pub struct PendingFileSync {
    pub writes: Vec<String>,
    pub deletes: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingFileSnapshot {
    pub uid: String,
    pub kind: String,
    pub stage: String,
    pub target: &'static str,
    pub version: Option<String>,
    pub last_active_frame: u64,
    pub cpu_bytes: u64,
    pub vram_bytes: u64,
    pub in_operation: bool,
    pub owners: Vec<String>,
    pub required: bool,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingBudgetSnapshot {
    pub operation_total: usize,
    pub operation_ready: usize,
    pub files: Vec<StreamingFileSnapshot>,
    pub cpu_bytes: u64,
    pub soft_cpu_bytes: u64,
    pub hard_cpu_bytes: u64,
    pub vram_bytes: u64,
    pub soft_vram_bytes: u64,
    pub hard_vram_bytes: u64,
    pub active_leases: usize,
    pub grace_count: usize,
    pub failed_count: usize,
    pub required_failed_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingCellSnapshot {
    pub cell_id: u32,
    pub label: String,
    pub bucket_range: f32,
    pub always_loaded: bool,
    pub is_manual: bool,
    pub status: falx_runtime::scene::CellStatus,
    pub failure: Option<String>,
    pub manual_pin_count: u16,
    pub force_unloaded: bool,
    pub last_distance: f32,
    pub load_range: f32,
    pub unload_range: f32,
    pub entity_count: u32,
    pub estimated_gpu_bytes: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingDataLayerSnapshot {
    pub id: u16,
    pub name: String,
    pub active: bool,
    pub default_active: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingGroupSnapshot {
    pub group_id: u32,
    pub parent_group_id: Option<u32>,
    pub is_split: bool,
    pub self_ready: bool,
    pub ready_children: u16,
    pub total_children: u16,
    pub manual_pin_count: u16,
    pub wants_proxy_reload: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingLevelSnapshot {
    pub path: String,
    pub name: String,
    pub scene: AssetUid,
    pub requested: bool,
    pub mounted: bool,
    pub active: bool,
    pub loads: u32,
    pub pins: u32,
    pub hard_ready: usize,
    pub hard_total: usize,
    pub failure: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct MountedEntitySnapshot {
    pub path: String,
    pub parent: String,
    pub name: String,
    pub pinned: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct StreamingSnapshot {
    /// Source entity -> [desired LOD, committed LOD]. Runtime state is not part of scene TOML.
    pub mesh_lods: BTreeMap<u32, [Option<u8>; 2]>,
    pub levels: Vec<StreamingLevelSnapshot>,
    pub mounted_entities: Vec<MountedEntitySnapshot>,
    pub is_partitioned: bool,
    pub camera_streaming_enabled: bool,
    pub load_all_override: bool,
    pub global_radius_scale: f32,
    pub buckets: Vec<f32>,
    pub data_layers: Vec<StreamingDataLayerSnapshot>,
    pub cells: Vec<StreamingCellSnapshot>,
    pub groups: Vec<StreamingGroupSnapshot>,
    pub budget: StreamingBudgetSnapshot,
}

#[derive(Clone)]
pub(crate) struct UndoDelta {
    scene: Option<(SceneChange, String)>,
    manifest: ProjectManifest,
    settings: RenderSettings,
    active_scene: AssetUid,
    full_registry: Option<AssetRegistry>,
    single_record: Option<(AssetUid, AssetRecord)>,
    file_changes: Vec<(String, Option<Vec<u8>>)>,
}

pub struct Editor {
    pub project: DirectoryProject,
    // A dirty source can be demanded again after its last Cell was evicted.
    volume_assets: BTreeMap<AssetUid, falx_build::volume::VolumeAsset>,
    /// Preview-only comparison state. Never written to a project, package or undo delta.
    pub post_process_bypass: bool,
    undo: VecDeque<UndoDelta>,
    redo: Vec<UndoDelta>,
    undo_seq: u64,
    saved_hashes: BTreeMap<String, String>,
    pending_scene_preview: Option<UndoDelta>,
    pending_material_preview: Option<(AssetUid, String, UndoDelta, Option<String>)>,
}

impl Editor {
    pub fn new(project: DirectoryProject) -> Self {
        Self {
            project,
            volume_assets: BTreeMap::new(),
            post_process_bypass: false,
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_seq: 0,
            saved_hashes: BTreeMap::new(),
            pending_scene_preview: None,
            pending_material_preview: None,
        }
    }

    fn flush_pending_previews(&mut self) {
        if let Some(delta) = self.pending_scene_preview.take() {
            self.push_undo(delta);
        }
        if let Some((_, _, delta, _)) = self.pending_material_preview.take() {
            self.push_undo(delta);
        }
    }

    pub fn dirty(&self) -> bool {
        self.project.authoring_hashes() != self.saved_hashes
    }

    /// Mount the entire source file in edit mode. No child scenes or Play Cells
    /// are opened here. Preserve user holds across updates to the same scene.
    pub fn mount_edit_streaming_world(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let mut source = self.project.preview_scene()?;
        source.lighting_path = self.project.settings.lighting_path;
        source.post_process = self.project.settings.post_process;
        app.dispatch(MountEditWorld {
            world_id,
            uid: self.project.active_scene,
            source,
            width,
            height,
        })?;
        app.worlds
            .get_mut(&world_id)
            .ok_or_else(|| Error("missing edit World".into()))?
            .volume_commands()
            .set_registry(self.project.registry.volume.clone())
    }

    pub fn streaming_snapshot(
        &self,
        app: &falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
    ) -> StreamingSnapshot {
        let stats = app.lifecycle.stats();
        use falx_runtime::residency::AssetResidencyState as State;
        use falx_runtime::scene::streaming::demand;
        let active = app.worlds.get(&world_id);
        // Residency is shared. Keep the operation local, but display every World
        // holding the file so that a preview or inactive editor lease is visible.
        let mut owners = BTreeMap::<AssetUid, Vec<String>>::new();
        for world in app.worlds.values() {
            for (uid, paths) in demand::describe(world) {
                owners.entry(uid).or_default().extend(paths);
            }
        }
        let op = active
            .map(|w| demand::scene_progress(&w.ecs, &app.lifecycle))
            .unwrap_or_default();
        let mut files = app
            .lifecycle
            .entries()
            .filter(|e| e.ref_count > 0)
            .map(|e| {
                let stage = match &e.state {
                    State::CpuReady { .. } => "CPU",
                    State::GpuReady { .. } => "GPU",
                    State::Failed { .. } => "失败",
                    State::Fetching { .. } => "读取中",
                    State::Queued { .. } => "排队",
                    State::Decoded => "解码完成",
                    State::Evicting { .. } => "回收中",
                    State::Unloaded => "未加载",
                };
                let failure = match &e.state {
                    State::Failed { message, .. } => Some(message.clone()),
                    _ if e.gpu_refs > 0 => e.gpu_failure.clone(),
                    _ => None,
                };
                StreamingFileSnapshot {
                    uid: e.uid.to_canonical(),
                    kind: format!("{:?}", e.kind),
                    stage: stage.into(),
                    version: match &e.state {
                        State::CpuReady { version } | State::GpuReady { version, .. } => {
                            Some(version.to_string())
                        }
                        _ => None,
                    },
                    last_active_frame: e.last_active_frame,
                    cpu_bytes: e.cpu_bytes,
                    vram_bytes: e.gpu_bytes,
                    in_operation: active
                        .is_some_and(|w| demand::in_operation(&w.ecs, e.uid, e.kind)),
                    target: if e.gpu_refs > 0 { "GPU" } else { "CPU" },
                    owners: owners.remove(&e.uid).unwrap_or_default(),
                    required: e.required,
                    failure,
                }
            })
            .collect::<Vec<_>>();
        files.sort_by(|a, b| {
            b.failure
                .is_some()
                .cmp(&a.failure.is_some())
                .then(a.uid.cmp(&b.uid))
        });
        let budget = StreamingBudgetSnapshot {
            operation_total: op.total,
            operation_ready: op.gpu_ready,
            files,
            cpu_bytes: app.assets.total_cpu_bytes().max(stats.cpu_bytes),
            soft_cpu_bytes: app.lifecycle.budget.soft_cpu_bytes,
            hard_cpu_bytes: app.lifecycle.budget.hard_cpu_bytes,
            vram_bytes: stats.vram_bytes,
            soft_vram_bytes: app.lifecycle.budget.soft_vram_bytes,
            hard_vram_bytes: app.lifecycle.budget.hard_vram_bytes,
            active_leases: stats.active_leases,
            grace_count: stats.grace_count,
            failed_count: stats.failed_count,
            required_failed_count: stats.required_failed_count,
        };
        let Some(world) = app.worlds.get(&world_id) else {
            return StreamingSnapshot {
                mesh_lods: BTreeMap::new(),
                is_partitioned: false,
                camera_streaming_enabled: false,
                load_all_override: false,
                global_radius_scale: 1.0,
                buckets: Vec::new(),
                data_layers: Vec::new(),
                levels: Vec::new(),
                mounted_entities: Vec::new(),
                cells: Vec::new(),
                groups: Vec::new(),
                budget,
            };
        };
        let mesh_lods = world
            .source_id_to_entity
            .iter()
            .filter_map(|(&id, &entity)| {
                let node = world.ecs.get::<falx_runtime::scene::LodState>(entity)?;
                Some((id, [node.target_lod(), node.active_lod()]))
            })
            .collect();
        let Some(state) = world.streaming_state() else {
            return StreamingSnapshot {
                mesh_lods,
                is_partitioned: false,
                camera_streaming_enabled: false,
                load_all_override: false,
                global_radius_scale: 1.0,
                buckets: Vec::new(),
                data_layers: Vec::new(),
                levels: Vec::new(),
                mounted_entities: Vec::new(),
                cells: Vec::new(),
                groups: Vec::new(),
                budget,
            };
        };
        let data_layers = state
            .data_layers()
            .map(|dl| StreamingDataLayerSnapshot {
                id: dl.id,
                name: dl.name.clone(),
                active: state.active_data_layers.contains(&dl.id),
                default_active: dl.default_active,
            })
            .collect();
        use falx_runtime::scene::{
            LevelStatus, Name, StreamRequest, components::LevelSpec,
            streaming::demand::RequiredAssets,
        };
        let mut levels = Vec::new();
        let mut mounted_entities = Vec::new();
        let mut hard = std::collections::HashMap::new();
        let path = |e| {
            world
                .instance_path(e)
                .map(|p| p.iter().map(u32::to_string).collect::<Vec<_>>().join("/"))
        };
        for cell in world.mounted_cells() {
            let Some(owner) = cell.placement else {
                continue;
            };
            let Some(root) = path(owner) else { continue };
            let mut members = cell.source_id_to_entity.iter().collect::<Vec<_>>();
            members.sort_by_key(|(id, _)| **id);
            for (&id, &entity) in members {
                let Some(name) = world.ecs.get::<Name>(entity) else {
                    continue;
                };
                let parent = falx_runtime::scene::hierarchy::parent(&world.ecs, entity)
                    .and_then(path)
                    .unwrap_or_else(|| root.clone());
                mounted_entities.push(MountedEntitySnapshot {
                    path: format!("{root}/{id}"),
                    parent,
                    name: name.0.clone(),
                    pinned: world.stream_request_count(None, StreamRequest::PinEntity(entity)) > 0,
                });
                if let Some(required) = world.ecs.get::<RequiredAssets>(entity) {
                    let counts = hard.entry(owner).or_insert((0usize, 0usize));
                    for (reference, kind) in &required.0 {
                        counts.1 += 1;
                        counts.0 +=
                            usize::from(app.lifecycle.is_cpu_or_gpu_ready(reference.uid(), *kind));
                    }
                }
            }
        }
        let all = world.source_id_to_entity.values().chain(
            world
                .mounted_cells()
                .flat_map(|c| c.source_id_to_entity.values()),
        );
        for &entity in all {
            let Some(level) = world.ecs.get::<LevelSpec>(entity) else {
                continue;
            };
            let Some(path) = path(entity) else { continue };
            let status = world
                .ecs
                .get::<LevelStatus>(entity)
                .cloned()
                .unwrap_or_default();
            let (hard_ready, hard_total) = hard.get(&entity).copied().unwrap_or_default();
            levels.push(StreamingLevelSnapshot {
                path,
                name: world
                    .ecs
                    .get::<Name>(entity)
                    .map(|n| n.0.clone())
                    .unwrap_or_default(),
                scene: level.scene,
                requested: status.requested,
                mounted: status.mounted,
                active: status.active,
                loads: world.stream_request_count(None, StreamRequest::LoadLevel(entity)),
                pins: world.stream_request_count(None, StreamRequest::PinLevel(entity)),
                failure: status.failure,
                hard_ready,
                hard_total,
            });
        }
        levels.sort_by(|a, b| a.path.cmp(&b.path));
        let cells = state
            .cells
            .iter()
            .map(|b| StreamingCellSnapshot {
                cell_id: b.desc.cell_id.0,
                label: b.desc.label.clone(),
                bucket_range: b.desc.bucket_range,
                always_loaded: b.desc.always_loaded,
                is_manual: b.desc.is_manual,
                status: b.status,
                failure: b.failure.clone(),
                manual_pin_count: b.manual_pin_count,
                force_unloaded: b.force_unloaded,
                last_distance: if b.last_distance.is_finite() {
                    b.last_distance
                } else {
                    -1.0
                },
                load_range: b.desc.load_range,
                unload_range: b.desc.unload_range,
                entity_count: b.desc.entity_count,
                estimated_gpu_bytes: b.desc.estimated_gpu_bytes,
            })
            .collect();
        let groups = world
            .group_residency()
            .map(|table| {
                table
                    .states
                    .iter()
                    .map(|g| StreamingGroupSnapshot {
                        group_id: g.group_id,
                        parent_group_id: g.parent_group_id,
                        is_split: g.is_split,
                        self_ready: g.self_ready,
                        ready_children: g.ready_children,
                        total_children: g.total_children,
                        manual_pin_count: g.manual_pin_count,
                        wants_proxy_reload: g.wants_proxy_reload,
                    })
                    .collect()
            })
            .unwrap_or_default();
        StreamingSnapshot {
            mesh_lods,
            is_partitioned: !state.manifest.persistent_cell.is_nil(),
            camera_streaming_enabled: state.camera_streaming_enabled,
            load_all_override: state.load_all_override,
            global_radius_scale: state.global_radius_scale,
            buckets: state.manifest.buckets.iter().map(|b| b.max_range).collect(),
            data_layers,
            cells,
            levels,
            mounted_entities,
            groups,
            budget,
        }
    }

    pub fn streaming_set_mode(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        camera_enabled: bool,
        load_all: bool,
        radius_scale: f32,
    ) -> bool {
        app.dispatch(EditStreaming(
            world_id,
            StreamingEdit::SetMode {
                camera_enabled,
                load_all,
                radius_scale,
            },
        ))
    }

    /// Resolve the stable placement path in the target World at command time.
    pub fn streaming_request(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        path: &str,
        action: &str,
    ) -> bool {
        StreamingEdit::request(path, action)
            .is_some_and(|edit| app.dispatch(EditStreaming(world_id, edit)))
    }

    pub fn streaming_pin_cell(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        cell_id: u32,
        pin: bool,
    ) -> bool {
        app.dispatch(EditStreaming(
            world_id,
            StreamingEdit::PinCell {
                id: CellId(cell_id),
                pin,
            },
        ))
    }

    pub fn streaming_unload_cell(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        cell_id: u32,
    ) -> bool {
        app.dispatch(EditStreaming(
            world_id,
            StreamingEdit::UnloadCell(CellId(cell_id)),
        ))
    }

    pub fn streaming_set_data_layer(
        &self,
        app: &mut falx_runtime::application::Application,
        world_id: falx_runtime::foundation::WorldId,
        name: &str,
        active: bool,
    ) -> bool {
        app.dispatch(EditStreaming(
            world_id,
            StreamingEdit::SetDataLayer {
                name: name.to_owned(),
                active,
            },
        ))
    }

    pub fn streaming_evict_unused(
        &self,
        app: &mut falx_runtime::application::Application,
    ) -> usize {
        app.dispatch(EvictUnused)
    }

    pub(crate) fn render_settings_dirty(&self) -> bool {
        let path = RENDER_SETTINGS_PATH;
        self.project.file_hash(path) != self.saved_hashes.get(path).map(String::as_str)
    }

    pub fn acknowledge_save(&mut self) {
        if self.project.flush_scene().is_ok() {
            self.saved_hashes = self.project.authoring_hashes();
        }
    }

    // A response acknowledges the bytes submitted at the start of a save.
    // Edits made during the round trip must still compare against that version.
    pub fn acknowledge_batch(&mut self, versions: BTreeMap<String, String>, deleted: Vec<String>) {
        for (path, digest) in versions {
            if digest.len() == 64 && digest.bytes().all(|v| v.is_ascii_hexdigit()) {
                self.saved_hashes.insert(path, digest[..32].to_owned());
            }
        }
        for path in deleted {
            self.saved_hashes.remove(&path);
        }
    }

    pub fn acknowledge_file(&mut self, path: &str) {
        if let Some(hash) = self.project.file_hash(path) {
            self.saved_hashes.insert(path.to_owned(), hash.to_owned());
        } else {
            self.saved_hashes.remove(path);
        }
    }

    pub fn sync_from_backend(
        &mut self,
        registry: AssetRegistry,
        files: Option<BTreeMap<String, Vec<u8>>>,
        acknowledge_save: bool,
    ) -> Result<()> {
        let had_files = files.is_some();
        if let Some(incoming) = &files
            && self.render_settings_dirty()
        {
            ensure(
                incoming.get(RENDER_SETTINGS_PATH) == self.project.files.get(RENDER_SETTINGS_PATH),
                "渲染设置有未保存的修改，请先保存或撤销",
            )?;
        }
        // A complete response to a move/rescan may arrive after an edit.
        // Only acknowledge what the server returned, then replay local data.
        let pending = if had_files
            && acknowledge_save
            && let Ok(path) = self.project.active_scene_path()
            && self.project.file_hash(&path) != self.saved_hashes.get(&path).map(String::as_str)
            && self.saved_hashes.contains_key(&path)
        {
            let local = self.project.active_scene_toml()?;
            let new_path = &registry
                .get(local.uid)
                .ok_or_else(|| Error("cannot remove an edited scene".into()))?
                .source_file;
            let received = files
                .as_ref()
                .and_then(|m| m.get(new_path))
                .ok_or_else(|| Error(format!("missing {new_path}")))?;
            ensure(
                hex_encode(&sha256(received)[..16]) == self.saved_hashes[&path],
                &format!("{new_path} changed both locally and on disk"),
            )?;
            Some(local)
        } else {
            None
        };
        self.project.sync_from_backend(registry, files)?;
        if acknowledge_save {
            self.acknowledge_save();
            if let Some(local) = pending {
                let before = self.project.active_scene_toml()?;
                self.project.apply_scene(before, local, None)?;
            } else if had_files {
                self.undo.clear();
                self.redo.clear();
            }
        }
        Ok(())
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

    fn push_undo(&mut self, delta: UndoDelta) {
        if self.undo.len() == 64 {
            self.undo.pop_front();
        }
        self.undo.push_back(delta);
        self.undo_seq = self.undo_seq.saturating_add(1);
        self.redo.clear();
    }

    #[cfg(any(test, target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn undo_seq(&self) -> u64 {
        self.undo_seq
    }

    #[cfg(any(test, target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn take_last_undo_if_advanced(&mut self, before_seq: u64) -> Option<UndoDelta> {
        if self.undo_seq > before_seq {
            self.undo.pop_back()
        } else {
            None
        }
    }

    #[cfg(any(target_arch = "wasm32", feature = "native-editor"))]
    pub(crate) fn restore_undo_delta(&mut self, delta: UndoDelta) {
        self.push_undo(delta);
    }

    /// Applies only the file & registry changes from a material `UndoDelta` without clobbering
    /// unrelated `manifest`, `settings`, or `active_scene` state modified by interleaved edits.
    pub(crate) fn apply_material_delta(&mut self, delta: UndoDelta) -> Result<UndoDelta> {
        let mut inverse_files = Vec::with_capacity(delta.file_changes.len());
        for (path, target_bytes) in delta.file_changes {
            let cur = self.project.files.get(&path).cloned();
            match target_bytes {
                Some(bytes) => self.project.set_file(path.clone(), bytes),
                None => {
                    self.project.remove_file(&path);
                }
            }
            inverse_files.push((path, cur));
        }
        let (inv_full_registry, inv_single_record) = if let Some(reg) = delta.full_registry {
            let prev = std::mem::replace(&mut self.project.registry, reg);
            (Some(prev), None)
        } else if let Some((uid, rec)) = delta.single_record {
            let prev = self
                .project
                .registry
                .records
                .insert(uid, rec)
                .map(|old| (uid, old));
            (None, prev)
        } else {
            (None, None)
        };
        let _ = self.project.refresh_registry_file();
        Ok(UndoDelta {
            scene: None,
            manifest: self.project.manifest.clone(),
            settings: self.project.settings.clone(),
            active_scene: self.project.active_scene,
            full_registry: inv_full_registry,
            single_record: inv_single_record,
            file_changes: inverse_files,
        })
    }

    fn apply_delta(&mut self, delta: UndoDelta) -> Result<UndoDelta> {
        let inverse_scene = if let Some((target, hash)) = delta.scene {
            self.project.switch_scene(target.previous.uid)?;
            let before = self.project.active_scene_toml()?;
            let previous = self
                .project
                .file_hash(&self.project.active_scene_path()?)
                .unwrap_or_default()
                .to_owned();
            let target = target.restore(&before)?;
            let before = SceneChange::commit(&mut self.project, before, target, Some(hash), None)?;
            Some((before, previous))
        } else {
            if delta.active_scene != self.project.active_scene {
                self.project.flush_scene()?;
            }
            None
        };
        let prev_manifest = std::mem::replace(&mut self.project.manifest, delta.manifest);
        let prev_settings = std::mem::replace(&mut self.project.settings, delta.settings);
        let prev_active_scene =
            std::mem::replace(&mut self.project.active_scene, delta.active_scene);

        let mut inverse_files = Vec::with_capacity(delta.file_changes.len());
        for (path, target_bytes) in delta.file_changes {
            let cur = self.project.files.get(&path).cloned();
            match target_bytes {
                Some(bytes) => self.project.set_file(path.clone(), bytes),
                None => {
                    self.project.remove_file(&path);
                }
            }
            inverse_files.push((path, cur));
        }

        let (inv_full_registry, inv_single_record) = if let Some(reg) = delta.full_registry {
            let prev = std::mem::replace(&mut self.project.registry, reg);
            (Some(prev), None)
        } else if let Some((uid, rec)) = delta.single_record {
            let prev = self
                .project
                .registry
                .records
                .insert(uid, rec)
                .map(|old| (uid, old));
            (None, prev)
        } else {
            (None, None)
        };
        let _ = self.project.refresh_registry_file();

        Ok(UndoDelta {
            scene: inverse_scene,
            manifest: prev_manifest,
            settings: prev_settings,
            active_scene: prev_active_scene,
            full_registry: inv_full_registry,
            single_record: inv_single_record,
            file_changes: inverse_files,
        })
    }

    /// Fast O(1)-memory transaction for operations that only mutate a single known authoring file
    /// (and optionally its single `AssetRegistry` record), avoiding cloning large binary assets or
    /// `.falx/cache/` entries.
    fn transaction_single_file<T>(
        &mut self,
        target_path: String,
        target_uid: Option<AssetUid>,
        change: impl FnOnce(&mut DirectoryProject) -> Result<T>,
    ) -> Result<T> {
        self.flush_pending_previews();
        let prev_bytes = self.project.files.get(&target_path).cloned();
        let prev_hash = self.project.file_hash(&target_path).map(str::to_owned);
        let prev_record = target_uid.and_then(|u| self.project.registry.get(u).cloned());
        let prev_manifest = self.project.manifest.clone();
        let prev_settings = self.project.settings.clone();
        let prev_active_scene = self.project.active_scene;

        let result = match change(&mut self.project) {
            Ok(v) => v,
            Err(err) => {
                // Roll back the single file and record if partially mutated before error
                match prev_bytes {
                    Some(b) => self.project.set_file(target_path, b),
                    None => {
                        self.project.remove_file(&target_path);
                    }
                }
                if let (Some(u), Some(rec)) = (target_uid, prev_record) {
                    self.project.registry.records.insert(u, rec);
                    let _ = self.project.refresh_registry_file();
                }
                return Err(err);
            }
        };

        let after_hash = self.project.file_hash(&target_path).map(str::to_owned);
        if prev_hash != after_hash || prev_active_scene != self.project.active_scene {
            self.push_undo(UndoDelta {
                scene: None,
                manifest: prev_manifest,
                settings: prev_settings,
                active_scene: prev_active_scene,
                full_registry: None,
                single_record: target_uid.zip(prev_record),
                file_changes: vec![(target_path, prev_bytes)],
            });
        }
        Ok(result)
    }

    fn transaction_active_scene<T>(
        &mut self,
        change: impl FnOnce(&DirectoryProject, &mut SceneToml) -> Result<T>,
    ) -> Result<T> {
        self.flush_pending_previews();
        let before = self.project.active_scene_toml()?;
        #[cfg(test)]
        crate::project::count_scene_work(1);
        let mut next = before.clone();
        let result = change(&self.project, &mut next)?;
        if next != before {
            renumber(&mut next);
            next.normalize()?;
            next.editor_scene()?;
            let hash = self
                .project
                .file_hash(&self.project.active_scene_path()?)
                .unwrap_or_default()
                .to_owned();
            let before = SceneChange::commit(&mut self.project, before, next, None, None)?;
            self.push_undo(UndoDelta {
                scene: Some((before, hash)),
                manifest: self.project.manifest.clone(),
                settings: self.project.settings.clone(),
                active_scene: self.project.active_scene,
                full_registry: None,
                single_record: None,
                file_changes: vec![],
            });
        }
        Ok(result)
    }

    fn transaction_active_scene_with_mode<T>(
        &mut self,
        commit: bool,
        cancel_preview: bool,
        change: impl FnOnce(&DirectoryProject, &mut SceneToml) -> Result<T>,
    ) -> Result<Option<T>> {
        if let Some((_, _, delta, _)) = self.pending_material_preview.take() {
            self.push_undo(delta);
        }
        if cancel_preview {
            if let Some(delta) = self.pending_scene_preview.take() {
                let _ = self.apply_delta(delta)?;
            }
            return Ok(None);
        }
        let before = self.project.active_scene_toml()?;
        #[cfg(test)]
        crate::project::count_scene_work(1);
        let mut next = before.clone();
        let result = change(&self.project, &mut next)?;
        if next != before {
            renumber(&mut next);
            next.normalize()?;
            next.editor_scene()?;
            let hash = self
                .project
                .file_hash(&self.project.active_scene_path()?)
                .unwrap_or_default()
                .to_owned();
            let initial = self
                .pending_scene_preview
                .as_ref()
                .and_then(|d| d.scene.as_ref());
            let before = SceneChange::commit(
                &mut self.project,
                before,
                next,
                None,
                initial.map(|(change, _)| change),
            )?;
            let hash = initial.map_or(hash, |(_, hash)| hash.clone());
            self.pending_scene_preview = Some(UndoDelta {
                scene: Some((before, hash)),
                manifest: self.project.manifest.clone(),
                settings: self.project.settings.clone(),
                active_scene: self.project.active_scene,
                full_registry: None,
                single_record: None,
                file_changes: vec![],
            });
        }
        if self
            .pending_scene_preview
            .as_ref()
            .and_then(|delta| delta.scene.as_ref())
            .is_some_and(|(change, _)| change.fields.is_empty())
        {
            // Returning the slider to its starting value should also restore the clean revision.
            let initial = self.pending_scene_preview.take().unwrap();
            let _ = self.apply_delta(initial)?;
        } else if commit && let Some(initial) = self.pending_scene_preview.take() {
            self.push_undo(initial);
        }
        Ok(Some(result))
    }

    pub fn transaction<T>(
        &mut self,
        change: impl FnOnce(&mut DirectoryProject) -> Result<T>,
    ) -> Result<T> {
        self.flush_pending_previews();
        self.project.flush_scene()?;
        // Snapshot only authoring files (never `.falx/cache/`), and record a minimal diff in UndoDelta.
        let before_hashes = self.project.authoring_hashes();
        let before_authoring: BTreeMap<String, Vec<u8>> = self
            .project
            .files
            .iter()
            .filter(|(k, _)| !k.starts_with(".falx/"))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let prev_manifest = self.project.manifest.clone();
        let prev_settings = self.project.settings.clone();
        let prev_active_scene = self.project.active_scene;
        let prev_registry = self.project.registry.clone();

        let result = match change(&mut self.project) {
            Ok(v) => v,
            Err(err) => {
                // Roll back authoring files & metadata while preserving `.falx/cache/`
                self.project.files.retain(|k, _| k.starts_with(".falx/"));
                self.project.files.extend(before_authoring);
                self.project.manifest = prev_manifest;
                self.project.settings = prev_settings;
                self.project.active_scene = prev_active_scene;
                self.project.registry = prev_registry;
                self.project.refresh_file_hashes();
                let _ = self.project.refresh_registry_file();
                return Err(err);
            }
        };

        let after_hashes = self.project.authoring_hashes();
        if before_hashes != after_hashes || prev_active_scene != self.project.active_scene {
            let mut file_changes = Vec::new();
            for (path, before_h) in &before_hashes {
                if after_hashes.get(path) != Some(before_h) {
                    file_changes.push((path.clone(), before_authoring.get(path).cloned()));
                }
            }
            for path in after_hashes.keys() {
                if !before_hashes.contains_key(path) {
                    file_changes.push((path.clone(), None));
                }
            }
            self.push_undo(UndoDelta {
                scene: None,
                manifest: prev_manifest,
                settings: prev_settings,
                active_scene: prev_active_scene,
                full_registry: Some(prev_registry),
                single_record: None,
                file_changes,
            });
        }
        Ok(result)
    }

    pub fn undo(&mut self) -> Result<()> {
        self.flush_pending_previews();
        if let Some(delta) = self.undo.back().cloned() {
            let inverse = self.apply_delta(delta)?;
            self.undo.pop_back();
            self.redo.push(inverse);
        }
        Ok(())
    }

    pub fn redo(&mut self) -> Result<()> {
        self.flush_pending_previews();
        if let Some(delta) = self.redo.last().cloned() {
            let inverse = self.apply_delta(delta)?;
            self.redo.pop();
            self.undo.push_back(inverse);
        }
        Ok(())
    }

    pub(crate) fn create_entity_record(
        p: &DirectoryProject,
        id: u32,
        kind: &str,
        parent: Option<u32>,
        asset_uid: Option<AssetUid>,
    ) -> Result<Record> {
        let mut entity = SceneTemplate {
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
                entity.mesh_renderer = Some(new_renderer(builtin_uids::cube_mesh(), None, true));
            }
            "plane" => {
                entity.name = format!("Plane {id}");
                entity.position = [0.0, 0.0, 0.0];
                entity.scale = [6.0, 1.0, 6.0];
                entity.mesh_renderer = Some(new_renderer(builtin_uids::plane_mesh(), None, false));
            }
            "sphere" => {
                entity.name = format!("Sphere {id}");
                entity.mesh_renderer = Some(new_renderer(builtin_uids::sphere_mesh(), None, true));
            }
            "mesh" => {
                let uid =
                    asset_uid.ok_or_else(|| Error("mesh entity requires asset uid".into()))?;
                let model = p
                    .model(uid)?
                    .ok_or_else(|| Error(format!("missing model {uid}")))?;
                let label = p
                    .registry
                    .get(uid)
                    .or_else(|| p.registry.get(model.levels[0].geometry))
                    .filter(|r| r.kind == ResourceKind::Mesh)
                    .and_then(|r| r.package_path.as_str().rsplit('/').next())
                    .unwrap_or("Model");
                entity.name = format!("{label} {id}");
                entity.position = [0.0, 0.0, 0.0];
                entity.mesh_renderer = Some(new_renderer(uid, None, true));
            }
            "camera" => {
                entity.name = format!("Camera {id}");
                entity.position = [0.0, 1.5, 5.0];
                entity.camera = Some(CameraToml {
                    eye: entity.position,
                    look_at: [0.0, 1.5, 0.0],
                    fov_y: std::f32::consts::FRAC_PI_4,
                    near: 0.1,
                    far: 1000.0,
                    is_main: false,
                    exposure: 1.0,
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
                    source_radius: 0.,
                    rect_size: [1., 1.],
                    baked_diffuse: 0.,
                    flicker: 0.,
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
                    source_radius: 0.,
                    rect_size: [1., 1.],
                    baked_diffuse: 0.,
                    flicker: 0.,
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
                    source_radius: 0.,
                    rect_size: [1., 1.],
                    baked_diffuse: 0.,
                    flicker: 0.,
                });
            }
            "persistent_cell" => {
                entity.name = "Persistent Cell".into();
                entity.position = [0.0; 3];
            }
            "streaming_cell" => {
                entity.name = "Streaming Cell".into();
                entity.position = [0.0; 3];
            }
            "cell_box" => {
                entity.name = format!("CellBox {id}");
                entity.position = [0.0; 3];
            }
            "empty" => {
                entity.name = format!("Group {id}");
                entity.position = [0.0; 3];
            }
            other => return Err(Error(format!("unknown entity kind {other}"))),
        }

        let mut row = entity.create(0);
        match kind {
            "persistent_cell" => row.put(CellBox {
                mode: CellBoxMode::Persistent,
                ..Default::default()
            }),
            "streaming_cell" => row.put(CellBox {
                mode: CellBoxMode::AutoPartition,
                ..Default::default()
            }),
            "cell_box" => row.put(CellBox {
                mode: CellBoxMode::Manual,
                ..Default::default()
            }),
            _ => {}
        }
        Ok(row)
    }

    pub fn add_entity(
        &mut self,
        kind: &str,
        parent: Option<u32>,
        asset_uid: Option<AssetUid>,
    ) -> Result<u32> {
        self.transaction_active_scene(|p, scene| {
            if let Some(pid) = parent {
                ensure(
                    scene.entities.iter().any(|e| e.id == pid),
                    "parent entity not found",
                )?;
            }
            let id = allocate(scene)?;
            let row = Self::create_entity_record(p, id, kind, parent, asset_uid)?;
            scene.entities.push(row);
            Ok(id)
        })
    }

    pub fn remove_entity(&mut self, id: u32) -> Result<()> {
        self.transaction_active_scene(|_, scene| {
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
                    if parent_id(e) == Some(cur) && !to_remove.contains(&e.id) {
                        to_remove.push(e.id);
                    }
                }
            }
            scene.entities.retain(|e| !to_remove.contains(&e.id));
            scene.check_refs()?;
            Ok(())
        })
    }

    pub fn duplicate_entity(&mut self, id: u32) -> Result<u32> {
        self.transaction_active_scene(|_, scene| {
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
                    if parent_id(e) == Some(cur) && !order.contains(&e.id) {
                        order.push(e.id);
                    }
                }
            }
            let mut id_map = BTreeMap::new();
            for old in &order {
                id_map.insert(*old, allocate(scene)?);
            }
            let mut clones = Vec::with_capacity(order.len());
            for &old_id in &order {
                let mut cloned = scene
                    .entities
                    .iter()
                    .find(|e| e.id == old_id)
                    .cloned()
                    .ok_or_else(|| Error("entity not found".into()))?;
                cloned.remap_scene_copy(scene.uid, &[], &id_map)?;
                if old_id == id {
                    let mut name = cloned.require::<Name>()?;
                    name.0.push_str(" (Copy)");
                    cloned.put(name);
                    let mut pose = cloned.require::<Pose>()?;
                    pose.translation[0] += 0.5;
                    cloned.put(pose);
                }
                if let Some(mut camera) = cloned.read::<CameraToml>()? {
                    camera.is_main = false;
                    let delta = parent_model(
                        &scene.entities,
                        parent_id(&scene.entities.iter().find(|e| e.id == id).unwrap()),
                    )?
                    .transform_vector3(Vec3::X * 0.5);
                    camera.eye = (Vec3::from_array(camera.eye) + delta).to_array();
                    camera.look_at = (Vec3::from_array(camera.look_at) + delta).to_array();
                    cloned.put(camera);
                }
                clones.push(cloned);
            }
            let new_root_id = id_map[&id];
            scene.entities.extend(clones);
            Ok(new_root_id)
        })
    }

    pub fn reparent_entity(&mut self, id: u32, new_parent: Option<u32>) -> Result<()> {
        self.move_entity(id, new_parent, u32::MAX)
    }
    pub fn move_entity(&mut self, id: u32, parent: Option<u32>, index: u32) -> Result<()> {
        self.transaction_active_scene(|_, scene| {
            let i = scene
                .entities
                .iter()
                .position(|r| r.id == id)
                .ok_or_else(|| Error("missing entity".into()))?;
            let mut row = scene.entities.remove(i);
            row.put(Hierarchy {
                parent,
                order: index,
            });
            let i = scene
                .entities
                .iter()
                .enumerate()
                .filter(|(_, e)| parent_id(e) == parent)
                .nth(index as usize)
                .map_or(scene.entities.len(), |(i, _)| i);
            scene.entities.insert(i, row);
            Ok(())
        })
    }
    pub fn rename_entity(&mut self, id: u32, name: String) -> Result<()> {
        self.transaction_active_scene(|_, scene| {
            ensure(
                !name.trim().is_empty() && name.len() <= 128,
                "invalid entity name",
            )?;
            row_mut(scene, id)?.put(Name(name));
            Ok(())
        })
    }

    pub fn set_lighting_path(&mut self, value: LightingPath) -> Result<()> {
        const PATH: &str = "settings/render.toml";
        if self.project.settings.lighting_path == value {
            return Ok(());
        }
        self.transaction_single_file(PATH.into(), None, |project| {
            let mut settings = project.settings.clone();
            settings.lighting_path = value;
            let bytes =
                settings.with_lighting_path_bytes(project.files.get(PATH).map(Vec::as_slice))?;
            project.set_file(PATH.into(), bytes);
            project.settings = settings;
            Ok(())
        })
    }

    pub fn set_post_process(&mut self, value: RenderQualitySettings) -> Result<()> {
        const PATH: &str = "settings/render.toml";
        if self.project.settings.post_process == value {
            return Ok(());
        }
        self.transaction_single_file(PATH.into(), None, |project| {
            let mut settings = project.settings.clone();
            settings.post_process = value;
            let bytes =
                settings.with_post_process_bytes(project.files.get(PATH).map(Vec::as_slice))?;
            project.set_file(PATH.into(), bytes);
            project.settings = settings;
            Ok(())
        })
    }

    pub fn set_transform(&mut self, id: u32, transform: Pose) -> Result<()> {
        self.transaction_active_scene(|_, scene| {
            ensure(transform.valid(), "invalid transform")?;
            let index = scene
                .entities
                .iter()
                .position(|e| e.id == id)
                .ok_or_else(|| Error("entity not found".into()))?;
            let current = &scene.entities[index];
            let pose = current.require::<Pose>()?;
            if let Some(mut camera) = current.read::<CameraToml>()? {
                let parent = parent_model(&scene.entities, parent_id(current))?;
                move_camera(&mut camera, parent, pose, transform)?;
                scene.entities[index].put(camera);
            }
            scene.entities[index].put(transform);
            Ok(())
        })
    }

    pub fn set_visibility(&mut self, id: u32, visible: bool) -> Result<()> {
        self.transaction_active_scene(|_, s| {
            row_mut(s, id)?.put(Visibility(visible));
            Ok(())
        })
    }
    fn edit_mesh(&mut self, id: u32, edit: impl FnOnce(&mut MeshRendererToml)) -> Result<()> {
        self.transaction_active_scene(|_, s| {
            let row = row_mut(s, id)?;
            let mut mesh = row.require::<MeshRendererToml>()?;
            edit(&mut mesh);
            row.put(mesh);
            Ok(())
        })
    }
    pub fn set_entity_material(
        &mut self,
        id: u32,
        slot: usize,
        material: Option<AssetUid>,
    ) -> Result<()> {
        self.transaction_active_scene(|project, scene| {
            let row = row_mut(scene, id)?;
            let mut renderer = row.require::<MeshRendererToml>()?;
            // The desktop/Web bridge passes a displayed slot number. Resolve it
            // once against the selected model, then persist only its stable ID.
            let model = project
                .model(renderer.mesh)?
                .ok_or_else(|| Error(format!("model {} is not loaded", renderer.mesh)))?;
            let slot = model
                .slots
                .get(slot)
                .ok_or_else(|| Error("material slot out of range".into()))?;
            renderer.set_material(&slot.id, None, material);
            for item in &renderer.material_overrides {
                crate::asset_ops::validate_surface_material_for_mesh(project, item.material)?;
            }
            model.validate_renderer("edit", id, &renderer)?;
            row.put(renderer);
            Ok(())
        })
    }
    pub fn set_entity_shadows(&mut self, id: u32, cast: bool, receive: bool) -> Result<()> {
        self.edit_mesh(id, |m| {
            m.cast_shadow = cast;
            m.receive_shadow = receive;
        })
    }
    pub fn set_reflection_plane(&mut self, id: u32, plane: Option<[f32; 4]>) -> Result<()> {
        self.change_component(
            id,
            "falx.planar_reflection",
            plane.map(|plane| json!({ "plane":plane })),
        )
    }
    pub fn set_entity_light(&mut self, id: u32, light: LightToml) -> Result<()> {
        self.transaction_active_scene(|_, s| {
            row_mut(s, id)?.put(light);
            Ok(())
        })
    }
    pub fn set_entity_environment(&mut self, id: u32, env: EnvironmentToml) -> Result<()> {
        self.transaction_active_scene(|_, s| {
            row_mut(s, id)?.put(env);
            Ok(())
        })
    }
    pub fn set_entity_animator(&mut self, id: u32, anim: Option<AnimatorToml>) -> Result<()> {
        self.transaction_active_scene(|_, s| {
            let row = row_mut(s, id)?;
            if let Some(a) = anim {
                row.put(a)
            } else {
                row.components.remove(TransformAnimator::KEY);
            }
            Ok(())
        })
    }
    pub fn set_entity_camera(&mut self, id: u32, mut camera: CameraToml) -> Result<()> {
        validate_camera(&camera)?;
        self.transaction_active_scene(|_, scene| {
            let index = scene
                .entities
                .iter()
                .position(|e| e.id == id && e.components.contains_key(CameraToml::KEY))
                .ok_or_else(|| Error("camera not found".into()))?;
            let parent = parent_model(&scene.entities, parent_id(&scene.entities[index]))?;
            let e = &mut scene.entities[index];
            camera.is_main = e.require::<CameraToml>()?.is_main;
            let mut pose = e.require::<Pose>()?;
            pose.translation = parent
                .inverse()
                .transform_point3(Vec3::from_array(camera.eye))
                .to_array();
            e.put(pose);
            e.put(camera);
            Ok(())
        })
    }

    pub fn set_main_camera(&mut self, pose: CameraPose) -> Result<()> {
        self.transaction_active_scene(|_, scene| {
            ensure(pose.valid(), "invalid camera pose")?;
            let cam_idx = scene
                .entities
                .iter()
                .position(|e| {
                    e.read::<CameraToml>()
                        .ok()
                        .flatten()
                        .is_some_and(|c| c.is_main)
                })
                .or_else(|| {
                    scene
                        .entities
                        .iter()
                        .position(|e| e.components.contains_key(CameraToml::KEY))
                });
            if let Some(idx) = cam_idx {
                let parent = parent_model(&scene.entities, parent_id(&scene.entities[idx]))?;
                let mut local = scene.entities[idx].require::<Pose>()?;
                local.translation = parent
                    .inverse()
                    .transform_point3(Vec3::from_array(pose.eye))
                    .to_array();
                scene.entities[idx].put(local);
                let mut cam = scene.entities[idx].require::<CameraToml>()?;
                cam.eye = pose.eye;
                cam.look_at = pose.look_at;
                cam.fov_y = pose.fov_y;
                cam.near = pose.near;
                cam.far = pose.far;
                scene.entities[idx].put(cam);
            } else {
                let id = allocate(scene)?;
                scene.entities.push(
                    SceneTemplate {
                        id,
                        parent: None,
                        name: "MainCamera".into(),
                        position: pose.eye,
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
                    }
                    .create(0),
                );
            }
            Ok(())
        })
    }

    pub fn switch_scene(&mut self, scene_uid: AssetUid) -> Result<()> {
        let rec = self
            .project
            .registry
            .get(scene_uid)
            .ok_or_else(|| Error("scene asset not found".into()))?;
        ensure(rec.kind == ResourceKind::Scene, "asset is not a scene")?;
        self.project.switch_scene(scene_uid)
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

    pub fn create_material_instance(
        &mut self,
        folder: &str,
        name: &str,
        parent_uid: AssetUid,
    ) -> Result<AssetUid> {
        self.transaction(|p| asset_ops::create_material_instance(p, folder, name, parent_uid))
    }

    pub fn update_material(
        &mut self,
        uid: AssetUid,
        updated: MaterialTomlV2,
    ) -> Result<CookedAsset> {
        self.update_material_cascade(uid, updated)
            .map(|(cooked, _)| cooked)
    }

    pub fn update_material_cascade(
        &mut self,
        uid: AssetUid,
        updated: MaterialTomlV2,
    ) -> Result<(CookedAsset, Vec<(AssetUid, CookedAsset)>)> {
        self.update_material_cascade_with_mode(uid, Some(updated), true, false)
    }

    pub fn update_material_cascade_with_mode(
        &mut self,
        uid: AssetUid,
        updated: Option<MaterialTomlV2>,
        commit: bool,
        cancel_preview: bool,
    ) -> Result<(CookedAsset, Vec<(AssetUid, CookedAsset)>)> {
        if let Some(delta) = self.pending_scene_preview.take() {
            self.push_undo(delta);
        }
        if let Some((prev_uid, _, _, _)) = &self.pending_material_preview
            && *prev_uid != uid
            && let Some((_, _, delta, _)) = self.pending_material_preview.take()
        {
            self.push_undo(delta);
        }

        if cancel_preview {
            if let Some((_, _, delta, _)) = self.pending_material_preview.take() {
                let _ = self.apply_delta(delta)?;
            }
            let restored = asset_ops::read_material_toml(&self.project, uid)?;
            return asset_ops::update_material_asset_cascade(&mut self.project, uid, restored);
        }

        let updated = updated.ok_or_else(|| Error("missing material payload".into()))?;
        let path = self
            .project
            .registry
            .get(uid)
            .ok_or_else(|| Error("material not found".into()))?
            .source_file
            .clone();
        let prev_bytes = self.project.files.get(&path).cloned();
        let prev_hash = self.project.file_hash(&path).map(str::to_owned);
        let prev_record = self.project.registry.get(uid).cloned();
        let prev_manifest = self.project.manifest.clone();
        let prev_settings = self.project.settings.clone();
        let prev_active_scene = self.project.active_scene;

        let result = match asset_ops::update_material_asset_cascade(&mut self.project, uid, updated)
        {
            Ok(v) => v,
            Err(err) => {
                match prev_bytes {
                    Some(b) => self.project.set_file(path, b),
                    None => {
                        self.project.remove_file(&path);
                    }
                }
                if let Some(rec) = prev_record {
                    self.project.registry.records.insert(uid, rec);
                    let _ = self.project.refresh_registry_file();
                }
                return Err(err);
            }
        };

        let after_hash = self.project.file_hash(&path).map(str::to_owned);
        let delta = UndoDelta {
            scene: None,
            manifest: prev_manifest,
            settings: prev_settings,
            active_scene: prev_active_scene,
            full_registry: None,
            single_record: prev_record.map(|rec| (uid, rec)),
            file_changes: vec![(path.clone(), prev_bytes)],
        };

        if !commit {
            if self.pending_material_preview.is_none() && prev_hash != after_hash {
                self.pending_material_preview = Some((uid, path, delta, prev_hash));
            }
        } else if let Some((_, _, initial_delta, initial_hash)) =
            self.pending_material_preview.take()
        {
            if initial_hash != after_hash {
                self.push_undo(initial_delta);
            }
        } else if prev_hash != after_hash || prev_active_scene != self.project.active_scene {
            self.push_undo(delta);
        }
        Ok(result)
    }

    pub fn clean_material_ghost_textures(
        &mut self,
        uid: AssetUid,
        active_slots: &[String],
    ) -> Result<(Vec<String>, CookedAsset, Vec<(AssetUid, CookedAsset)>)> {
        let path = self
            .project
            .registry
            .get(uid)
            .ok_or_else(|| Error("material not found".into()))?
            .source_file
            .clone();
        self.transaction_single_file(path, Some(uid), |p| {
            asset_ops::clean_material_ghost_textures(p, uid, active_slots)
        })
    }

    pub fn update_texture_meta(
        &mut self,
        uid: AssetUid,
        updated: TextureMeta,
        platform: CookPlatform,
    ) -> Result<CookedAsset> {
        let meta_path = self
            .project
            .registry
            .get(uid)
            .and_then(|r| r.meta_file.clone())
            .ok_or_else(|| Error("texture has no .meta file".into()))?;
        self.transaction_single_file(meta_path, None, |p| {
            asset_ops::update_texture_meta(p, uid, updated, platform)
        })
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

    /// The same command is used by both hosts. Validation precedes mutation of the live ECS.
    pub fn change_component(&mut self, id: u32, key: &str, value: Option<Value>) -> Result<()> {
        self.change_component_with_mode(id, key, value, true, false)
    }

    pub fn change_component_with_mode(
        &mut self,
        id: u32,
        key: &str,
        value: Option<Value>,
        commit: bool,
        cancel_preview: bool,
    ) -> Result<()> {
        if cancel_preview {
            self.transaction_active_scene_with_mode(false, true, |_, _| Ok(()))?;
            return Ok(());
        }
        let desc = registry().get(key)?;
        ensure(
            desc.addable,
            "component is required or not applicable to scenes",
        )?;
        self.transaction_active_scene_with_mode(commit, false, |project, scene| {
            let row = row_mut(scene, id)?;
            if let Some(mut v) = value {
                ensure(v.is_object(), "expected component object")?;
                if v.get("version").is_none() {
                    v["version"] = json!(desc.version);
                }
                if key == MeshRendererToml::KEY {
                    validate_renderer_edit(project, id, &mut v, false)?;
                }
                (desc.validate)(&v)?;
                row.components.insert(key.into(), v);
            } else {
                ensure(row.components.remove(key).is_some(), "component is absent")?;
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn edit_component_field(
        &mut self,
        id: u32,
        key: &str,
        binding: Option<u32>,
        path: &[String],
        value: Option<Value>,
    ) -> Result<()> {
        self.edit_component_field_with_mode(id, key, binding, path, value, true, false)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn edit_component_field_with_mode(
        &mut self,
        id: u32,
        key: &str,
        binding: Option<u32>,
        path: &[String],
        value: Option<Value>,
        commit: bool,
        cancel_preview: bool,
    ) -> Result<()> {
        if cancel_preview {
            self.transaction_active_scene_with_mode(false, true, |_, _| Ok(()))?;
            return Ok(());
        }
        let desc = registry().get(key)?;
        ensure(
            desc.addable,
            "cannot change a required component through the generic editor",
        )?;
        let (field, parents) = path
            .split_last()
            .ok_or_else(|| Error("missing component field".into()))?;
        self.transaction_active_scene_with_mode(commit, false, |project, scene| {
            let data = row_mut(scene, id)?
                .components
                .get_mut(key)
                .ok_or_else(|| Error(format!("entity {id} has no {key}")))?;
            let mut target = &mut *data;
            if let Some(binding) = binding {
                ensure(
                    key == "falx.behaviors",
                    "only behavior fields take binding keys",
                )?;
                target = target["bindings"]
                    .as_array_mut()
                    .and_then(|items| items.iter_mut().find(|b| b["key"] == binding))
                    .ok_or_else(|| {
                        Error(format!("entity {id} has no behavior binding {binding}"))
                    })?;
                ensure(
                    matches!(
                        path.first().map(String::as_str),
                        Some("overrides" | "enabled" | "behavior")
                    ),
                    "cannot change binding identity",
                )?;
                if parents == ["overrides"]
                    && let Some(v) = value.as_ref()
                {
                    let behavior: AssetUid = serde_json::from_value(target["behavior"].clone())
                        .map_err(|e| Error(e.to_string()))?;
                    let source = behavior_source(project, behavior)?;
                    let property = falx_runtime::gameplay::properties::schema(source)?
                        .into_iter()
                        .find(|p| &p.name == field)
                        .ok_or_else(|| Error(format!("unknown override {field}")))?;
                    falx_runtime::gameplay::properties::validate(&property, v)?;
                }
                if target.get("overrides").is_none() {
                    target["overrides"] = json!({});
                }
            } else {
                ensure(field != "version", "cannot change component version")?;
            }
            for part in parents {
                target = target
                    .get_mut(part)
                    .ok_or_else(|| Error(format!("unknown field {part}")))?;
            }
            let fields = target
                .as_object_mut()
                .ok_or_else(|| Error("expected object field".into()))?;
            if let Some(v) = value {
                fields.insert(field.clone(), v);
            } else {
                fields.remove(field);
            }
            if key == MeshRendererToml::KEY {
                validate_renderer_edit(project, id, data, parents.is_empty() && field == "mesh")?;
            }
            (desc.validate)(data)?;
            if key == CameraToml::KEY && field == "is_main" && data["is_main"] == json!(true) {
                for other in &mut scene.entities {
                    if other.id != id
                        && let Some(cam) = other.components.get_mut(CameraToml::KEY)
                        && cam.get("is_main") == Some(&json!(true))
                    {
                        cam["is_main"] = json!(false);
                    }
                }
            }
            Ok(())
        })?;
        Ok(())
    }

    pub fn state_json(&self) -> String {
        let scene = self
            .project
            .active_scene_toml()
            .and_then(|scene| inspector_snapshot(&self.project, &scene))
            .ok();
        self.workspace_state_json(scene)
    }

    /// The Map workbench only requests project data here. The hierarchy
    /// and the inspected row are live projections of the selected World.
    pub fn workspace_state_json(&self, scene: Option<Value>) -> String {
        let behaviors: BTreeMap<_, _> = self
            .project
            .registry
            .records
            .values()
            .filter(|r| r.kind == ResourceKind::Behavior)
            .filter_map(|r| {
                let source = std::str::from_utf8(self.project.files.get(&r.source_file)?).ok()?;
                let schema = match falx_runtime::gameplay::properties::schema(source) {
                    Ok(properties) => json!({"properties":properties}),
                    Err(err) => json!({"error":err.0}),
                };
                Some((r.uid.to_canonical(), schema))
            })
            .collect();
        let assets: Vec<serde_json::Value> = self
            .project
            .registry
            .records
            .values()
            .map(|r| {
                let content_hash = if r.is_builtin {
                    hex_encode(&sha256(r.uid.to_canonical().as_bytes())[..8])
                } else {
                    let mut key = String::with_capacity(80);
                    key.push_str(
                        self.project
                            .file_hash(&r.source_file)
                            .unwrap_or(&r.source_hash),
                    );
                    if let Some(meta_path) = &r.meta_file
                        && let Some(mh) = self.project.file_hash(meta_path)
                    {
                        key.push(':');
                        key.push_str(mh);
                    }
                    if let Some(sub) = &r.sub_name {
                        key.push('#');
                        key.push_str(sub);
                    }
                    hex_encode(&sha256(key.as_bytes())[..8])
                };
                let texture_dim = (r.kind == ResourceKind::Texture).then(|| {
                    let dim = r
                        .meta_file
                        .as_ref()
                        .and_then(|mp| self.project.files.get(mp))
                        .and_then(|bytes| {
                            falx_build::meta::AssetMeta::parse(
                                r.meta_file.as_deref().unwrap_or(""),
                                bytes,
                            )
                            .ok()
                        })
                        .and_then(|m| m.texture)
                        .map(|t| t.effective_dimension());
                    match dim {
                        Some(falx_runtime::fileloader::cooked::CookedTextureDimension::D2Array) => {
                            "d2_array"
                        }
                        Some(falx_runtime::fileloader::cooked::CookedTextureDimension::Cube) => {
                            "cube"
                        }
                        _ => "d2",
                    }
                });
                serde_json::json!({
                    "uid": r.uid.to_canonical(),
                    "packagePath": r.package_path.as_str(),
                    "kind": format!("{:?}", r.kind),
                    "sourceFile": r.source_file,
                    "hasMeta": r.meta_file.is_some(),
                    "subName": r.sub_name,
                    "builtin": r.is_builtin,
                    "contentHash": content_hash,
                    "textureDim": texture_dim,
                })
            })
            .collect();
        let sync = self.pending_file_sync();
        let dirty = !sync.writes.is_empty() || !sync.deletes.is_empty();
        let val = serde_json::json!({
            "name": self.project.manifest.name,
            "dirty": dirty,
            "undo": !self.undo.is_empty(),
            "redo": !self.redo.is_empty(),
            "activeScene": self.project.active_scene.to_canonical(),
            "entryScene": self.project.manifest.entry_scene.to_canonical(),
            "editorStartupScene": self.project.manifest.effective_editor_startup_scene().to_canonical(),
            "lightingPath": self.project.settings.lighting_path,
            "postProcess": self.project.settings.post_process,
            "postProcessDefaults": RenderQualitySettings::default(),
            "postProcessBypass": self.post_process_bypass,
            "scene":scene,"componentTypes":registry().0.values().collect::<Vec<_>>(),"behaviors":behaviors,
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
    use falx_runtime::scene::components::{DisplayName, Visible};

    #[test]
    fn scene_undo_retains_only_changed_components_and_deleted_subtrees() {
        let mut editor = Editor::new(DirectoryProject::new("Sparse history"));
        let root = editor.add_entity("empty", None, None).unwrap();
        let child = editor.add_entity("empty", Some(root), None).unwrap();
        editor.rename_entity(child, "Child".into()).unwrap();
        let undo = &editor.undo.back().unwrap().scene.as_ref().unwrap().0;
        assert!(undo.previous.entities.is_empty());
        assert!(undo.added.is_empty());
        assert_eq!(undo.fields.len(), 1);
        assert!(undo.fields.contains_key(&(child, Name::KEY.to_owned())));
        let old = editor.project.active_scene_toml().unwrap();
        editor.reparent_entity(4, Some(child)).unwrap();
        let new = editor.project.active_scene_toml().unwrap();
        editor.undo().unwrap();
        assert_eq!(editor.project.active_scene_toml().unwrap(), old);
        editor.redo().unwrap();
        assert_eq!(editor.project.active_scene_toml().unwrap(), new);
        editor.remove_entity(root).unwrap();
        let undo = &editor.undo.back().unwrap().scene.as_ref().unwrap().0;
        assert_eq!(
            undo.previous
                .entities
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            [root, child, 4]
        );
        let deleted = editor.project.active_scene_toml().unwrap();
        editor.undo().unwrap();
        assert_eq!(editor.project.active_scene_toml().unwrap(), new);
        let redo = &editor.redo.last().unwrap().scene.as_ref().unwrap().0;
        assert!(redo.previous.entities.is_empty());
        assert_eq!(redo.added.len(), 3);
        editor.redo().unwrap();
        assert_eq!(editor.project.active_scene_toml().unwrap(), deleted);
    }

    #[test]
    fn migrated_receivers_edit_undo_save_reopen_and_preview_independently() {
        use falx_runtime::scene::{Lightmap, PlanarReflection};

        // Output of migrate_cell_components.py on test_migrate_cell_components.LEGACY_SCENE.
        const PATH: &str = "assets/scenes/receivers.scene.toml";
        let bytes = include_bytes!("tests/attachments.scene.toml");
        let input = SceneToml::parse(PATH, bytes).unwrap();
        let mut files = DirectoryProject::new("Receivers").files;
        files.insert(PATH.into(), bytes.to_vec());
        let mut project = DirectoryProject::from_files(files).unwrap();
        project.switch_scene(input.uid).unwrap();
        let mut ed = Editor::new(project);
        let texture = AssetUid::parse("02e190e2-6e96-54b2-84a4-dbee6f324553").unwrap();
        let preview = ed.project.preview_scene().unwrap();
        assert_eq!(preview.entities, input.entities);
        assert_eq!(
            preview
                .dependencies()
                .iter()
                .filter(|&&id| id == texture)
                .count(),
            1
        );
        for (i, r) in preview.entities.iter().enumerate() {
            assert_eq!(r.id, [3, 5, 7, 9][i]);
            let renderer = r.require::<MeshRendererToml>().unwrap();
            assert_eq!(renderer.mesh, builtin_uids::cube_mesh());
            assert!(renderer.cast_shadow && !renderer.receive_shadow);
            assert_eq!(renderer.render_layer_mask, 1);
            let slot = &renderer.material_overrides[0];
            assert_eq!(
                (&*slot.slot, slot.lod, slot.material),
                ("main", Some(0), builtin_uids::default_material())
            );
            let map = r.read::<Lightmap>().unwrap();
            assert_eq!(map.is_some(), i & 1 != 0);
            if let Some(map) = map {
                assert_eq!(map.texture, texture);
                assert_eq!(map.uv_transform, [0.5, 0.25, 0.125, 0.]);
                assert_eq!(map.scale, 3.125);
                assert_eq!(map.dual_state, i == 3);
                assert_eq!(
                    map.baked_model,
                    (i == 3).then(|| r.require::<Pose>().unwrap().matrices().0.to_cols_array())
                );
            }
            assert_eq!(
                r.read::<PlanarReflection>().unwrap().map(|v| v.plane),
                (i & 2 != 0).then_some([0., 1., 0., -0.375])
            );
        }

        let row = |ed: &Editor| ed.project.active_scene_toml().unwrap().entities[0].clone();
        let full = &input.entities[3].components;
        ed.change_component(3, Lightmap::KEY, Some(full[Lightmap::KEY].clone()))
            .unwrap();
        ed.set_reflection_plane(3, Some([0., 1., 0., -0.375]))
            .unwrap();
        let both = row(&ed);
        for key in [Lightmap::KEY, PlanarReflection::KEY] {
            assert_eq!(both.components[key], full[key]);
            ed.change_component(3, key, None).unwrap();
            let mut without = both.clone();
            without.components.remove(key);
            assert_eq!(row(&ed), without);
            ed.undo().unwrap();
            assert_eq!(row(&ed), both);
            ed.redo().unwrap();
            assert_eq!(row(&ed), without);
            ed.undo().unwrap();
        }
        assert!(ed.set_reflection_plane(3, Some([0.; 4])).is_err());
        assert!(
            ed.edit_component_field(
                3,
                Lightmap::KEY,
                None,
                &["uv_transform".into()],
                Some(json!([1, 1, 1, 0]))
            )
            .is_err()
        );
        assert_eq!(row(&ed), both);
        let replacement = AssetUid::deterministic("test", "new-bake");
        ed.edit_component_field(
            3,
            Lightmap::KEY,
            None,
            &["texture".into()],
            Some(json!(replacement)),
        )
        .unwrap();
        ed.set_reflection_plane(3, Some([0., 0., 1., -0.5]))
            .unwrap();
        let saved = ed.project.to_zip_bytes().unwrap();
        let mut reopened = DirectoryProject::from_zip_bytes(&saved).unwrap();
        reopened.switch_scene(input.uid).unwrap();
        let play = reopened.active_scene_toml().unwrap().to_cooked().unwrap();
        assert_eq!(play.entities, ed.project.preview_scene().unwrap().entities);
        let r = &play.entities[0];
        assert_eq!(r.require::<Lightmap>().unwrap().texture, replacement);
        assert_eq!(
            r.require::<PlanarReflection>().unwrap().plane,
            [0., 0., 1., -0.5]
        );
        assert_eq!(
            r.components[MeshRendererToml::KEY],
            input.entities[0].components[MeshRendererToml::KEY]
        );
    }

    #[test]
    fn ordered_component_edits_survive_save_and_restore() {
        use falx_runtime::{fileloader::ecs_asset::FalxComponent, scene::components::*};
        let mut ed = Editor::new(DirectoryProject::new("Components"));
        ed.acknowledge_save();
        let root = ed.add_entity("empty", None, None).unwrap();
        let child = ed.add_entity("empty", Some(root), None).unwrap();
        let asset = AssetUid::deterministic("test", "layout");
        let behavior = AssetUid::deterministic("test", "behavior");
        ed.change_component(
            child,
            "falx.ui_document",
            Some(serde_json::json!({"version":1,"asset":asset})),
        )
        .unwrap();
        ed.change_component(root,"falx.behaviors",Some(serde_json::json!({"version":1,"bindings":[
            {"key":1,"enabled":true,"behavior":behavior,"overrides":{"panel":{"entity":child,"component":"falx.ui_document"}}}
        ]}))).unwrap();
        ed.edit_component_field(
            root,
            "falx.behaviors",
            Some(1),
            &["enabled".into()],
            Some(json!(false)),
        )
        .unwrap();
        assert!(
            ed.edit_component_field(
                root,
                "falx.behaviors",
                Some(9),
                &["enabled".into()],
                Some(json!(true))
            )
            .is_err()
        );
        let copy = ed.duplicate_entity(root).unwrap();
        ed.move_entity(copy, None, 0).unwrap();
        assert!(ed.move_entity(copy, Some(copy + 1), 0).is_err());
        assert!(ed.change_component(copy, Pose::KEY, None).is_err());
        let doc = ed.project.active_scene_toml().unwrap();
        assert_eq!(doc.entities[0].id, copy);
        assert_eq!(
            doc.entities[0].require::<Behaviors>().unwrap().bindings[0].overrides["panel"]["entity"],
            doc.entities[1].id
        );
        assert!(ed.remove_entity(child).is_err());
        ed.change_component(
            copy,
            EditorOnly::KEY,
            Some(serde_json::json!({"version":1})),
        )
        .unwrap();
        let saved = ed.project.to_zip_bytes().unwrap();
        let opened = DirectoryProject::from_zip_bytes(&saved).unwrap();
        let doc = opened.active_scene_toml().unwrap();
        assert!(doc.entities[0].read::<EditorOnly>().unwrap().is_some());
        assert!(
            !doc.for_play()
                .unwrap()
                .entities
                .iter()
                .any(|r| r.id == copy)
        );
        ed.undo().unwrap();
        assert!(
            ed.project.active_scene_toml().unwrap().entities[0]
                .read::<EditorOnly>()
                .unwrap()
                .is_none()
        );
        ed.redo().unwrap();
        ed.remove_entity(copy).unwrap();
        assert!(ed.add_entity("empty", None, None).unwrap() > copy + 1);
    }

    #[test]
    fn rejected_or_delayed_backend_refresh_preserves_edits() {
        let mut editor = Editor::new(DirectoryProject::new("Refresh"));
        editor.acknowledge_save();
        let source = editor.project.files.clone();
        let registry = editor.project.registry.clone();
        editor.rename_entity(4, "Newer".into()).unwrap();
        let before = editor.project.active_scene_toml().unwrap();
        let mut bad = source.clone();
        bad.insert("settings/render.toml".into(), b"broken[".to_vec());
        assert!(
            editor
                .sync_from_backend(registry.clone(), Some(bad), true)
                .is_err()
        );
        assert_eq!(editor.project.active_scene_toml().unwrap(), before);
        assert_eq!(editor.project.files, source);
        editor
            .sync_from_backend(registry, Some(source), true)
            .unwrap();
        assert_eq!(editor.project.active_scene_toml().unwrap(), before);
        assert!(editor.dirty());
        editor.undo().unwrap();
        assert!(!editor.dirty());
    }

    #[test]
    fn late_save_does_not_acknowledge_newer_edits_or_undo() {
        let mut editor = Editor::new(DirectoryProject::new("Save"));
        editor.acknowledge_save();
        let path = editor.project.active_scene_path().unwrap();
        let bytes = editor.project.files[&path].clone();
        editor.rename_entity(4, "Version 1".into()).unwrap();
        assert_eq!(
            editor.project.files[&path], bytes,
            "scene edit should not serialize the file"
        );
        editor.project.flush_scene().unwrap();
        let digest = hex_encode(&sha256(&editor.project.files[&path]));
        editor.rename_entity(4, "Version 2".into()).unwrap();
        editor.acknowledge_batch(BTreeMap::from([(path, digest)]), vec![]);
        assert!(editor.dirty());
        editor.undo().unwrap();
        assert!(!editor.dirty());
        editor.redo().unwrap();
        assert!(editor.dirty());
        editor.project.flush_scene().unwrap();
        editor.acknowledge_save();
        let path = "settings/views.json";
        editor.project.set_file(path.into(), b"second".to_vec());
        let digest = falx_runtime::foundation::binary::hex_encode(
            &falx_runtime::foundation::binary::sha256(b"first"),
        );
        editor.acknowledge_batch(BTreeMap::from([(path.to_owned(), digest)]), vec![]);
        assert!(editor.dirty());
        editor.project.set_file(path.into(), b"first".to_vec());
        assert!(!editor.dirty());
    }

    #[test]
    fn editor_startup_scene_gameplay_edit_and_world_play_isolation() {
        use falx_build::{
            cook::{LazyCooker, map::project_geometry},
            partition::ColumnCook,
        };
        use falx_runtime::fileloader::{mount::ColumnMap, world_format::cell_codec::Purpose};
        use falx_runtime::{
            application::Application,
            foundation::WorldId,
            gameplay::{PlayConfig, PlayStatus, WORLD_PLAY},
        };

        let mut editor = Editor::new(DirectoryProject::new("PieTest"));
        let entry_uid = editor.project.manifest.entry_scene;
        let second_uid = editor.create_scene("scenes", "arena").unwrap();

        // Configure editor_startup_scene distinct from entry_scene and verify reopen picks it.
        editor.project.manifest.editor_startup_scene = Some(second_uid);
        let manifest_bytes = editor.project.manifest.to_toml_bytes().unwrap();
        editor
            .project
            .set_file("project.toml".into(), manifest_bytes);
        let reopened = DirectoryProject::from_files(editor.project.files.clone()).unwrap();
        assert_eq!(reopened.manifest.entry_scene, entry_uid);
        assert_eq!(reopened.active_scene, second_uid);

        // Add a Rust behavior and bind it to Cube via component edit + Undo/Redo.
        let mut editor = Editor::new(reopened);
        let behavior_uid = AssetUid::deterministic("pie.test", "/gameplay/move_cube");
        editor.project.set_file(
            "gameplay/move_cube.rs".into(),
            b"pub struct Behavior;".to_vec(),
        );
        editor.project.set_file(
            "gameplay/move_cube.rs.meta".into(),
            format!("uid = \"{behavior_uid}\"\nimporter_version = 1\nkind = \"behavior\"\n")
                .into_bytes(),
        );
        editor.project.rescan().unwrap();
        editor.switch_scene(entry_uid).unwrap();
        editor.acknowledge_save();

        let key = "falx.behaviors";
        editor
            .change_component(
                4,
                key,
                Some(json!({"bindings":[{"key":1,"behavior":behavior_uid,"enabled":true}]})),
            )
            .unwrap();
        let attached = |e: &Editor| {
            e.project
                .active_scene_toml()
                .unwrap()
                .entities
                .iter()
                .find(|r| r.id == 4)
                .unwrap()
                .components
                .contains_key(key)
        };
        assert!(attached(&editor));
        editor.undo().unwrap();
        assert!(!attached(&editor));
        editor.redo().unwrap();
        assert!(attached(&editor));
        let cube = |project: &DirectoryProject| {
            project
                .active_scene_toml()
                .unwrap()
                .entities
                .iter()
                .find(|r| r.id == 4)
                .unwrap()
                .require::<Pose>()
                .unwrap()
        };
        let saved_pose = Pose {
            translation: [5., 1., 2.],
            ..cube(&editor.project)
        };
        editor.set_transform(4, saved_pose).unwrap();
        editor.acknowledge_save();
        let path = editor.project.active_scene_path().unwrap();
        let saved = editor.project.files[&path].clone();
        let edited = Pose {
            translation: [8., 1., 2.],
            rotation: [0.25, -0.75, 1.5],
            scale: [2., 0.5, 3.],
        };
        editor.set_transform(4, edited).unwrap();
        assert!(editor.dirty());
        let undo_len_before_play = editor.undo.len();

        // Freeze the live document once. Both Worlds consume the production layout.
        let snapshot = editor.project.active_scene_toml().unwrap();
        let assets = &editor.project.registry;
        let mut cooker = LazyCooker::new(&mut editor.project.files, assets);
        let mut root = |purpose| {
            let built = ColumnCook::new()
                .unwrap()
                .build_map_incremental(
                    &snapshot.0,
                    assets,
                    CookPlatform::Pc,
                    purpose,
                    &Default::default(),
                    |uid| {
                        project_geometry(
                            uid,
                            uid.to_string(),
                            cooker.cook_uid(uid, CookPlatform::Pc)?,
                        )
                    },
                )
                .unwrap();
            let key = falx_build::partition::world_manifest_uid_for_scene(entry_uid);
            let map = ColumnMap::decode(key, &built.entry.encode().unwrap()).unwrap();
            let uid = map.manifest.persistent_cell;
            map.prepare_cell(uid, &built.cells[&uid]).unwrap()
        };
        let edit = root(Purpose::Edit);
        let play = root(Purpose::Play);
        assert_eq!(
            editor.project.files[&path], saved,
            "Play must not save edits"
        );
        let mut app = Application::default();
        app.mount_column_map(edit, None, 640, 480).unwrap();
        app.set_active_world(WorldId(1)).unwrap();

        let main_cube = app.worlds[&WorldId(1)].source_id_to_entity[&4];
        assert_eq!(
            app.worlds[&WorldId(1)].ecs.get::<Pose>(main_cube),
            Some(&edited)
        );

        struct Move;
        impl falx_runtime::gameplay::GameplayHost for Move {
            fn on_update(
                &mut self,
                ctx: &mut falx_runtime::gameplay::GameplayContext<'_>,
                _dt: f32,
            ) -> falx_runtime::foundation::Result<()> {
                ctx.world
                    .ecs
                    .get_mut::<Pose>(ctx.owner.unwrap())
                    .unwrap()
                    .translation[0] = 30.;
                Ok(())
            }
        }
        let play_cfg = PlayConfig {
            factory: Some(|name| {
                if name == "/gameplay/move_cube" {
                    Some(Box::new(Move))
                } else {
                    None
                }
            }),
            world_id: WORLD_PLAY,
            ..Default::default()
        };
        app.mount_column_map(play, Some(play_cfg), 640, 480)
            .unwrap();
        let play_cube = app.worlds[&WORLD_PLAY].source_id_to_entity[&4];
        assert_eq!(
            app.worlds[&WORLD_PLAY].ecs.get::<Pose>(play_cube),
            Some(&edited)
        );
        // The host receives the behavior request only when its owner is live in Play.
        assert!(app.assets.get_behavior_by_uid(behavior_uid).is_none());
        app.frame(0.2).unwrap();
        let requests = app.drain_lifecycle_actions();
        assert!(requests.iter().any(|action| matches!(action,
            falx_runtime::residency::LifecycleAction::RequestLoad{uid,kind:falx_runtime::fileloader::uid::ResourceKind::Behavior,..} if *uid==behavior_uid)));
        let behavior = LazyCooker::new(&mut editor.project.files, &editor.project.registry)
            .cook_uid(behavior_uid, CookPlatform::Pc)
            .unwrap();
        app.install_streamed_asset(behavior_uid, behavior);
        app.frame(0.2).unwrap();

        // Gameplay changed its own component. No file or undo transaction was created.
        let moved = Pose {
            translation: [30., 1., 2.],
            ..edited
        };
        assert_eq!(
            app.worlds[&WORLD_PLAY].ecs.get::<Pose>(play_cube),
            Some(&moved)
        );
        assert_eq!(
            app.worlds[&WorldId(1)].ecs.get::<Pose>(main_cube),
            Some(&edited)
        );

        // Pause freezes WORLD_PLAY.
        app.set_play_paused(true);
        assert_eq!(app.play_session().unwrap().status, PlayStatus::Paused);
        app.frame(0.5).unwrap();
        assert_eq!(
            app.worlds[&WORLD_PLAY].ecs.get::<Pose>(play_cube),
            Some(&moved)
        );

        // Stop destroys WORLD_PLAY and restores WORLD_MAIN losslessly.
        app.stop_play_session(Some(WorldId(1)));
        assert!(!app.worlds.contains_key(&WORLD_PLAY));
        assert_eq!(app.active_world, Some(WorldId(1)));
        assert_eq!(editor.undo.len(), undo_len_before_play);
        assert_eq!(cube(&editor.project), edited);
        editor.undo().unwrap();
        assert_eq!(cube(&editor.project), saved_pose);
        editor.redo().unwrap();
        assert_eq!(cube(&editor.project), edited);
        editor.acknowledge_save();
        let mut restored = DirectoryProject::from_files(editor.project.files.clone()).unwrap();
        restored.switch_scene(entry_uid).unwrap();
        assert_eq!(cube(&restored), edited);
        assert_eq!(
            app.worlds[&WorldId(1)].ecs.get::<Pose>(main_cube),
            Some(&edited)
        );
    }

    #[test]
    fn secondary_camera_edits_are_targeted_and_undo_in_one_step() {
        let mut editor = Editor::new(DirectoryProject::new("Cameras"));
        let camera = |e: &Editor, id| {
            e.project
                .active_scene_toml()
                .unwrap()
                .entities
                .iter()
                .find(|entry| entry.id == id)
                .unwrap()
                .require::<CameraToml>()
                .unwrap()
        };
        let main = camera(&editor, 3);
        let id = editor.duplicate_entity(3).unwrap();
        let before = camera(&editor, id);
        assert!(!before.is_main);
        let mut shot = before.clone();
        shot.eye = [1., 2., 3.];
        shot.look_at = [1., 2., 2.];
        shot.exposure = 1.5;
        editor.set_entity_camera(id, shot.clone()).unwrap();
        let mut invalid = shot.clone();
        invalid.far = invalid.near;
        assert!(editor.set_entity_camera(id, invalid).is_err());
        assert_eq!(camera(&editor, 3), main);
        assert_eq!(camera(&editor, id), shot);
        editor
            .set_transform(
                id,
                Pose {
                    translation: [2., 2., 3.],
                    rotation: [0., std::f32::consts::FRAC_PI_2, 0.],
                    ..Default::default()
                },
            )
            .unwrap();
        let moved = camera(&editor, id);
        assert_eq!(moved.eye, [2., 2., 3.]);
        assert!((moved.look_at[0] - 1.).abs() < 1e-5);
        assert!((moved.look_at[2] - 3.).abs() < 1e-5);
        assert_eq!(camera(&editor, 3), main);
        editor.undo().unwrap();
        assert_eq!(camera(&editor, id), shot);
        editor.undo().unwrap();
        assert_eq!(camera(&editor, id), before);
    }

    #[test]
    fn post_process_transaction_round_trips_and_bypass_stays_local() {
        let mut project = DirectoryProject::new("Render test");
        let path = "settings/render.toml";
        let mut original = project.files[path].clone();
        original.extend_from_slice(b"\n[plugin]\nquality = 42\n");
        project.set_file(path.into(), original.clone());
        let mut editor = Editor::new(project);
        editor.acknowledge_save();
        editor.post_process_bypass = true;
        let mut value = editor.project.settings.post_process;
        editor.set_post_process(value).unwrap();
        assert!(!editor.dirty());
        assert!(editor.undo.is_empty());
        value.taa = true;
        value.history_weight = 1.5;
        assert!(editor.set_post_process(value).is_err());
        assert!(!editor.dirty());
        assert!(!editor.project.settings.post_process.taa);
        value.history_weight = 0.85;
        value.ao = true;
        value.ao_full_res = true;
        editor.set_post_process(value).unwrap();
        assert_eq!(editor.pending_file_sync().writes, [path]);
        let snapshot: serde_json::Value = serde_json::from_str(&editor.state_json()).unwrap();
        assert_eq!(snapshot["postProcessBypass"], true);
        assert_eq!(snapshot["postProcess"]["taa"], true);
        editor.undo().unwrap();
        assert_eq!(editor.project.files[path], original);
        assert!(!editor.dirty());
        assert!(editor.post_process_bypass);
        editor.redo().unwrap();
        let archive = editor.project.to_zip_bytes().unwrap();
        let reopened = Editor::new(DirectoryProject::from_zip_bytes(&archive).unwrap());
        assert_eq!(reopened.project.settings.post_process, value);
        assert!(!reopened.post_process_bypass);
        let file: toml::Value = toml::from_slice(&reopened.project.files[path]).unwrap();
        assert_eq!(file["plugin"]["quality"].as_integer(), Some(42));
        assert!(file["post_process"].get("bypass").is_none());
    }

    #[test]
    fn post_process_creates_missing_settings_and_undo_restores_absence() {
        let mut files = DirectoryProject::new("Legacy").files;
        let path = "settings/render.toml";
        files.remove(path);
        let mut editor = Editor::new(DirectoryProject::from_files(files).unwrap());
        editor.acknowledge_save();
        let settings = RenderQualitySettings {
            taa: true,
            ..Default::default()
        };
        editor.set_post_process(settings).unwrap();
        assert_eq!(editor.pending_file_sync().writes, [path]);
        editor.acknowledge_save();
        editor.undo().unwrap();
        assert_eq!(editor.pending_file_sync().deletes, [path]);
        assert!(!editor.project.files.contains_key(path));
        editor.redo().unwrap();
        assert!(!editor.dirty());
        assert_eq!(editor.project.settings.post_process, settings);
    }

    #[test]
    fn lighting_path_transaction_round_trips_and_undoes() {
        let mut project = DirectoryProject::new("LightingPath test");
        let path = "settings/render.toml";
        let mut original = project.files[path].clone();
        original.extend_from_slice(b"\n[plugin]\nquality = 7\n");
        project.set_file(path.into(), original.clone());
        let mut editor = Editor::new(project);
        editor.acknowledge_save();

        // No-op setting same default path produces no undo entry.
        editor.set_lighting_path(LightingPath::Deferred).unwrap();
        assert!(!editor.dirty());
        assert!(editor.undo.is_empty());

        editor
            .set_lighting_path(LightingPath::TiledForward)
            .unwrap();
        assert_eq!(editor.pending_file_sync().writes, [path]);
        let snapshot: serde_json::Value = serde_json::from_str(&editor.state_json()).unwrap();
        assert_eq!(snapshot["lightingPath"], "tiled_forward");

        editor.undo().unwrap();
        assert_eq!(
            editor.project.settings.lighting_path,
            LightingPath::Deferred
        );
        assert_eq!(editor.project.files[path], original);
        assert!(!editor.dirty());

        editor.redo().unwrap();
        assert_eq!(
            editor.project.settings.lighting_path,
            LightingPath::TiledForward
        );
        let archive = editor.project.to_zip_bytes().unwrap();
        let reopened = Editor::new(DirectoryProject::from_zip_bytes(&archive).unwrap());
        assert_eq!(
            reopened.project.settings.lighting_path,
            LightingPath::TiledForward
        );
        let file: toml::Value = toml::from_slice(&reopened.project.files[path]).unwrap();
        assert_eq!(file["plugin"]["quality"].as_integer(), Some(7));
    }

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
        mat.textures.insert("base_color_map".into(), Some(tex_uid));
        mat.params.insert(
            "roughness".into(),
            falx_runtime::fileloader::material_v2::ParamValue::F32(0.72),
        );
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
        assert!(
            new_meta.platforms.is_empty(),
            "auto-generated texture .meta must keep platforms empty"
        );
        new_meta.platforms.entry("pc".into()).or_default().format =
            Some(CookedPixelFormat::Bc3RgbaUnormSrgb);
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
        for mesh in
            editor.project.registry.records.values().filter(|r| {
                r.source_file == "assets/props/turret.glb" && r.kind == ResourceKind::Mesh
            })
        {
            let model = editor.project.registry.model(mesh.uid).unwrap();
            assert_eq!(model.levels[0].geometry, mesh.uid);
            assert!(
                editor
                    .project
                    .files
                    .contains_key(&falx_build::mesh_source::model_path(mesh.uid))
            );
        }
        let minsp =
            asset_ops::inspect_model(&mut editor.project, model_uid, CookPlatform::Web).unwrap();
        assert_eq!(minsp.animations.len(), 1);
        editor
            .override_model_slot(
                model_uid,
                &minsp.material_slots[0].slot_key,
                Some(mat_uid),
                CookPlatform::Web,
            )
            .unwrap();
        assert_eq!(
            editor.project.registry.model(model_uid).unwrap().slots[0].default_material,
            Some(mat_uid)
        );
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
        assert!(
            cloned_root
                .require::<DisplayName>()
                .unwrap()
                .value
                .contains("PropRoot")
        );
        assert_eq!(parent_id(cloned_root), None);

        let cloned_child = scene
            .entities
            .iter()
            .find(|e| parent_id(e) == Some(dup_root))
            .expect("duplicated subtree must contain cloned child");
        assert_ne!(cloned_child.id, child);
        assert_eq!(
            cloned_child.require::<DisplayName>().unwrap().value,
            "PropCube"
        );

        // Undo removes duplicated subtree, redo restores it
        editor.undo().unwrap();
        assert_eq!(
            editor.project.active_scene_toml().unwrap().entities.len(),
            before_count
        );
        editor.redo().unwrap();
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
        mat.params.insert(
            "roughness".into(),
            falx_runtime::fileloader::material_v2::ParamValue::F32(0.12),
        );
        editor.update_material(mat_uid, mat).unwrap();
        let h2 = hash_of(&editor);
        assert_eq!(h2.len(), 16);
        assert_ne!(h1, h2, "contentHash must change when material bytes change");
    }

    #[test]
    fn incremental_hashes_undo_and_selective_preview_cooking() {
        let mut editor = Editor::new(DirectoryProject::new("PerfTest"));
        let tex_uid = editor
            .import_asset("textures", "albedo.png", tiny_png([200, 120, 60, 255]))
            .unwrap();
        let cube = builtin_cube_mesh();
        let glb = build_sample_glb(
            &[("prop", &cube, Some(0))],
            &[("stone", [0.7, 0.7, 0.75, 1.0], 0.1, 0.7)],
            None,
        );
        let model_uid = editor.import_asset("models", "prop.glb", glb).unwrap();
        let mat_uid = editor.create_material("materials", "prop_mat").unwrap();
        let mut mat = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        mat.textures.insert("base_color_map".into(), Some(tex_uid));
        editor.update_material(mat_uid, mat).unwrap();
        let ent = editor.add_entity("mesh", None, Some(model_uid)).unwrap();
        editor.set_entity_material(ent, 0, Some(mat_uid)).unwrap();
        editor.acknowledge_save();
        assert!(!editor.dirty());

        let assert_hashes_match_full = |proj: &mut DirectoryProject| {
            proj.flush_scene().unwrap();
            let full: BTreeMap<String, String> = proj
                .files
                .iter()
                .filter(|(k, _)| !k.starts_with(".falx/"))
                .map(|(k, v)| (k.clone(), hex_encode(&sha256(v)[..16])))
                .collect();
            assert_eq!(
                proj.authoring_hashes(),
                full,
                "cached authoring_hashes must exactly match full SHA-256 computation"
            );
        };
        assert_hashes_match_full(&mut editor.project);

        // First selective cook populates loaded_keys with all dependencies
        let mut loaded_keys: BTreeMap<AssetUid, String> = BTreeMap::new();
        let (_scene1, batch1) = asset_ops::cook_active_scene_delta(
            &mut editor.project,
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert!(batch1.contains_key(&model_uid));
        assert!(batch1.contains_key(&mat_uid));
        assert!(batch1.contains_key(&tex_uid));

        // Transform + visibility edits must NOT re-cook any mesh/material/texture
        editor
            .set_transform(
                ent,
                Pose {
                    translation: [3.0, 1.0, -2.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                },
            )
            .unwrap();
        editor.set_visibility(ent, false).unwrap();
        assert!(editor.dirty());
        assert_hashes_match_full(&mut editor.project);

        let (scene2, batch2) = asset_ops::cook_active_scene_delta(
            &mut editor.project,
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert!(
            batch2.is_empty(),
            "transform/visibility edits must not re-decode unchanged assets, got {:?}",
            batch2.keys().collect::<Vec<_>>()
        );
        assert!(
            !scene2
                .entities
                .iter()
                .find(|e| e.id == ent)
                .unwrap()
                .require::<Visible>()
                .unwrap()
                .value
        );

        // Editing material roughness must ONLY re-cook that material, not its texture or mesh
        let mut mat2 = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        mat2.params.insert(
            "roughness".into(),
            falx_runtime::fileloader::material_v2::ParamValue::F32(0.22),
        );
        editor.update_material(mat_uid, mat2).unwrap();
        assert_hashes_match_full(&mut editor.project);

        let (_scene3, batch3) = asset_ops::cook_active_scene_delta(
            &mut editor.project,
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert_eq!(batch3.len(), 1);
        assert!(batch3.contains_key(&mat_uid));

        // Undo material edit -> re-cooks only the reverted material and preserves .falx/cache/
        let cache_count_before = editor
            .project
            .files
            .keys()
            .filter(|k| k.starts_with(".falx/cache/"))
            .count();
        assert!(cache_count_before > 0);
        editor.undo().unwrap();
        assert_hashes_match_full(&mut editor.project);
        let cache_count_after = editor
            .project
            .files
            .keys()
            .filter(|k| k.starts_with(".falx/cache/"))
            .count();
        assert_eq!(
            cache_count_after, cache_count_before,
            "undo must preserve derived .falx/cache/ entries"
        );
        let (_scene4, batch4) = asset_ops::cook_active_scene_delta(
            &mut editor.project,
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert_eq!(batch4.len(), 1);
        assert!(batch4.contains_key(&mat_uid));

        // Undo visibility + transform -> back to clean state
        editor.undo().unwrap();
        editor.undo().unwrap();
        assert!(!editor.dirty());
        assert_hashes_match_full(&mut editor.project);
    }

    #[test]
    fn bootstrap_and_mesh_decode_wait_for_explicit_consumers() {
        // Build a complete source project first, then strip all raw binary files (.png/.glb)
        // to simulate the backend /api/project/bootstrap payload.
        let mut full = Editor::new(DirectoryProject::new("BootstrapDemo"));
        let tex_uid = full
            .import_asset("textures", "albedo.png", tiny_png([180, 90, 60, 255]))
            .unwrap();
        let cube = builtin_cube_mesh();
        let glb = build_sample_glb(
            &[("prop", &cube, Some(0))],
            &[("steel", [0.7, 0.7, 0.75, 1.0], 0.8, 0.25)],
            None,
        );
        let model_uid = full.import_asset("models", "prop.glb", glb).unwrap();
        let mat_uid = full.create_material("materials", "prop_mat").unwrap();
        let mut mat = asset_ops::read_material_toml(&full.project, mat_uid).unwrap();
        mat.textures.insert("base_color_map".into(), Some(tex_uid));
        full.update_material(mat_uid, mat).unwrap();
        let ent = full.add_entity("mesh", None, Some(model_uid)).unwrap();
        full.set_entity_material(ent, 0, Some(mat_uid)).unwrap();

        full.project.flush_scene().unwrap();
        // Bootstrap clients only have the cooked binaries and authoring text.
        let (mesh_fcook, tex_fcook) = {
            let mut cooker =
                falx_build::cook::LazyCooker::new(&mut full.project.files, &full.project.registry);
            let mut cook = |uid| {
                cooker
                    .cook_uid(uid, CookPlatform::Web)
                    .unwrap()
                    .encode()
                    .unwrap()
            };
            (cook(model_uid), cook(tex_uid))
        };

        // Strip all non-text files (.png, .glb) and .falx/* to form lightweight bootstrap files.
        let text_files: BTreeMap<String, Vec<u8>> = full
            .project
            .files
            .iter()
            .filter(|(k, _)| {
                !k.starts_with(".falx/")
                    && (k.ends_with(".toml") || k.ends_with(".meta") || k.ends_with(".json"))
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        assert!(!text_files.contains_key("assets/textures/albedo.png"));
        assert!(!text_files.contains_key("assets/models/prop.glb"));

        let mut boot_proj =
            DirectoryProject::from_bootstrap(full.project.registry.clone(), text_files).unwrap();
        assert_eq!(boot_proj.manifest.name, "BootstrapDemo");

        let mut loaded_keys = BTreeMap::new();
        // Opening the document must not fetch missing binary payloads.
        let files_before = boot_proj.files.len();
        boot_proj.preview_scene().unwrap();
        assert_eq!(boot_proj.files.len(), files_before);
        let (native_delta, pending_remote) = asset_ops::cook_closure_streaming(
            &mut boot_proj,
            &[mat_uid, model_uid],
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert!(native_delta.contains_key(&mat_uid));
        assert!(pending_remote.contains(&model_uid));
        assert!(pending_remote.contains(&tex_uid));

        let CookedAsset::Texture(tex) = CookedAsset::decode_auto(&tex_fcook).unwrap() else {
            panic!("expected cooked texture");
        };
        let mut preview =
            asset_ops::inspect_resident_texture(&boot_proj, tex_uid, CookPlatform::Web, &tex, 99)
                .unwrap();
        assert_eq!(preview.preview_mip, preview.mip_count - 1);
        assert_eq!((preview.preview_width, preview.preview_height), (1, 1));
        assert_eq!(std::mem::take(&mut preview.preview_rgba).len(), 4);
        assert!(
            serde_json::to_value(&preview)
                .unwrap()
                .get("preview_rgba")
                .is_none()
        );

        // Returning to a map must recheck textures even when their material is still resident.
        let store = falx_runtime::scene::AssetStore::default();
        store.upsert_cooked(mat_uid, &native_delta[&mat_uid]);
        let (asset, _) = asset_ops::decode_cooked_asset_for_project(
            &boot_proj,
            tex_uid,
            &tex_fcook,
            &mut loaded_keys,
        )
        .unwrap();
        store.upsert_cooked_owned(tex_uid, asset);
        for evicted in [false, true] {
            if evicted {
                use falx_runtime::fileloader::uid::ResourceKind;
                assert!(store.evict_uid(ResourceKind::Texture, tex_uid));
            }
            let (delta, pending) = asset_ops::cook_play_assets(
                &mut boot_proj,
                vec![mat_uid],
                &store,
                CookPlatform::Web,
                &mut loaded_keys,
            )
            .unwrap();
            assert!(delta.is_empty());
            assert_eq!(pending, if evicted { vec![tex_uid] } else { vec![] });
        }

        // Decoding a mesh is also valid for CPU-only sampling. Only explicit consumers expand dependencies.
        let (decoded, new_deps) = asset_ops::decode_cooked_asset_for_project(
            &boot_proj,
            model_uid,
            &mesh_fcook,
            &mut loaded_keys,
        )
        .unwrap();
        assert!(matches!(decoded, CookedAsset::Mesh(_)));
        assert!(new_deps.is_empty());
        let new_deps = decoded.dependencies();
        assert!(
            !new_deps.is_empty(),
            "the mesh must retain its package references"
        );

        // Incremental cook_new_deps_streaming discovers only dependencies of `new_deps` without
        // re-scanning unrelated already-loaded entries (even if a sentinel key is stale).
        loaded_keys.insert(mat_uid, "stale-sentinel".to_owned());
        let (inc_delta, inc_remote) = asset_ops::cook_new_deps_streaming(
            &mut boot_proj,
            &new_deps,
            CookPlatform::Web,
            &mut loaded_keys,
        )
        .unwrap();
        assert!(
            !inc_delta.contains_key(&mat_uid),
            "incremental dep discovery must not re-scan unrelated loaded_keys"
        );
        assert!(
            inc_remote.is_empty() || inc_remote.iter().all(|u| *u != mat_uid),
            "unrelated material must not be re-enqueued"
        );
    }

    #[test]
    fn material_v2_inheritance_cascade_lock_switches_ghost_cleanup_and_srgb_fix() {
        use falx_runtime::fileloader::{material_v2::ParamValue, shader::VariantValue};
        let mut editor = Editor::new(DirectoryProject::new("MatV2Test"));
        let tex_uid = editor
            .import_asset("textures", "albedo.png", tiny_png([200, 120, 60, 255]))
            .unwrap();
        let ghost_tex = editor
            .import_asset(
                "textures",
                "unused_mask.png",
                tiny_png([128, 128, 128, 255]),
            )
            .unwrap();

        let master_uid = editor.create_material("materials", "master").unwrap();
        let child_uid = editor
            .create_material_instance("materials", "child", master_uid)
            .unwrap();
        let grand_uid = editor
            .create_material_instance("materials", "grand", child_uid)
            .unwrap();

        // Set master texture & roughness -> cascades to child & grandchild.
        let mut master = asset_ops::read_material_toml(&editor.project, master_uid).unwrap();
        master
            .params
            .insert("roughness".into(), ParamValue::F32(0.3));
        master
            .textures
            .insert("base_color_map".into(), Some(tex_uid));
        master
            .keywords
            .insert("USE_BASE_COLOR_MAP".into(), VariantValue::Bool(true));
        let (_, cascade) = editor
            .update_material_cascade(master_uid, master.clone())
            .unwrap();
        assert_eq!(
            cascade.len(),
            2,
            "must cascade to both child and grandchild"
        );
        for (duid, dc) in &cascade {
            let CookedAsset::Material(m) = dc else {
                panic!("expected material")
            };
            assert_eq!(m.params.get("roughness"), Some(&ParamValue::F32(0.3)));
            assert_eq!(m.textures.get("base_color_map"), Some(&Some(tex_uid)));
            assert!(*duid == child_uid || *duid == grand_uid);
        }

        // Inspect grandchild: 3-node inheritance chain + parent_resolved + texture diagnostics.
        let insp =
            asset_ops::inspect_material_v2(&editor.project, grand_uid, CookPlatform::Web).unwrap();
        assert_eq!(insp.inheritance_chain.len(), 3);
        assert_eq!(insp.inheritance_chain[0].uid, master_uid);
        assert_eq!(insp.inheritance_chain[1].uid, child_uid);
        assert_eq!(insp.inheritance_chain[2].uid, grand_uid);
        assert!(insp.overridden_params.is_empty());
        assert!(!insp.effective_lock_static_switches);
        let td = insp.texture_diagnostics.get("base_color_map").unwrap();
        assert!(td.is_srgb_meta, "albedo.png defaults to sRGB Color");

        // Lock static switches on master -> child cannot override keywords.
        master.lock_static_switches = true;
        editor.update_material_cascade(master_uid, master).unwrap();
        let mut child = asset_ops::read_material_toml(&editor.project, child_uid).unwrap();
        child
            .keywords
            .insert("USE_NORMAL_MAP".into(), VariantValue::Bool(true));
        assert!(
            editor
                .update_material_cascade(child_uid, child.clone())
                .is_err(),
            "child must be blocked from overriding keywords when ancestor locks static switches"
        );

        // Add a ghost texture override on child, then clean it while keeping active base_color_map.
        child.keywords.clear();
        child.textures.insert("ghost_slot".into(), Some(ghost_tex));
        editor.update_material_cascade(child_uid, child).unwrap();
        let (removed, _, _) = editor
            .clean_material_ghost_textures(child_uid, &["base_color_map".into()])
            .unwrap();
        assert_eq!(removed, vec!["ghost_slot".to_owned()]);
        let after = asset_ops::read_material_toml(&editor.project, child_uid).unwrap();
        assert!(!after.textures.contains_key("ghost_slot"));

        // 1-click sRGB fix flips Color (sRGB) -> Masks (Linear) and back to Color (sRGB).
        let (_, meta_linear) =
            asset_ops::fix_texture_srgb_meta(&mut editor.project, tex_uid, false).unwrap();
        assert!(
            meta_linear.contains("masks"),
            "expected linear Masks type: {meta_linear}"
        );
        let insp_lin =
            asset_ops::inspect_material_v2(&editor.project, grand_uid, CookPlatform::Web).unwrap();
        assert!(!insp_lin.texture_diagnostics["base_color_map"].is_srgb_meta);

        let (_, meta_srgb) =
            asset_ops::fix_texture_srgb_meta(&mut editor.project, tex_uid, true).unwrap();
        assert!(
            meta_srgb.contains("color"),
            "expected sRGB Color type: {meta_srgb}"
        );
        let insp_srgb =
            asset_ops::inspect_material_v2(&editor.project, grand_uid, CookPlatform::Web).unwrap();
        assert!(insp_srgb.texture_diagnostics["base_color_map"].is_srgb_meta);
    }

    #[test]
    fn material_v2_rejects_non_surface_shader_assignment() {
        let mut editor = Editor::new(DirectoryProject::new("ShaderDomainGuardTest"));
        let mat_uid = editor.create_material("materials", "guard_mat").unwrap();
        let base_mat = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();

        // 1. Built-in non-Surface shaders (shadow/skybox/tone-map/ui) must be rejected.
        for (bad_uid, expected_domain) in [
            (builtin_uids::shadow_shader(), "system"),
            (builtin_uids::skybox_shader(), "skybox"),
            (builtin_uids::tone_map_shader(), "post_process"),
            (builtin_uids::ui_shader(), "ui"),
        ] {
            let mut bad = base_mat.clone();
            bad.shader = Some(bad_uid);
            let err = editor
                .update_material_cascade(mat_uid, bad)
                .err()
                .expect("non-Surface built-in shader must be rejected");
            assert!(
                err.0.contains(expected_domain) && err.0.contains("surface"),
                "expected clear domain error mentioning '{expected_domain}' & 'surface', got: {err}"
            );
        }

        // 2. Project shader with @shader(domain(post_process)) must be rejected.
        let post_uid = AssetUid::deterministic("test.domain", "/assets/shaders/custom_post");
        editor.project.files.insert(
            "assets/shaders/custom_post.wesl".into(),
            b"@shader(domain(post_process), hidden)\nfn fs() {}\n".to_vec(),
        );
        editor.project.files.insert(
            "assets/shaders/custom_post.shader.toml".into(),
            format!(
                "uid = \"{}\"\nname = \"CustomPost\"\nsource = \"custom_post.wesl\"\n",
                post_uid.to_canonical()
            )
            .into_bytes(),
        );
        editor.project.rescan().unwrap();
        let mut bad_proj = base_mat.clone();
        bad_proj.shader = Some(post_uid);
        let err = editor
            .update_material_cascade(mat_uid, bad_proj)
            .err()
            .expect("project post_process shader must be rejected");
        assert!(
            err.0.contains("post_process"),
            "expected post_process rejection, got: {err}"
        );

        // 3. Built-in Surface shaders (Lit / Unlit) and custom Surface shader succeed.
        let custom_surface_uid =
            AssetUid::deterministic("test.domain", "/assets/shaders/custom_lit");
        editor.project.files.insert(
            "assets/shaders/custom_lit.wesl".into(),
            b"@shader(shading_model(default_lit), category(\"Character\"))\nfn eval_surface() {}\n"
                .to_vec(),
        );
        editor.project.files.insert(
            "assets/shaders/custom_lit.shader.toml".into(),
            format!(
                "uid = \"{}\"\nname = \"CustomLit\"\nsource = \"custom_lit.wesl\"\n",
                custom_surface_uid.to_canonical()
            )
            .into_bytes(),
        );
        editor.project.rescan().unwrap();

        for good_uid in [
            builtin_uids::lit_shader(),
            builtin_uids::unlit_shader(),
            custom_surface_uid,
        ] {
            let mut ok_mat = base_mat.clone();
            ok_mat.shader = Some(good_uid);
            editor.update_material_cascade(mat_uid, ok_mat).unwrap();
        }
    }

    #[test]
    fn drag_preview_coalesces_into_single_undo_and_cancel_restores_cleanly() {
        use falx_runtime::fileloader::material_v2::ParamValue;

        let mut editor = Editor::new(DirectoryProject::new("DragUndoTest"));
        let light_id = editor.add_entity("point_light", None, None).unwrap();
        editor.acknowledge_save();
        let initial_undo_len = editor.undo.len();

        // Multiple preview frames must not push to undo stack
        for v in [4.0, 5.5, 7.2] {
            editor
                .edit_component_field_with_mode(
                    light_id,
                    "falx.light",
                    None,
                    &["intensity".into()],
                    Some(serde_json::json!(v)),
                    false,
                    false,
                )
                .unwrap();
        }
        assert_eq!(
            editor.undo.len(),
            initial_undo_len,
            "preview must not grow undo stack"
        );

        // Cancel preview restores exact pre-drag value and clean dirty state
        editor
            .edit_component_field_with_mode(
                light_id,
                "falx.light",
                None,
                &["intensity".into()],
                None,
                false,
                true,
            )
            .unwrap();
        assert_eq!(editor.undo.len(), initial_undo_len);
        assert!(
            !editor.dirty(),
            "cancelled drag must not leave project dirty"
        );

        // Drag preview followed by commit produces exactly ONE undo entry
        editor
            .edit_component_field_with_mode(
                light_id,
                "falx.light",
                None,
                &["intensity".into()],
                Some(serde_json::json!(7.5)),
                false,
                false,
            )
            .unwrap();
        editor
            .edit_component_field_with_mode(
                light_id,
                "falx.light",
                None,
                &["intensity".into()],
                Some(serde_json::json!(8.5)),
                false,
                false,
            )
            .unwrap();
        editor
            .edit_component_field_with_mode(
                light_id,
                "falx.light",
                None,
                &["intensity".into()],
                Some(serde_json::json!(9.5)),
                true,
                false,
            )
            .unwrap();
        assert_eq!(
            editor.undo.len(),
            initial_undo_len + 1,
            "committed drag must push exactly 1 undo"
        );
        editor.undo().unwrap();
        let scene = editor.project.active_scene_toml().unwrap();
        let restored = scene
            .entities
            .iter()
            .find(|e| e.id == light_id)
            .unwrap()
            .require::<LightToml>()
            .unwrap();
        assert!(
            (restored.intensity - 6.0).abs() < 1e-4,
            "single undo must restore pre-drag intensity, got {}",
            restored.intensity
        );

        // Material 2.0 drag preview + commit coalesces into 1 undo entry and cancel restores cleanly
        let mat_uid = editor.create_material("materials", "drag_mat").unwrap();
        editor.acknowledge_save();
        let mat_undo_base = editor.undo.len();
        let orig = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        let mut p1 = orig.clone();
        p1.params.insert("roughness".into(), ParamValue::F32(0.2));
        editor
            .update_material_cascade_with_mode(mat_uid, Some(p1), false, false)
            .unwrap();
        assert_eq!(editor.undo.len(), mat_undo_base);
        editor
            .update_material_cascade_with_mode(mat_uid, None, false, true)
            .unwrap();
        assert_eq!(editor.undo.len(), mat_undo_base);
        assert!(!editor.dirty());

        let mut p2 = orig.clone();
        p2.params.insert("roughness".into(), ParamValue::F32(0.3));
        editor
            .update_material_cascade_with_mode(mat_uid, Some(p2), false, false)
            .unwrap();
        let mut p3 = orig.clone();
        p3.params.insert("roughness".into(), ParamValue::F32(0.8));
        editor
            .update_material_cascade_with_mode(mat_uid, Some(p3), true, false)
            .unwrap();
        assert_eq!(editor.undo.len(), mat_undo_base + 1);
        editor.undo().unwrap();
        let after_undo = asset_ops::read_material_toml(&editor.project, mat_uid).unwrap();
        assert_eq!(
            after_undo.params.get("roughness"),
            orig.params.get("roughness")
        );
    }

    #[test]
    fn edit_mode_streaming_pin_play_isolation_and_safe_save_invariant() {
        use falx_build::project::Source;
        use falx_runtime::application::Application;
        use falx_runtime::fileloader::ecs_asset::Document;
        use falx_runtime::fileloader::world_format::{LodMetric, WorldPartitionSettings};
        use falx_runtime::foundation::WorldId;
        use falx_runtime::gameplay::{PlayConfig, WORLD_PLAY};
        use falx_runtime::scene::components::{
            CellBox, CellBoxMode, LevelSpec, LodLevelSpec, LodSpec,
        };

        let mut editor = Editor::new(DirectoryProject::new("StreamEditTest"));
        let pers_id = editor.add_entity("persistent_cell", None, None).unwrap();
        let stream_id = editor.add_entity("streaming_cell", None, None).unwrap();
        let manual_id = editor.add_entity("cell_box", None, None).unwrap();
        {
            let sc = editor.project.active_scene_toml().unwrap();
            assert_eq!(
                sc.entities
                    .iter()
                    .find(|e| e.id == pers_id)
                    .unwrap()
                    .read::<CellBox>()
                    .unwrap()
                    .unwrap()
                    .mode,
                CellBoxMode::Persistent
            );
            assert_eq!(
                sc.entities
                    .iter()
                    .find(|e| e.id == stream_id)
                    .unwrap()
                    .read::<CellBox>()
                    .unwrap()
                    .unwrap()
                    .mode,
                CellBoxMode::AutoPartition
            );
            assert_eq!(
                sc.entities
                    .iter()
                    .find(|e| e.id == manual_id)
                    .unwrap()
                    .read::<CellBox>()
                    .unwrap()
                    .unwrap()
                    .mode,
                CellBoxMode::Manual
            );
        }

        let sub_uid = editor.create_scene("scenes/sublevels", "outpost").unwrap();
        let sub_path = editor
            .project
            .registry
            .get(sub_uid)
            .unwrap()
            .source_file
            .clone();

        // A lightless child Level with its own file and stable local IDs.
        let tower_mesh = builtin_uids::cube_mesh();
        let far_prop_mesh = builtin_uids::sphere_mesh();
        {
            let mut sub_doc = Document::new("scene", sub_uid, "Outpost".into());
            sub_doc.next_id = 10;
            let mut r = Record::new(1);
            r.put(DisplayName {
                value: "OutpostTower".into(),
            });
            r.put(Hierarchy {
                parent: None,
                order: 0,
            });
            r.put(Pose {
                translation: [0.0; 3],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            });
            r.put(Visible { value: true });
            r.put(new_renderer(tower_mesh, None, true));
            r.put(LodSpec {
                metric: LodMetric::Distance,
                lod_range: Some(200.0),
                levels: vec![LodLevelSpec { threshold: 200.0 }],
                ..LodSpec::default()
            });
            sub_doc.entities.push(r);
            let sub_bytes = Source::<false>(sub_doc).to_toml_bytes().unwrap();
            editor
                .project
                .update_native_asset_file(sub_uid, sub_path.clone(), sub_bytes)
                .unwrap();
        }
        let original_sub_bytes = editor.project.files[&sub_path].clone();

        // Enable [world_partition] on main scene, add a far auto-bucket prop at x=500,
        // and a Level placement at x=400 under Streaming.
        let mut main_scene = editor.project.active_scene_toml().unwrap();
        main_scene.world_partition = Some(WorldPartitionSettings {
            enabled: true,
            ..Default::default()
        });
        let next_base = main_scene.next_id;
        main_scene.next_id += 4;

        let mut far_prop = Record::new(next_base);
        far_prop.put(DisplayName {
            value: "FarAutoProp".into(),
        });
        far_prop.put(Hierarchy {
            parent: Some(stream_id),
            order: 0,
        });
        far_prop.put(Pose {
            translation: [500.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        far_prop.put(Visible { value: true });
        far_prop.put(new_renderer(far_prop_mesh, None, true));
        far_prop.put(LodSpec {
            metric: LodMetric::Distance,
            lod_range: Some(64.0),
            levels: vec![LodLevelSpec { threshold: 64.0 }],
            ..LodSpec::default()
        });

        let mut level = Record::new(next_base + 2);
        level.put(LodSpec {
            lod_range: Some(200.),
            ..Default::default()
        });
        level.put(DisplayName {
            value: "OutpostRef".into(),
        });
        level.put(Hierarchy {
            parent: Some(stream_id),
            order: 2,
        });
        level.put(Pose {
            translation: [400.0, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        });
        level.put(Visible { value: true });
        level.put(LevelSpec {
            scene: sub_uid,
            data_layers: vec!["outpost".into()],
        });

        main_scene.entities.push(far_prop);
        main_scene.entities.push(level);
        let main_path = editor.project.active_scene_path().unwrap();
        let main_bytes = main_scene.to_toml_bytes().unwrap();
        editor
            .project
            .update_native_asset_file(editor.project.active_scene, main_path.clone(), main_bytes)
            .unwrap();
        // Force AuthoringWorld reload from updated file.
        editor
            .project
            .set_file(main_path.clone(), editor.project.files[&main_path].clone());
        editor.acknowledge_save();

        // The edit World mounts the source. The game World keeps independent ownership.
        let mut app = Application::default();
        editor
            .mount_edit_streaming_world(&mut app, WorldId(1), 640, 480)
            .unwrap();
        // Editor commands are synchronous and survive source replacement by
        // stable ID. Rebuilding a preview must not itself run a gameplay tick.
        let path = (next_base + 2).to_string();
        assert!(!editor.streaming_request(&mut app, WorldId(1), "broken/path", "pin"));
        assert!(!editor.streaming_request(&mut app, WorldId(1), &path, "unknown"));
        assert!(!editor.streaming_request(&mut app, WORLD_PLAY, &path, "pin"));
        assert!(editor.streaming_request(&mut app, WorldId(1), &path, "pin"));
        assert!(editor.streaming_set_mode(&mut app, WorldId(1), false, true, 25.0));
        assert!(editor.streaming_set_data_layer(&mut app, WorldId(1), "outpost", false));
        editor
            .mount_edit_streaming_world(&mut app, WorldId(1), 640, 480)
            .unwrap();
        let edit = &app.worlds[&WorldId(1)];
        let state = edit.streaming_state().unwrap();
        assert!(state.load_all_override && !state.camera_streaming_enabled);
        assert_eq!(state.global_radius_scale, 10.);
        assert!(!state.is_data_layer_active("outpost"));
        assert!(app.lifecycle.entry(sub_uid, ResourceKind::Scene).is_none());
        assert!(editor.streaming_request(&mut app, WorldId(1), &path, "unpin"));
        assert!(!editor.streaming_request(&mut app, WorldId(1), &path, "unpin"));
        assert!(editor.streaming_set_mode(&mut app, WorldId(1), true, false, 1.));
        assert!(editor.streaming_set_data_layer(&mut app, WorldId(1), "outpost", true));
        let play_scene = editor
            .project
            .active_scene_toml()
            .unwrap()
            .to_cooked()
            .unwrap();
        app.start_play_session(
            PlayConfig {
                world_id: WORLD_PLAY,
                ..Default::default()
            },
            Some(editor.project.active_scene),
            &play_scene,
            640,
            480,
        )
        .unwrap();
        app.set_active_world(WorldId(1)).unwrap();

        app.set_camera(CameraPose {
            eye: [0.0, 5.0, 0.0],
            look_at: [400.0, 0.0, 0.0],
            fov_y: 0.8,
            near: 0.1,
            far: 2000.,
        })
        .unwrap();
        app.frame(0.016).unwrap();
        let world = &app.worlds[&WorldId(1)];
        assert_eq!(world.source_id_to_entity.len(), main_scene.entities.len());
        assert!(world.source_id_to_entity.contains_key(&next_base));
        assert!(editor.streaming_snapshot(&app, WorldId(1)).cells.is_empty());
        assert!(app.lifecycle.entry(sub_uid, ResourceKind::Scene).is_none());
        assert!(editor.streaming_request(&mut app, WorldId(1), &path, "pin"));
        app.frame(0.016).unwrap();
        assert!(app.lifecycle.entry(sub_uid, ResourceKind::Scene).is_some());
        assert_eq!(app.worlds[&WORLD_PLAY].mounted_cells().count(), 0);
        let sub = SceneToml::parse(&sub_path, &original_sub_bytes)
            .unwrap()
            .editor_scene()
            .unwrap();
        app.assets.upsert_scene(sub_uid, std::sync::Arc::new(sub));
        app.frame(0.016).unwrap();
        assert!(
            app.worlds[&WorldId(1)]
                .resolve_instance_path(&[next_base + 2, 1])
                .is_some()
        );
        assert!(
            app.worlds[&WORLD_PLAY]
                .resolve_instance_path(&[next_base + 2, 1])
                .is_none()
        );
        assert!(editor.streaming_request(&mut app, WorldId(1), &path, "unpin"));
        app.frame(0.016).unwrap();
        assert_eq!(app.worlds[&WorldId(1)].mounted_cells().count(), 0);
        // Saving the main file does not touch an unloaded Level.
        editor.rename_entity(4, "EditedCube".into()).unwrap();
        let pending = editor.pending_file_sync();
        assert!(pending.writes.contains(&main_path));
        assert!(
            !pending.writes.contains(&sub_path),
            "unloaded Level file must never be marked for overwrite on main scene save"
        );
        editor.project.flush_scene().unwrap();
        assert_eq!(
            editor.project.files[&sub_path], original_sub_bytes,
            "unloaded Level .scene.toml must stay byte-for-byte identical"
        );
        let saved_main = SceneToml::parse(&main_path, &editor.project.files[&main_path]).unwrap();
        assert!(
            saved_main.entities.iter().any(|e| e
                .read::<DisplayName>()
                .unwrap()
                .is_some_and(|n| n.value == "FarAutoProp")),
            "un-streamed auto-bucket entity must never be lost on save"
        );
        assert!(saved_main.world_partition.is_some());
    }

    #[test]
    fn renderer_edits_roundtrip_named_slots_and_logical_model() {
        let mut editor = Editor::new(DirectoryProject::new("NamedSlots"));
        let cube = builtin_uids::cube_mesh();
        let material = editor.create_material("materials", "named").unwrap();
        let entity = editor.add_entity("cube", None, None).unwrap();
        let read = |editor: &Editor| {
            editor
                .project
                .active_scene_toml()
                .unwrap()
                .entities
                .iter()
                .find(|r| r.id == entity)
                .unwrap()
                .require::<MeshRendererToml>()
                .unwrap()
        };
        let before = read(&editor);
        editor
            .set_entity_material(entity, 0, Some(material))
            .unwrap();
        let assigned = read(&editor);
        assert_eq!(assigned.mesh, cube);
        assert_eq!(assigned.material_overrides.len(), 1);
        assert_eq!(assigned.material_overrides[0].slot, "main");
        assert_eq!(assigned.material_overrides[0].material, material);
        assert!(editor.set_entity_material(entity, 1, None).is_err());
        editor.undo().unwrap();
        assert_eq!(read(&editor), before);
        editor.redo().unwrap();
        assert_eq!(read(&editor), assigned);
        let preview = editor.project.preview_scene().unwrap();
        assert!(preview.models.contains_key(&cube));
        let zip = editor.project.to_zip_bytes().unwrap();
        let reopened = Editor::new(DirectoryProject::from_zip_bytes(&zip).unwrap());
        assert_eq!(read(&reopened), assigned);
        assert_eq!(reopened.project.active_scene_toml().unwrap().version, 2);
    }

    #[test]
    fn compact_scene_save_and_reload_preserves_full_inspector_fields() {
        let mut editor = Editor::new(DirectoryProject::new("CompactInspector"));
        editor.acknowledge_save();
        let cam_id = editor.add_entity("empty", None, None).unwrap();
        editor
            .change_component(
                cam_id,
                "falx.camera",
                Some(json!({"eye": [0.0, 2.0, 5.0], "look_at": [0.0, 0.0, 0.0]})),
            )
            .unwrap();
        let light_id = editor.add_entity("empty", None, None).unwrap();
        editor
            .change_component(light_id, "falx.light", Some(json!({"kind": "directional"})))
            .unwrap();
        // Flush scene to compact TOML on disk, then re-open from ZIP to simulate full reload.
        let zip = editor.project.to_zip_bytes().unwrap();
        let main_path = editor.project.active_scene_path().unwrap();
        let raw_toml = String::from_utf8(editor.project.files[&main_path].clone()).unwrap();
        assert!(
            !raw_toml.contains("[entities.components.\"falx."),
            "{raw_toml}"
        );
        assert!(!raw_toml.contains("\"falx.visibility\""), "{raw_toml}");
        assert!(!raw_toml.contains("version = 1,"), "{raw_toml}");

        let reopened = Editor::new(DirectoryProject::from_zip_bytes(&zip).unwrap());
        let state: Value = serde_json::from_str(&reopened.state_json()).unwrap();
        let entities = state["scene"]["entities"].as_array().unwrap();
        let cam = entities.iter().find(|e| e["id"] == cam_id).unwrap();
        let cam_comp = &cam["components"]["falx.camera"];
        assert!(
            cam_comp.get("is_main").is_some(),
            "is_main must be hydrated in inspector: {cam_comp}"
        );
        assert!(
            cam_comp.get("fov_y").is_some(),
            "fov_y must be hydrated in inspector: {cam_comp}"
        );
        assert!(
            cam_comp.get("near").is_some(),
            "near must be hydrated in inspector: {cam_comp}"
        );
        assert!(
            cam_comp.get("far").is_some(),
            "far must be hydrated in inspector: {cam_comp}"
        );
        assert!(
            cam_comp.get("exposure").is_some(),
            "exposure must be hydrated in inspector: {cam_comp}"
        );
        assert_eq!(cam["visible"], json!(true));

        let light = entities.iter().find(|e| e["id"] == light_id).unwrap();
        let light_comp = &light["components"]["falx.light"];
        assert!(
            light_comp.get("cast_shadow").is_some(),
            "cast_shadow must be hydrated: {light_comp}"
        );
        assert!(
            light_comp.get("shadow_bias").is_some(),
            "shadow_bias must be hydrated: {light_comp}"
        );
        assert!(
            light_comp.get("intensity").is_some(),
            "intensity must be hydrated: {light_comp}"
        );
    }

    #[test]
    fn material_accepts_eval_post_shader_while_mesh_renderer_rejects_post_material() {
        let mut proj = DirectoryProject::new("PostDomainGuard");
        let post_shader_uid = AssetUid::deterministic("test.post", "/assets/shaders/vignette");
        proj.files.insert(
            "assets/shaders/vignette.shader.toml".into(),
            format!(
                "uid = \"{}\"\nname = \"Vignette\"\nsource = \"vignette.wesl\"\n",
                post_shader_uid.to_canonical()
            )
            .into_bytes(),
        );
        proj.files.insert(
            "assets/shaders/vignette.wesl".into(),
            r#"
@shader(domain(post_process), post_stage(after_tonemap), post_order(150))
@material_params
struct MaterialParams {
    @default(0.5)
    strength: f32,
};
fn eval_post(in_p: PostIn, mat: MaterialParams) -> vec4<f32> {
    return vec4<f32>(in_p.scene_color.rgb * (1.0 - mat.strength * 0.2), 1.0);
}
"#
            .as_bytes()
            .to_vec(),
        );
        let hidden_post_uid = AssetUid::deterministic("test.post", "/assets/shaders/internal_fx");
        proj.files.insert(
            "assets/shaders/internal_fx.shader.toml".into(),
            format!(
                "uid = \"{}\"\nname = \"InternalFx\"\nsource = \"internal_fx.wesl\"\n",
                hidden_post_uid.to_canonical()
            )
            .into_bytes(),
        );
        proj.files.insert(
            "assets/shaders/internal_fx.wesl".into(),
            "@shader(domain(post_process), hidden)\n@pass(role(post_internal))\n@fragment\nfn fs() -> @location(0) vec4<f32> { return vec4<f32>(0.0); }\n"
                .as_bytes()
                .to_vec(),
        );
        proj.rescan().unwrap();

        // Non-hidden eval_post shader is valid for a material asset; hidden internal post shader is rejected.
        crate::asset_ops::validate_material_shader_domain(&proj, post_shader_uid).unwrap();
        assert!(crate::asset_ops::validate_material_shader_domain(&proj, hidden_post_uid).is_err());

        let post_mat_uid = AssetUid::deterministic("test.post", "/assets/materials/vignette");
        proj.files.insert(
            "assets/materials/vignette.material.toml".into(),
            format!(
                "schema_version = 2\nuid = \"{}\"\nshader = \"{}\"\n",
                post_mat_uid.to_canonical(),
                post_shader_uid.to_canonical()
            )
            .into_bytes(),
        );
        proj.rescan().unwrap();

        let mut editor = Editor::new(proj);
        let cube_id = editor.add_entity("cube", None, None).unwrap();
        let err = editor
            .set_entity_material(cube_id, 0, Some(post_mat_uid))
            .unwrap_err()
            .0;
        assert!(
            err.contains("post_process") && err.contains("MeshRenderer"),
            "unexpected error: {err}"
        );
    }
}
