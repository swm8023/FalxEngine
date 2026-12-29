//! Commands issued by the editor run on the application's command schedule.
//! Resolve IDs against the selected World at execution time, after any remount.

use falx_runtime::{
    application::{Application, WorldCommand},
    fileloader::{
        cooked::{CellId, SceneAsset},
        uid::AssetUid,
    },
    foundation::{Result, WorldId},
    scene::{StreamRequest, StreamingSource},
};

pub(super) struct MountEditWorld {
    pub world_id: WorldId,
    pub uid: AssetUid,
    pub source: SceneAsset,
    pub width: u32,
    pub height: u32,
}

impl WorldCommand for MountEditWorld {
    type Reply = Result<()>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let previous = app
            .worlds
            .get(&self.world_id)
            .filter(|world| world.root_scene_uid() == self.uid);
        let mut holds = Vec::new();
        if let Some(world) = previous {
            for (&id, &entity) in &world.source_id_to_entity {
                let loads = world.stream_request_count(None, StreamRequest::LoadLevel(entity));
                let pins = world.stream_request_count(None, StreamRequest::PinLevel(entity));
                let keep = world.stream_request_count(None, StreamRequest::PinEntity(entity));
                if loads > 0 || pins > 0 || keep > 0 {
                    holds.push((id, loads, pins, keep));
                }
            }
        }
        let mode = previous.and_then(|w| w.streaming_state()).map(|state| {
            (
                state.camera_streaming_enabled,
                state.load_all_override,
                state.global_radius_scale,
                state.mount_budget,
                state
                    .data_layer_name_to_id
                    .keys()
                    .map(|name| (name.clone(), state.is_data_layer_active(name)))
                    .collect::<Vec<_>>(),
            )
        });
        // A direct source preview enters through the same loader as gameplay.
        // Retain authored keys only for this editor command. Later Level mounts
        // can already see the per-World editing flag.
        let hierarchy = self
            .source
            .entities
            .iter()
            .map(|row| Ok((row.id, row.require::<super::Hierarchy>()?)))
            .collect::<Result<Vec<_>>>()?;
        app.load_owned_world_in_slot(self.world_id, self.source, self.width, self.height)?;
        let world = app
            .worlds
            .get_mut(&self.world_id)
            .expect("loaded edit World");
        world.set_root_scene_uid(self.uid);
        world.set_source_editing(true);
        for (id, link) in hierarchy {
            world
                .ecs
                .entity_mut(world.source_id_to_entity[&id])
                .insert(link);
        }
        if let Some(view) = world.views.first() {
            world
                .ecs
                .entity_mut(view.main_camera)
                .insert(StreamingSource::default());
        }
        if let Some((camera, all, radius, budget, layers)) = mode
            && let Some(mut state) = world.streaming_state_mut()
        {
            state.camera_streaming_enabled = camera;
            state.load_all_override = all;
            state.global_radius_scale = radius;
            state.mount_budget = budget;
            for (name, on) in layers {
                state.set_data_layer(&name, on);
            }
        }
        for (id, loads, pins, keep) in holds {
            if let Some(&entity) = world.source_id_to_entity.get(&id) {
                for _ in 0..loads {
                    world.load_level(entity);
                }
                for _ in 0..pins {
                    world.pin_level(entity);
                }
                for _ in 0..keep {
                    world.pin_entity(entity);
                }
            }
        }
        Ok(())
    }
}

pub(super) enum InstanceAction {
    Retry,
    Load,
    Unload,
    Pin,
    Unpin,
    PinEntity,
    UnpinEntity,
}

pub(super) enum StreamingEdit {
    SetMode {
        camera_enabled: bool,
        load_all: bool,
        radius_scale: f32,
    },
    SetDataLayer {
        name: String,
        active: bool,
    },
    Instance {
        path: Vec<u32>,
        action: InstanceAction,
    },
    RetryAsset(AssetUid),
    RetryCell(CellId),
    PinCell {
        id: CellId,
        pin: bool,
    },
    UnloadCell(CellId),
}

impl StreamingEdit {
    pub(super) fn request(path: &str, action: &str) -> Option<Self> {
        let action = match action {
            "retry_asset" => return Some(Self::RetryAsset(AssetUid::parse(path).ok()?)),
            "retry_cell" => return Some(Self::RetryCell(CellId(path.parse().ok()?))),
            "retry" => InstanceAction::Retry,
            "load" => InstanceAction::Load,
            "unload" => InstanceAction::Unload,
            "pin" => InstanceAction::Pin,
            "unpin" => InstanceAction::Unpin,
            "pin_entity" => InstanceAction::PinEntity,
            "unpin_entity" => InstanceAction::UnpinEntity,
            _ => return None,
        };
        let path = path
            .split('/')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()
            .ok()?;
        Some(Self::Instance { path, action })
    }
}

pub(super) struct EditStreaming(pub WorldId, pub StreamingEdit);

impl WorldCommand for EditStreaming {
    type Reply = bool;

    fn apply(self, app: &mut Application) -> bool {
        let Some(world) = app.worlds.get_mut(&self.0) else {
            return false;
        };
        match self.1 {
            StreamingEdit::Instance { path, action } => {
                let Some(target) = world.resolve_instance_path(&path) else {
                    return false;
                };
                match action {
                    InstanceAction::Retry => world.retry_level(target, &mut app.lifecycle),
                    InstanceAction::Load => world.load_level(target),
                    InstanceAction::Unload => world.unload_level(target),
                    InstanceAction::Pin => world.pin_level(target),
                    InstanceAction::Unpin => world.unpin_level(target),
                    InstanceAction::PinEntity => world.pin_entity(target),
                    InstanceAction::UnpinEntity => world.unpin_entity(target),
                }
            }
            StreamingEdit::RetryAsset(uid) => {
                let Some(kind) = app
                    .lifecycle
                    .entries()
                    .find(|e| e.uid == uid && e.ref_count > 0)
                    .map(|e| e.kind)
                else {
                    return false;
                };
                app.lifecycle.retry_failed(uid, kind);
                true
            }
            StreamingEdit::RetryCell(id) => world.retry_cell(id, &mut app.lifecycle),
            StreamingEdit::SetMode {
                camera_enabled,
                load_all,
                radius_scale,
            } => {
                let Some(mut state) = world.streaming_state_mut() else {
                    return false;
                };
                state.camera_streaming_enabled = camera_enabled;
                state.load_all_override = load_all;
                if radius_scale.is_finite() && radius_scale > 0.0 {
                    state.global_radius_scale = radius_scale.clamp(0.1, 10.0);
                }
                true
            }
            StreamingEdit::PinCell { id, pin } => {
                world.streaming_state_mut().is_some_and(|mut s| {
                    if pin {
                        s.pin_cell(id)
                    } else {
                        s.unpin_cell(id)
                    }
                })
            }
            StreamingEdit::UnloadCell(id) => world
                .streaming_state_mut()
                .is_some_and(|mut s| s.force_unload_cell(id)),
            StreamingEdit::SetDataLayer { name, active } => world
                .streaming_state_mut()
                .is_some_and(|mut s| s.set_data_layer(&name, active)),
        }
    }
}

pub(super) struct EvictUnused;

impl WorldCommand for EvictUnused {
    type Reply = usize;

    fn apply(self, app: &mut Application) -> usize {
        app.reclaim_unused_now().len()
    }
}
