use crate::ecs::EcsWorldExt;
use crate::fileloader::cooked::{CellAsset, SceneAsset, WorldManifest};
use crate::fileloader::uid::{AssetUid, ResourceKind};
use crate::foundation::{
    CameraPose, Error, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::gameplay::{PlayConfig, PlaySession, WORLD_PLAY};
use crate::input::{InputEvent, InputState};
use crate::render::{
    Frame, RenderCamera, RenderPipeline, RenderQualitySettings, RenderScene,
    RenderTarget,
    SceneDelta, TargetKind, render_frame,
};
use crate::residency::{
    AssetBudgetConfig, AssetLifecycleManager, GpuResidencyEvent, LifecycleAction,
};
use crate::scene::{AssetStore, Camera, Pose, StreamingStepOutput, World};
use crate::ui::{UiPass, ensure_ui_resources};
use crate::window::{WindowCommand, WindowState};
mod commands;
mod systems;
mod world_frame;
pub use commands::AssetCommand;
use commands::{Control, Destination, Install, Mount, Reclaim, SceneSwitch, Source, ViewCommand};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
pub use systems::WorldCommand;
pub use world_frame::FrameView;
pub(crate) use world_frame::{SimulationTime, WorldSchedules};

#[cfg(any(
    all(target_arch = "wasm32", feature = "wgpu-backend"),
    all(windows, feature = "native-editor")
))]
pub mod browser;

#[derive(crate::ecs::Resource)]
pub struct Application {
    driver: Option<Box<systems::Driver>>,
    in_schedule: bool,
    /// Residency policy shared with the renderer. Legacy callers keep exact ECS selection.
    pub submission_mode: crate::render::driven::SubmissionMode,
    pub assets: AssetStore,
    pub lifecycle: AssetLifecycleManager,
    pub worlds: BTreeMap<WorldId, World>,
    pub render_scenes: HashMap<WorldId, RenderScene>,
    pub pipelines: HashMap<PipelineId, RenderPipeline>,
    pub targets: HashMap<TargetId, RenderTarget>,
    pub active_world: Option<WorldId>,
    pub play_session: Option<PlaySession>,
    pending_gpu_evictions: Vec<(AssetUid, ResourceKind)>,
    pending_streaming_outputs: Vec<(WorldId, StreamingStepOutput)>,
    pending_input_events: Vec<InputEvent>,
    window_state: WindowState,
    pending_window_commands: Vec<WindowCommand>,
    transition: Vec<crate::residency::AssetLease>,
    viewport_dpi_scale: f32,
    pending_ui_passes: Vec<UiPass>,
    activation: u64,
    last_tick: Option<f64>,
    number: u64,
}

impl Default for Application {
    fn default() -> Self {
        let mut pipelines = HashMap::new();
        pipelines.insert(PipelineId(2), RenderPipeline::forward_pbr(PipelineId(2)));
        Self {
            driver: None,
            in_schedule: false,
            submission_mode: Default::default(),
            assets: AssetStore::default(),
            lifecycle: AssetLifecycleManager::default(),
            worlds: BTreeMap::new(),
            render_scenes: HashMap::new(),
            pipelines,
            targets: HashMap::new(),
            active_world: None,
            play_session: None,
            pending_gpu_evictions: Vec::new(),
            pending_streaming_outputs: Vec::new(),
            pending_input_events: Vec::new(),
            window_state: WindowState::default(),
            pending_window_commands: Vec::new(),
            transition: Vec::new(),
            viewport_dpi_scale: 1.0,
            pending_ui_passes: Vec::new(),
            activation: 0,
            last_tick: None,
            number: 0,
        }
    }
}

impl Application {
    pub fn set_asset_budget(&mut self, budget: AssetBudgetConfig) {
        self.dispatch(AssetCommand::Budget(budget))
    }

    pub fn apply_gpu_residency_events(
        &mut self,
        events: impl IntoIterator<Item = GpuResidencyEvent>,
    ) {
        let events: Vec<_> = events.into_iter().collect();
        if !events.is_empty() {
            self.dispatch(AssetCommand::Gpu(events));
        }
    }

    pub fn drain_lifecycle_actions(&mut self) -> Vec<LifecycleAction> {
        self.lifecycle.drain_actions()
    }

    pub fn drain_gpu_evictions(&mut self) -> Vec<(AssetUid, ResourceKind)> {
        std::mem::take(&mut self.pending_gpu_evictions)
    }

    pub fn drain_streaming_outputs(&mut self) -> Vec<(WorldId, StreamingStepOutput)> {
        std::mem::take(&mut self.pending_streaming_outputs)
    }

    pub fn window_state(&self) -> &WindowState {
        &self.window_state
    }

    pub fn window_state_mut(&mut self) -> &mut WindowState {
        &mut self.window_state
    }

    pub fn set_window_state(&mut self, state: WindowState) {
        self.window_state = state;
    }

    pub fn set_pie_embedded(&mut self, embedded: bool) {
        self.window_state.is_pie_embedded = embedded;
    }

    pub fn take_window_commands(&mut self) -> Vec<WindowCommand> {
        std::mem::take(&mut self.pending_window_commands)
    }

    fn apply_evicted_assets(&mut self, evicted: Vec<(AssetUid, ResourceKind)>) {
        for (uid, kind) in evicted {
            if matches!(kind, ResourceKind::WorldManifest | ResourceKind::Cell) {
                for world in self.worlds.values_mut() {
                    world.evict_column_file(uid, kind);
                }
            }
            self.assets.evict_uid(kind, uid);
            self.pending_gpu_evictions.push((uid, kind));
        }
    }

    pub fn reclaim_unused_now(&mut self) -> Vec<(AssetUid, ResourceKind)> {
        self.dispatch(Reclaim)
    }

    pub fn load_scene_asset(&mut self, scene: &SceneAsset, width: u32, height: u32) -> Result<()> {
        self.dispatch(Mount(
            Source::Scene(scene.clone()),
            Destination::Reset,
            width,
            height,
        ))
    }

    /// Explicit column-directory entry point. Build the complete replacement
    /// before retiring any views, requests or leases in the previous World.
    pub fn mount_column_map(
        &mut self,
        root: crate::fileloader::mount::ColumnCell,
        play: Option<PlayConfig>,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let dest = match play {
            Some(cfg) => Destination::Play(cfg, Some(root.map.entry().manifest.world_uid)),
            None => Destination::Slot(WorldId(1)),
        };
        self.dispatch(Mount(Source::Columns(root), dest, width, height))
    }

    /// Edit, isolated Play and package boot all use the same cached pair.
    pub fn mount_cached_map(
        &mut self,
        entry: AssetUid,
        play: Option<PlayConfig>,
        width: u32,
        height: u32,
    ) -> Result<()> {
        let (_, m) = self
            .assets
            .world_manifest_by_uid(entry)
            .ok_or_else(|| crate::foundation::Error("missing Map entry".into()))?;
        let root = self
            .assets
            .map_cell(&m, m.persistent_cell)?
            .ok_or_else(|| crate::foundation::Error("missing Map directory".into()))?;
        self.mount_column_map(root, play, width, height)
    }

    pub fn load_world_manifest(
        &mut self,
        manifest: WorldManifest,
        persistent_cell: &CellAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.dispatch(Mount(
            Source::Partition(manifest.into(), persistent_cell.clone().into()),
            Destination::Reset,
            width,
            height,
        ))
    }

    pub fn load_owned_world_in_slot(
        &mut self,
        world_id: WorldId,
        scene: SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.dispatch(Mount(
            Source::Scene(scene),
            Destination::Slot(world_id),
            width,
            height,
        ))
    }

    pub fn load_world_in_slot(
        &mut self,
        world_id: WorldId,
        scene: &SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.load_owned_world_in_slot(world_id, scene.clone(), width, height)
    }

    pub fn load_world_manifest_in_slot(
        &mut self,
        world_id: WorldId,
        manifest: WorldManifest,
        persistent_cell: &CellAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.dispatch(Mount(
            Source::Partition(manifest.into(), persistent_cell.clone().into()),
            Destination::Slot(world_id),
            width,
            height,
        ))
    }

    pub fn set_active_world(&mut self, id: WorldId) -> Result<()> {
        self.dispatch(ViewCommand::Activate(id))
    }

    fn apply_set_active_world(&mut self, id: WorldId) -> Result<()> {
        ensure(self.worlds.contains_key(&id), "world not found")?;
        if self.active_world != Some(id) {
            self.activation = self.activation.wrapping_add(1);
            self.last_tick = None;
        }
        self.active_world = Some(id);
        Ok(())
    }

    pub fn set_post_process(
        &mut self,
        id: WorldId,
        settings: RenderQualitySettings,
        bypass: bool,
    ) -> Result<()> {
        self.dispatch(ViewCommand::Effects(id, settings, bypass))
    }

    fn apply_set_post_process(
        &mut self,
        id: WorldId,
        settings: RenderQualitySettings,
        bypass: bool,
    ) -> Result<()> {
        settings.validate()?;
        let world = self
            .worlds
            .get_mut(&id)
            .ok_or_else(|| Error("world not found".into()))?;
        if world.bypass_post_process != bypass && self.active_world == Some(id) {
            self.activation = self.activation.wrapping_add(1);
        }
        world.post_process = settings;
        world.bypass_post_process = bypass;
        Ok(())
    }

    /// Keep ECS identity and animation state during interactive transforms.
    pub fn update_transform(&mut self, id: WorldId, source: u32, transform: Pose) -> Result<()> {
        self.dispatch(ViewCommand::Transform(id, source, transform))
    }

    fn apply_update_transform(&mut self, id: WorldId, source: u32, transform: Pose) -> Result<()> {
        ensure(transform.valid(), "invalid transform")?;
        let world = self
            .worlds
            .get_mut(&id)
            .ok_or_else(|| Error("world not found".into()))?;
        let entity = *world
            .source_id_to_entity
            .get(&source)
            .ok_or_else(|| Error(format!("entity {source} not found")))?;
        world.ecs.try_insert_component(entity, transform)
    }

    /// Convert host monotonic seconds to a simulation step. Treat suspended
    /// tabs, breakpoints and minimized windows as cuts, not giant motions.
    pub fn elapsed_seconds(&mut self, now: f64) -> f32 {
        let Some(previous) = self.last_tick.replace(now) else {
            return 1. / 60.;
        };
        let elapsed = now - previous;
        if elapsed > 0. && elapsed <= 0.5 {
            elapsed as f32
        } else {
            self.activation = self.activation.wrapping_add(1);
            1. / 60.
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        self.dispatch(Control::Resize(width, height))
    }

    fn apply_resize(&mut self, width: u32, height: u32) {
        for t in self
            .targets
            .values_mut()
            .filter(|t| t.kind == TargetKind::Present)
        {
            t.width = width.clamp(1, 8192);
            t.height = height.clamp(1, 8192);
        }
        for world in self.worlds.values_mut() {
            for v in &mut world.views {
                if let Some(t) = self.targets.get(&v.viewport.target) {
                    v.viewport.width = t.width;
                    v.viewport.height = t.height;
                }
            }
        }
    }

    pub fn camera_pose(&self) -> Option<CameraPose> {
        let wid = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied())?;
        let w = self.worlds.get(&wid)?;
        w.views
            .first()
            .and_then(|v| w.ecs.get::<Camera>(v.main_camera).map(|c| c.pose))
    }

    /// Invalidate temporal colour, motion and exposure histories across a hard cut.
    pub fn camera_cut(&mut self) {
        self.dispatch(Control::Cut)
    }

    pub fn set_orthographic_height(&mut self, height: Option<f32>) -> Result<()> {
        self.dispatch(ViewCommand::Orthographic(height))
    }

    fn apply_set_orthographic_height(&mut self, height: Option<f32>) -> Result<()> {
        ensure(
            height.is_none_or(|h| h.is_finite() && h > 0.),
            "invalid orthographic height",
        )?;
        let view = self
            .active_world
            .and_then(|id| self.worlds.get_mut(&id))
            .and_then(|world| world.views.first_mut())
            .ok_or_else(|| Error("active viewport missing".into()))?;
        view.orthographic_height = height;
        Ok(())
    }

    pub fn set_camera(&mut self, pose: CameraPose) -> Result<()> {
        self.dispatch(ViewCommand::Camera(pose))
    }

    fn apply_set_camera(&mut self, pose: CameraPose) -> Result<()> {
        ensure(pose.valid(), "invalid camera")?;
        let wid = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied());
        if let Some(wid) = wid
            && let Some(w) = self.worlds.get_mut(&wid)
        {
            for e in w.views.iter().map(|v| v.main_camera) {
                if let Some(mut c) = w.ecs.get_mut::<Camera>(e) {
                    c.pose = pose;
                }
            }
        }
        Ok(())
    }

    pub fn set_frame_number(&mut self, number: u64) {
        self.number = number;
    }

    pub fn push_input_event(&mut self, event: InputEvent) {
        if let InputEvent::ViewportResize { dpi_scale, .. } = event
            && dpi_scale.is_finite()
            && dpi_scale > 0.0
        {
            self.viewport_dpi_scale = dpi_scale.clamp(0.5, 4.0);
        }
        self.pending_input_events.push(event);
    }

    pub fn set_dpi_scale(&mut self, dpi_scale: f32) {
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.viewport_dpi_scale = dpi_scale.clamp(0.5, 4.0);
        }
    }

    pub fn clear_pending_input(&mut self) {
        self.pending_input_events.clear();
    }

    pub fn play_session(&self) -> Option<&PlaySession> {
        self.play_session.as_ref()
    }

    pub fn play_session_mut(&mut self) -> Option<&mut PlaySession> {
        self.play_session.as_mut()
    }

    pub fn set_play_paused(&mut self, paused: bool) {
        self.dispatch(Control::Pause(paused))
    }

    fn apply_set_play_paused(&mut self, paused: bool) {
        if let Some(session) = self.play_session.as_mut() {
            session.set_paused(paused);
        }
    }

    pub fn take_ui_passes(&mut self) -> Vec<UiPass> {
        std::mem::take(&mut self.pending_ui_passes)
    }

    /// Installs an asynchronously streamed cooked asset into `AssetStore` and updates
    /// `AssetLifecycleManager` residency immediately so GPU staging and cell mounting proceed.
    pub fn install_streamed_asset(
        &mut self,
        uid: AssetUid,
        asset: crate::fileloader::cooked::CookedAsset,
    ) {
        self.dispatch(Install(uid, asset))
    }

    /// Collects pending GPU preuploads (for staged LOD/Proxy swaps) and queued GPU evictions
    /// to attach to the next rendered `Frame`.
    #[allow(clippy::type_complexity)]
    pub fn take_frame_gpu_ops(
        &mut self,
    ) -> (
        Vec<(AssetUid, crate::fileloader::uid::ResourceKind)>,
        Vec<(AssetUid, crate::fileloader::uid::ResourceKind)>,
    ) {
        let preuploads = self
            .lifecycle
            .pending_gpu_uploads(|kind, uid| self.assets.is_resident(kind, uid));
        let evictions = self.drain_gpu_evictions();
        (preuploads, evictions)
    }

    /// Starts a new Play simulation session on `config.world_id` (e.g. `WorldId(1)` for standalone
    /// players or `WORLD_PLAY` for isolated Editor PIE).
    pub fn start_play_session(
        &mut self,
        config: PlayConfig,
        scene_uid: Option<AssetUid>,
        scene: &SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.dispatch(Mount(
            Source::Scene(scene.clone()),
            Destination::Play(config, scene_uid),
            width,
            height,
        ))
    }

    /// Starts a Play simulation session backed by a partitioned `WorldManifest` (`FLXWLD01`)
    /// and its persistent `Cell 0` without loading distant buckets up front.
    pub fn start_play_session_world_manifest(
        &mut self,
        config: PlayConfig,
        scene_uid: Option<AssetUid>,
        manifest: WorldManifest,
        persistent_cell: &CellAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        self.dispatch(Mount(
            Source::Partition(manifest.into(), persistent_cell.clone().into()),
            Destination::Play(config, scene_uid),
            width,
            height,
        ))
    }

    /// Stops the active Play simulation session, runs `on_stop`, destroys isolated `WORLD_PLAY`,
    /// and optionally restores `restore_world` (e.g. `WORLD_MAIN` in Editor PIE).
    pub fn stop_play_session(&mut self, restore_world: Option<WorldId>) {
        self.dispatch(Control::Stop(restore_world))
    }

    fn apply_stop_play_session(&mut self, restore_world: Option<WorldId>) {
        self.release_transition();
        if let Some(mut session) = self.play_session.take() {
            let wid = session.config.world_id;
            if let Some(world) = self.worlds.get_mut(&wid) {
                session.stop_host(world, &self.assets, &mut self.lifecycle);
                if wid == WORLD_PLAY {
                    world.release_all_leases(&mut self.lifecycle);
                }
            }
            if wid == WORLD_PLAY {
                self.worlds.remove(&wid);
                self.render_scenes.remove(&wid);
                // Leases were released above. Keep reusable data under the normal budget and grace period.
            }
        }
        self.pending_input_events.clear();
        self.pending_ui_passes.clear();
        if self.window_state.cursor_locked {
            self.window_state.cursor_locked = false;
            self.pending_window_commands
                .push(WindowCommand::SetCursorLocked { locked: false });
        }
        if !self.window_state.cursor_visible {
            self.window_state.cursor_visible = true;
            self.pending_window_commands
                .push(WindowCommand::SetCursorVisible { visible: true });
        }
        if let Some(restore) = restore_world
            && self.worlds.contains_key(&restore)
        {
            self.active_world = Some(restore);
            self.activation = self.activation.wrapping_add(1);
            self.last_tick = None;
        }
    }

    fn release_transition(&mut self) {
        for lease in self.transition.drain(..) {
            self.lifecycle.release_lease(lease);
        }
    }

    fn require_transition_file(&mut self, uid: AssetUid, kind: ResourceKind) -> bool {
        let version = self.assets.resident_version(kind, uid);
        if !self
            .transition
            .iter()
            .any(|l| l.uid == uid && l.kind == kind)
        {
            if let Some(version) = version {
                self.lifecycle.on_cpu_ready(
                    uid,
                    kind,
                    version,
                    self.assets.cpu_bytes_of(kind, uid),
                );
            }
            self.transition
                .push(self.lifecycle.acquire_cpu_lease(uid, kind, 0, true));
        }
        version.is_some()
    }

    /// Build and validate the replacement before stopping any existing instance.
    /// The game instance survives. Release maps read their manifest and persistent Cell only.
    pub fn complete_pending_scene_switch(&mut self) -> Result<bool> {
        self.dispatch(SceneSwitch)
    }

    fn apply_pending_scene_switch(&mut self) -> Result<bool> {
        let Some((world_id, next_uid)) = self
            .play_session
            .as_ref()
            .and_then(|s| s.pending_scene_switch().map(|u| (s.config.world_id, u)))
        else {
            return Ok(false);
        };
        let target = TargetId(1);
        let (width, height) = self
            .targets
            .get(&target)
            .map(|t| (t.width, t.height))
            .unwrap_or((1280, 720));
        let mut world = if let Some(uid) = self.assets.manifest_for_scene(next_uid) {
            if !self.require_transition_file(uid, ResourceKind::WorldManifest) {
                return Ok(false);
            }
            let Some((_, manifest)) = self.assets.world_manifest_by_uid(uid) else {
                return Ok(false);
            };
            if !self.require_transition_file(manifest.persistent_cell, ResourceKind::Cell) {
                return Ok(false);
            }
            if let Some(root) = self.assets.map_cell(&manifest, manifest.persistent_cell)? {
                World::from_column_map(
                    world_id,
                    root,
                    &self.assets,
                    width,
                    height,
                    target,
                    ViewId(world_id.0),
                )?
            } else {
                let Some((_, cell)) = self.assets.cell_by_uid(manifest.persistent_cell) else {
                    return Ok(false);
                };
                World::from_world_manifest(
                    world_id,
                    manifest,
                    &cell,
                    &self.assets,
                    width,
                    height,
                    target,
                    ViewId(world_id.0),
                )?
            }
        } else {
            if !self.require_transition_file(next_uid, ResourceKind::Scene) {
                return Ok(false);
            }
            let Some((_, scene)) = self.assets.get_scene_by_uid(next_uid) else {
                return Ok(false);
            };
            if world_id == WORLD_PLAY && scene.needs_play_partition() {
                return Ok(false);
            }
            World::from_scene_asset(
                world_id,
                &scene,
                &self.assets,
                width,
                height,
                target,
                ViewId(world_id.0),
            )?
        };
        world.set_root_scene_uid(next_uid);
        let dpi = self.viewport_dpi_scale.clamp(0.5, 4.);
        let mut input = InputState::default();
        input.set_viewport(width.max(1) as f32 / dpi, height.max(1) as f32 / dpi, dpi);
        world.ecs.insert_resource(input);
        let mut ws = self.window_state.clone();
        ws.physical_size = [width.max(1), height.max(1)];
        ws.logical_size = [width.max(1) as f32 / dpi, height.max(1) as f32 / dpi];
        ws.dpi_scale = dpi;
        world.ecs.insert_resource(ws);
        ensure_ui_resources(&mut world.ecs);
        if let Some(session) = self.play_session.as_mut() {
            if let Some(old) = self.worlds.get_mut(&world_id) {
                session.stop_host(old, &self.assets, &mut self.lifecycle);
                old.release_all_leases(&mut self.lifecycle);
            }
            session.bind_world(Some(next_uid), &mut world);
            session.reconcile_ui(&mut world, &self.assets, &mut self.lifecycle);
        }
        world.retain_root_files(&self.assets, &mut self.lifecycle);
        self.worlds.insert(world_id, world);
        self.render_scenes
            .insert(world_id, RenderScene::new(world_id));
        self.release_transition();
        self.active_world = Some(world_id);
        self.activation = self.activation.wrapping_add(1);
        Ok(true)
    }

    pub fn game(&mut self, dt: f32) -> Result<Vec<(SceneDelta, Vec<RenderCamera>)>> {
        self.tick(dt, true)
    }

    /// Advances the same World schedules without producing graphics or UI draw data.
    /// The host still drives asset completion and residency acknowledgements.
    pub fn simulate(&mut self, dt: f32) -> Result<()> {
        self.tick(dt, false)?;
        self.number += 1;
        Ok(())
    }

    fn tick(&mut self, dt: f32, extract: bool) -> Result<Vec<(SceneDelta, Vec<RenderCamera>)>> {
        crate::profile_set_frame!(self.number);
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Tick", self.number);
        ensure(dt.is_finite() && dt >= 0., "invalid frame interval")?;
        self.scheduled(|driver| driver.frame(dt, extract))
    }

    pub fn render(&mut self, extracted: Vec<(SceneDelta, Vec<RenderCamera>)>) -> Result<Frame> {
        let mut frame = render_frame(
            self.number,
            &mut self.render_scenes,
            extracted,
            &self.pipelines,
            &self.targets,
        )?;
        frame.ui_passes = std::mem::take(&mut self.pending_ui_passes);
        self.render_scenes
            .retain(|id, _| self.worlds.contains_key(id));
        self.number += 1;
        Ok(frame)
    }

    pub fn frame(&mut self, dt: f32) -> Result<Frame> {
        let data = self.game(dt)?;
        self.render(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileloader::{
        cooked::{MeshRendererData, RenderBundle, ResolvedMaterialV2},
        uid::{AssetUid, builtin_uids},
    };
    use crate::scene::Visibility;
    use std::sync::Arc;

    #[test]
    fn simulation_advances_without_deltas_and_resumes_with_a_full_sync() {
        let mut app = Application::default();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        let id = WorldId(1);
        let spawn = |app: &mut Application| {
            app.worlds
                .get_mut(&id)
                .unwrap()
                .ecs
                .spawn(Pose::default())
                .id()
        };
        let old = spawn(&mut app);
        app.frame(0.).unwrap();
        assert!(app.render_scenes[&id].transforms.contains_key(&old));
        app.worlds.get_mut(&id).unwrap().ecs.despawn(old);
        let replacement = spawn(&mut app);
        let before = app.number;
        for _ in 0..3 {
            app.simulate(1. / 60.).unwrap();
            assert!(app.render_scenes[&id].transforms.contains_key(&old));
            assert!(!app.render_scenes[&id].transforms.contains_key(&replacement));
        }
        assert_eq!(app.number, before + 3);
        assert!(app.simulate(f32::NAN).is_err());
        assert_eq!(app.number, before + 3);
        app.frame(0.).unwrap();
        assert!(!app.render_scenes[&id].transforms.contains_key(&old));
        assert!(app.render_scenes[&id].transforms.contains_key(&replacement));
    }

    #[test]
    fn orthographic_height_is_temporary_and_local_to_a_view() {
        let mut app = Application::default();
        let mut scene = SceneAsset::default();
        scene.post_process.taa = true;
        scene.post_process.ao = true;
        scene.post_process.motion_blur = true;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let perspective = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(perspective.orthographic_height, None);
        assert!(app.set_orthographic_height(Some(f32::NAN)).is_err());
        assert!(app.set_orthographic_height(Some(0.)).is_err());
        app.set_orthographic_height(Some(4.)).unwrap();
        let ortho = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(ortho.orthographic_height, Some(4.));
        assert!(!ortho.post_process.motion_blur && !ortho.post_process.taa);
        assert_eq!(ortho.post_process.ao, perspective.post_process.ao);
        assert_ne!(ortho.view_key, perspective.view_key);
        app.load_world_in_slot(WorldId(2), &scene, 640, 480)
            .unwrap();
        app.set_active_world(WorldId(2)).unwrap();
        assert_eq!(
            app.frame(0.).unwrap().pbr_passes[0].orthographic_height,
            None
        );
        app.set_active_world(WorldId(1)).unwrap();
        assert_eq!(
            app.frame(0.).unwrap().pbr_passes[0].orthographic_height,
            Some(4.)
        );
        app.set_orthographic_height(None).unwrap();
        let restored = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(restored.orthographic_height, None);
        assert_eq!(restored.post_process, perspective.post_process);
    }

    #[test]
    fn per_view_settings_history_and_realtime_intervals() {
        let mut app = Application::default();
        let main = WorldId(1);
        let preview = WorldId(2);
        let mut scene = SceneAsset::default();
        scene.post_process.taa = true;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let initial = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(initial.post_process.taa, !cfg!(target_os = "android"));
        let mut values = scene.post_process;
        values.history_weight = 0.8;
        app.set_post_process(main, values, false).unwrap();
        let invalid = RenderQualitySettings {
            history_weight: f32::NAN,
            ..values
        };
        assert!(app.set_post_process(main, invalid, false).is_err());
        assert_eq!(app.worlds[&main].post_process, values);
        assert_eq!(app.elapsed_seconds(11.0), 1. / 60.);
        let dt = app.elapsed_seconds(11.025);
        let next = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert_eq!(next.dt, 0.025);
        assert_eq!(next.view_key, initial.view_key);
        assert_eq!(app.elapsed_seconds(21.0), 1. / 60.);
        let resumed = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_ne!(resumed.view_key, next.view_key);
        app.set_post_process(main, values, true).unwrap();
        assert!(!app.frame(dt).unwrap().pbr_passes[0].post_process.enabled());
        assert_eq!(app.worlds[&main].post_process, values);
        app.set_post_process(main, values, false).unwrap();
        let active = app.frame(dt).unwrap().pbr_passes.remove(0);
        app.load_world_in_slot(preview, &SceneAsset::default(), 640, 480)
            .unwrap();
        app.set_active_world(preview).unwrap();
        let asset = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert!(!asset.post_process.enabled());
        assert_ne!(asset.view_key, active.view_key);
        app.set_active_world(main).unwrap();
        let back = app.frame(dt).unwrap().pbr_passes.remove(0);
        assert_ne!(back.view_key, active.view_key);
        assert_eq!(back.post_process, active.post_process);
        app.load_scene_asset(&scene, 640, 480).unwrap();
        assert_ne!(app.frame(dt).unwrap().pbr_passes[0].view_key, back.view_key);
    }

    #[test]
    fn two_bucket_sync_separates_transforms_renderstates_and_orthogonal_asset_hot_swap() {
        let mut app = Application::default();
        let mat_uid = AssetUid::deterministic("test", "/assets/mat/dynamic");
        app.assets.upsert_material(
            mat_uid,
            Arc::new(ResolvedMaterialV2::default_standard_lit()),
        );

        let scene = SceneAsset {
            models: Default::default(),
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
            name: "SyncTest".into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Cube".into(),
                    transform: Pose::default(),
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        material_overrides: vec![crate::fileloader::cooked::MaterialOverride {
                            slot: "main".into(),
                            material: mat_uid,
                            lod: None,
                        }],
                        mesh: builtin_uids::cube_mesh(),
                        cast_shadow: true,
                        receive_shadow: true,
                        render_layer_mask: crate::fileloader::cooked::DEFAULT_RENDER_LAYER_MASK,
                    }),
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(0),
            ],
        };
        app.load_scene_asset(&scene, 640, 480).unwrap();

        // Frame 0: initial full sync populates both buckets.
        let d0 = app.game(0.0).unwrap();
        assert!(d0[0].0.reset);
        assert_eq!(d0[0].0.transforms.len(), 2); // Cube + auto MainCamera
        assert_eq!(d0[0].0.render_states.len(), 1);
        let first = app.render(d0).unwrap().pbr_passes.remove(0);

        // Frame 1: nothing changed -> both buckets empty.
        let d1 = app.game(0.0).unwrap();
        assert!(!d1[0].0.reset);
        assert!(d1[0].0.transforms.is_empty());
        assert!(d1[0].0.render_states.is_empty());
        app.render(d1).unwrap();

        // Frame 2: hot-swap material asset in place -> ZERO entity dirties in SceneDelta!
        let mut updated_mat = ResolvedMaterialV2::default_standard_lit();
        updated_mat.params.insert(
            "roughness".into(),
            crate::fileloader::material_v2::ParamValue::F32(0.85),
        );
        app.assets.upsert_material(mat_uid, Arc::new(updated_mat));
        let d2 = app.game(0.0).unwrap();
        assert!(d2[0].0.transforms.is_empty());
        assert!(d2[0].0.render_states.is_empty());
        let (ver, live) = app.assets.get_material_by_uid(mat_uid).unwrap();
        assert_eq!(ver, 2);
        assert_eq!(
            live.params.get("roughness"),
            Some(&crate::fileloader::material_v2::ParamValue::F32(0.85))
        );
        app.render(d2).unwrap();

        // Frame 3: mutate ONLY Pose -> ONLY Transform bucket fires, RenderState empty!
        let cube_entity = app.worlds[&WorldId(1)].source_id_to_entity[&1];
        let moved = Pose {
            translation: [3.0, 0., 0.],
            ..Default::default()
        };
        app.update_transform(WorldId(1), 1, moved).unwrap();
        let d3 = app.game(0.0).unwrap();
        assert_eq!(d3[0].0.transforms.len(), 1);
        assert!(d3[0].0.render_states.is_empty());
        let after = app.render(d3).unwrap().pbr_passes.remove(0);
        assert_eq!(first.view_key, after.view_key);
        assert_eq!(first.objects[0].object_key, after.objects[0].object_key);
        assert_ne!(first.objects[0].model, after.objects[0].model);

        // Frame 4: mutate Visibility -> ONLY RenderState bucket fires, Transform empty!
        app.worlds
            .get_mut(&WorldId(1))
            .unwrap()
            .ecs
            .get_mut::<Visibility>(cube_entity)
            .unwrap()
            .0 = false;
        let d4 = app.game(0.0).unwrap();
        assert!(d4[0].0.transforms.is_empty());
        assert_eq!(d4[0].0.render_states.len(), 1);
        let frame = app.render(d4).unwrap();
        assert!(frame.pbr_passes[0].objects.is_empty());

        // A replacement in the same ECS slot has no matching previous transform.
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        let mesh = ecs
            .get::<crate::scene::MeshRenderer>(cube_entity)
            .unwrap()
            .project(ecs.resource::<crate::scene::MeshDescriptors>())
            .unwrap();
        let next_slot = ecs.despawn_no_free(cube_entity).unwrap();
        let replacement = ecs.spawn_at(next_slot, moved).unwrap().id();
        crate::scene::MeshRenderer::install_geometry(ecs, replacement, mesh).unwrap();
        assert_eq!(replacement.index(), cube_entity.index());
        assert_ne!(replacement, cube_entity);
        let replaced = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(first.view_key, replaced.view_key);
        assert_ne!(first.objects[0].object_key, replaced.objects[0].object_key);
    }
}
