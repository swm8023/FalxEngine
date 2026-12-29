//! Synchronous operations used between frames. They must also work in a paused
//! editor and before the first game tick.
use super::*;
use crate::fileloader::cooked::CookedAsset;
use std::sync::Arc;

pub(super) enum Source {
    Scene(SceneAsset),
    Partition(Arc<WorldManifest>, Arc<CellAsset>),
    Columns(crate::fileloader::mount::ColumnCell),
}

pub(super) enum Destination {
    Reset,
    Slot(WorldId),
    Play(PlayConfig, Option<AssetUid>),
}

pub(super) struct Mount(pub Source, pub Destination, pub u32, pub u32);

impl WorldCommand for Mount {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Self::Reply {
        let Mount(source, destination, width, height) = self;
        let id = match &destination {
            Destination::Reset => WorldId(1),
            Destination::Slot(id) => *id,
            Destination::Play(config, _) => config.world_id,
        };
        let target = TargetId(1);
        let view = ViewId(id.0);
        // Construct first. A broken file must not tear down a working scene.
        let (mut world, records): (_, &[_]) = match &source {
            Source::Columns(root) => (
                World::from_column_map(id, root.clone(), &app.assets, width, height, target, view)?,
                // The gameplay reconciliation pass reads Behaviors from ECS.
                &[],
            ),
            Source::Scene(scene) => (
                World::from_scene_asset(id, scene, &app.assets, width, height, target, view)?,
                &scene.entities,
            ),
            Source::Partition(manifest, persistent) => (
                World::from_world_manifest(
                    id,
                    manifest.clone(),
                    persistent,
                    &app.assets,
                    width,
                    height,
                    target,
                    view,
                )?,
                &persistent.entities,
            ),
        };
        if !matches!(destination, Destination::Slot(_)) {
            app.release_transition();
            if let Some(mut existing) = app.play_session.take()
                && let Some(old) = app.worlds.get_mut(&existing.config.world_id)
            {
                existing.stop_host(old, &app.assets, &mut app.lifecycle);
            }
            app.pending_input_events.clear();
            app.pending_window_commands.clear();
            app.pending_ui_passes.clear();
        }
        if matches!(destination, Destination::Reset) {
            for old in app.worlds.values_mut() {
                old.release_all_leases(&mut app.lifecycle);
            }
            app.reclaim_unused_now();
            app.worlds.clear();
            app.render_scenes.clear();
            app.targets.clear();
            app.pending_streaming_outputs.clear();
            app.active_world = Some(id);
            app.last_tick = None;
        } else if let Some(old) = app.worlds.get_mut(&id) {
            old.release_all_leases(&mut app.lifecycle);
            app.pending_streaming_outputs
                .retain(|(slot, _)| *slot != id);
        }
        let play = matches!(destination, Destination::Play(..));
        if let Destination::Play(config, uid) = destination {
            if let Some(uid) = uid {
                world.set_root_scene_uid(uid);
            }
            let dpi = app.viewport_dpi_scale.clamp(0.5, 4.);
            let mut input = InputState::default();
            input.set_viewport(width.max(1) as f32 / dpi, height.max(1) as f32 / dpi, dpi);
            world.ecs.insert_resource(input);
            let mut ws = app.window_state.clone();
            ws.physical_size = [width.max(1), height.max(1)];
            ws.logical_size = [width.max(1) as f32 / dpi, height.max(1) as f32 / dpi];
            ws.dpi_scale = dpi;
            world.ecs.insert_resource(ws);
            ensure_ui_resources(&mut world.ecs);
            let mut session = PlaySession::new(config);
            session.bind_entities(uid, records);
            app.play_session = Some(session);
        }
        world.retain_root_files(&app.assets, &mut app.lifecycle);
        app.worlds.insert(id, world);
        app.render_scenes.insert(id, RenderScene::new(id));
        app.targets.entry(target).or_insert(RenderTarget {
            id: target,
            width: width.max(1),
            height: height.max(1),
            kind: TargetKind::Present,
        });
        if play {
            app.set_active_world(id)?;
            app.activation = app.activation.wrapping_add(1);
            app.last_tick = None;
        }
        Ok(())
    }
}

pub(super) enum ViewCommand {
    Activate(WorldId),
    Effects(WorldId, PostProcessSettings, bool),
    Transform(WorldId, u32, Transform),
    Orthographic(Option<f32>),
    Camera(CameraPose),
}

impl WorldCommand for ViewCommand {
    type Reply = Result<()>;
    fn apply(self, app: &mut Application) -> Self::Reply {
        match self {
            Self::Activate(id) => app.apply_set_active_world(id),
            Self::Effects(id, settings, bypass) => app.apply_set_post_process(id, settings, bypass),
            Self::Transform(id, source, transform) => {
                app.apply_update_transform(id, source, transform)
            }
            Self::Orthographic(height) => app.apply_set_orthographic_height(height),
            Self::Camera(pose) => app.apply_set_camera(pose),
        }
    }
}

pub(super) enum Control {
    Resize(u32, u32),
    Pause(bool),
    Stop(Option<WorldId>),
    Cut,
}
impl WorldCommand for Control {
    type Reply = ();
    fn apply(self, app: &mut Application) {
        match self {
            Self::Resize(w, h) => app.apply_resize(w, h),
            Self::Pause(paused) => app.apply_set_play_paused(paused),
            Self::Stop(restore) => app.apply_stop_play_session(restore),
            Self::Cut => app.activation = app.activation.wrapping_add(1),
        }
    }
}

pub(super) struct SceneSwitch;
impl WorldCommand for SceneSwitch {
    type Reply = Result<bool>;
    fn apply(self, app: &mut Application) -> Self::Reply {
        app.apply_pending_scene_switch()
    }
}

pub(super) struct Reclaim;
impl WorldCommand for Reclaim {
    type Reply = Vec<(AssetUid, ResourceKind)>;
    fn apply(self, app: &mut Application) -> Self::Reply {
        let evicted = app.lifecycle.evict_unused_now(app.number);
        app.apply_evicted_assets(evicted.clone());
        evicted
    }
}

/// Results from host IO, GPU and preview caches. The host validates its
/// generation and ticket before submitting a completed read.
pub enum AssetCommand {
    Budget(AssetBudgetConfig),
    Ready(AssetUid, ResourceKind, u64, u64),
    Failed(AssetUid, String),
    Retry(AssetUid, ResourceKind),
    Gpu(Vec<GpuResidencyEvent>),
    ResetGpu,
    Preload(Vec<(AssetUid, Arc<CookedAsset>)>),
    Manifest(AssetUid, Option<AssetUid>),
    Remove(AssetUid, ResourceKind),
}

impl WorldCommand for AssetCommand {
    type Reply = ();
    fn apply(self, app: &mut Application) {
        match self {
            Self::Budget(budget) => app.lifecycle.set_budget(budget),
            Self::Ready(uid, kind, version, bytes) => {
                app.lifecycle.on_cpu_ready(uid, kind, version, bytes)
            }
            Self::Failed(uid, error) => app.lifecycle.fail_read(uid, error),
            Self::Retry(uid, kind) => app.lifecycle.retry_failed(uid, kind),
            Self::ResetGpu => {
                app.lifecycle.reset_gpu_residency(|kind, uid| {
                    if app.assets.has_upload_payload(kind, uid) {
                        return true;
                    }
                    app.assets.evict_uid(kind, uid);
                    false
                });
            }
            Self::Gpu(events) => {
                for event in events {
                    app.lifecycle.on_gpu_event(event);
                }
            }
            Self::Preload(batch) => app.assets.load_cooked_batch(&batch),
            Self::Manifest(uid, Some(manifest)) => {
                app.assets.register_world_manifest(uid, manifest)
            }
            Self::Manifest(uid, None) => app.assets.unregister_world_manifest(uid),
            Self::Remove(uid, kind) => {
                if app.assets.evict_uid(kind, uid) {
                    app.lifecycle.retire_cached_payload(uid, kind);
                }
            }
        }
    }
}

pub(super) struct Install(pub AssetUid, pub CookedAsset);
impl WorldCommand for Install {
    type Reply = ();
    fn apply(self, app: &mut Application) {
        let Install(uid, asset) = self;
        let kind = asset.kind();
        app.assets.upsert_cooked_owned(uid, asset);
        let bytes = app.assets.cpu_bytes_of(kind, uid);
        let version = app.assets.resident_version(kind, uid).unwrap_or(1);
        app.lifecycle.on_cpu_ready(uid, kind, version, bytes);
    }
}
