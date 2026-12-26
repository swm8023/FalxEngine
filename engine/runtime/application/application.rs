use crate::ecs::{EcsWorldExt, ecs_stage};
use crate::fileloader::cooked::{SceneAsset, SectionAsset, WorldManifest};
use crate::fileloader::uid::{AssetUid, ResourceKind};
use crate::foundation::{
    CameraPose, Error, PipelineId, Result, TargetId, Transform, ViewId, WorldId, ensure,
};
use crate::gameplay::{PlayConfig, PlaySession, WORLD_PLAY};
use crate::input::{InputEvent, InputState};
use crate::render::{
    Frame, PostProcessSettings, RenderCamera, RenderPipeline, RenderScene, RenderTarget,
    SceneDelta, TargetKind, extract_world_delta, render_frame,
};
use crate::residency::{
    AssetBudgetConfig, AssetLifecycleManager, GpuResidencyEvent, LifecycleAction,
};
use crate::scene::{
    AssetStore, Camera, LocalTransform, StreamingStepOutput, World, step_world_streaming,
};
use crate::ui::{
    UiPass, ensure_ui_resources, extract_ui_draw_list, process_ui_interaction, update_ui_layout,
};
use std::collections::{BTreeMap, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};

#[cfg(any(
    all(target_arch = "wasm32", feature = "wgpu-backend"),
    all(windows, feature = "native-editor")
))]
pub mod browser;

pub struct Application {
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
        self.lifecycle.budget = budget;
    }

    pub fn apply_gpu_residency_events(
        &mut self,
        events: impl IntoIterator<Item = GpuResidencyEvent>,
    ) {
        for ev in events {
            self.lifecycle.on_gpu_event(ev);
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

    fn apply_evicted_assets(&mut self, evicted: Vec<(AssetUid, ResourceKind)>) {
        for (uid, kind) in evicted {
            self.assets.evict_uid(kind, uid);
            self.pending_gpu_evictions.push((uid, kind));
        }
    }

    pub fn reclaim_unused_now(&mut self) -> Vec<(AssetUid, ResourceKind)> {
        let evicted = self.lifecycle.evict_unused_now(self.number);
        self.apply_evicted_assets(evicted.clone());
        evicted
    }

    pub fn load_scene_asset(&mut self, scene: &SceneAsset, width: u32, height: u32) -> Result<()> {
        for world in self.worlds.values_mut() {
            world.release_all_leases(&mut self.lifecycle);
        }
        self.reclaim_unused_now();

        let id = WorldId(1);
        let target = TargetId(1);
        let world =
            World::from_scene_asset(id, scene, &self.assets, width, height, target, ViewId(1))?;
        self.worlds.clear();
        self.render_scenes.clear();
        self.targets.clear();
        self.worlds.insert(id, world);
        self.render_scenes.insert(id, RenderScene::new(id));
        self.targets.insert(
            target,
            RenderTarget {
                id: target,
                width: width.max(1),
                height: height.max(1),
                kind: TargetKind::Present,
            },
        );
        self.active_world = Some(id);
        self.last_tick = None;
        Ok(())
    }

    pub fn load_world_manifest(
        &mut self,
        manifest: WorldManifest,
        persistent_section: &SectionAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        for world in self.worlds.values_mut() {
            world.release_all_leases(&mut self.lifecycle);
        }
        self.reclaim_unused_now();

        let id = WorldId(1);
        let target = TargetId(1);
        let world = World::from_world_manifest(
            id,
            manifest,
            persistent_section,
            &self.assets,
            width,
            height,
            target,
            ViewId(1),
        )?;
        self.worlds.clear();
        self.render_scenes.clear();
        self.targets.clear();
        self.worlds.insert(id, world);
        self.render_scenes.insert(id, RenderScene::new(id));
        self.targets.insert(
            target,
            RenderTarget {
                id: target,
                width: width.max(1),
                height: height.max(1),
                kind: TargetKind::Present,
            },
        );
        self.active_world = Some(id);
        self.last_tick = None;
        Ok(())
    }

    pub fn load_world_in_slot(
        &mut self,
        world_id: WorldId,
        scene: &SceneAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        if let Some(old_world) = self.worlds.get_mut(&world_id) {
            old_world.release_all_leases(&mut self.lifecycle);
        }
        let target = TargetId(1);
        let world = World::from_scene_asset(
            world_id,
            scene,
            &self.assets,
            width,
            height,
            target,
            ViewId(world_id.0),
        )?;
        self.worlds.insert(world_id, world);
        self.render_scenes
            .insert(world_id, RenderScene::new(world_id));
        self.targets.entry(target).or_insert(RenderTarget {
            id: target,
            width: width.max(1),
            height: height.max(1),
            kind: TargetKind::Present,
        });
        Ok(())
    }

    pub fn load_world_manifest_in_slot(
        &mut self,
        world_id: WorldId,
        manifest: WorldManifest,
        persistent_section: &SectionAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        if let Some(old_world) = self.worlds.get_mut(&world_id) {
            old_world.release_all_leases(&mut self.lifecycle);
        }
        let target = TargetId(1);
        let world = World::from_world_manifest(
            world_id,
            manifest,
            persistent_section,
            &self.assets,
            width,
            height,
            target,
            ViewId(world_id.0),
        )?;
        self.worlds.insert(world_id, world);
        self.render_scenes
            .insert(world_id, RenderScene::new(world_id));
        self.targets.entry(target).or_insert(RenderTarget {
            id: target,
            width: width.max(1),
            height: height.max(1),
            kind: TargetKind::Present,
        });
        Ok(())
    }

    pub fn set_active_world(&mut self, id: WorldId) -> Result<()> {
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
        settings: PostProcessSettings,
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
    pub fn update_transform(
        &mut self,
        id: WorldId,
        source: u32,
        transform: Transform,
    ) -> Result<()> {
        ensure(transform.valid(), "invalid transform")?;
        let world = self
            .worlds
            .get_mut(&id)
            .ok_or_else(|| Error("world not found".into()))?;
        let entity = *world
            .source_id_to_entity
            .get(&source)
            .ok_or_else(|| Error(format!("entity {source} not found")))?;
        world
            .ecs
            .try_insert_component(entity, LocalTransform(transform))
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
        self.activation = self.activation.wrapping_add(1);
    }

    pub fn set_orthographic_height(&mut self, height: Option<f32>) -> Result<()> {
        ensure(
            height.is_none_or(|h| h.is_finite() && h > 0.),
            "invalid orthographic height",
        )?;
        let view = self
            .active_world
            .and_then(|id| self.worlds.get_mut(&id))
            .and_then(|world| world.views.first_mut())
            .ok_or_else(|| Error("active viewport missing".into()))?;
        let cut = view.orthographic_height.is_some() != height.is_some();
        view.orthographic_height = height;
        if cut {
            self.camera_cut();
        }
        Ok(())
    }

    pub fn set_camera(&mut self, pose: CameraPose) -> Result<()> {
        ensure(pose.valid(), "invalid camera")?;
        let wid = self
            .active_world
            .or_else(|| self.worlds.keys().next().copied());
        if let Some(wid) = wid
            && let Some(w) = self.worlds.get_mut(&wid)
        {
            let cameras: Vec<_> = w.views.iter().map(|v| v.main_camera).collect();
            for e in cameras {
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
        if let Some(session) = self.play_session.as_mut() {
            session.set_paused(paused);
        }
    }

    pub fn take_ui_passes(&mut self) -> Vec<UiPass> {
        std::mem::take(&mut self.pending_ui_passes)
    }

    /// Installs an asynchronously streamed cooked asset into `AssetStore` and updates
    /// `AssetLifecycleManager` residency immediately so GPU staging and section mounting proceed.
    pub fn install_streamed_asset(
        &mut self,
        uid: AssetUid,
        asset: crate::fileloader::cooked::CookedAsset,
    ) {
        let kind = asset.kind();
        self.assets.upsert_cooked_owned(uid, asset);
        let cpu_bytes = self.assets.cpu_bytes_of(kind, uid);
        let version = self.assets.resident_version(kind, uid).unwrap_or(1);
        self.lifecycle.on_cpu_ready(uid, kind, version, cpu_bytes);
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
        if let Some(mut existing) = self.play_session.take()
            && let Some(world) = self.worlds.get_mut(&existing.config.world_id)
        {
            existing.stop_host(world, &self.assets, &mut self.lifecycle);
        }

        let world_id = config.world_id;
        self.load_world_in_slot(world_id, scene, width, height)?;
        let dpi = self.viewport_dpi_scale.clamp(0.5, 4.0);
        if let Some(world) = self.worlds.get_mut(&world_id) {
            if let Some(uid) = scene_uid {
                world.set_root_scene_uid(uid);
            }
            let mut input = InputState::default();
            input.set_viewport(
                (width.max(1) as f32) / dpi,
                (height.max(1) as f32) / dpi,
                dpi,
            );
            world.ecs.insert_resource(input);
            ensure_ui_resources(&mut world.ecs);
        }

        let mut session = PlaySession::new(config);
        session.bind_scene(scene_uid, scene);
        self.play_session = Some(session);
        self.pending_input_events.clear();
        self.pending_ui_passes.clear();
        self.set_active_world(world_id)?;
        self.activation = self.activation.wrapping_add(1);
        self.last_tick = None;
        Ok(())
    }

    /// Starts a Play simulation session backed by a partitioned `WorldManifest` (`FLXWLD01`)
    /// and its persistent `Section 0` (`FLXSEC01`) without loading distant buckets up front.
    pub fn start_play_session_world_manifest(
        &mut self,
        config: PlayConfig,
        scene_uid: Option<AssetUid>,
        manifest: WorldManifest,
        persistent_section: &SectionAsset,
        width: u32,
        height: u32,
    ) -> Result<()> {
        if let Some(mut existing) = self.play_session.take()
            && let Some(world) = self.worlds.get_mut(&existing.config.world_id)
        {
            existing.stop_host(world, &self.assets, &mut self.lifecycle);
        }

        let world_id = config.world_id;
        self.load_world_manifest_in_slot(world_id, manifest, persistent_section, width, height)?;
        let dpi = self.viewport_dpi_scale.clamp(0.5, 4.0);
        if let Some(world) = self.worlds.get_mut(&world_id) {
            if let Some(uid) = scene_uid {
                world.set_root_scene_uid(uid);
            }
            let mut input = InputState::default();
            input.set_viewport(
                (width.max(1) as f32) / dpi,
                (height.max(1) as f32) / dpi,
                dpi,
            );
            world.ecs.insert_resource(input);
            ensure_ui_resources(&mut world.ecs);
        }

        let mut session = PlaySession::new(config);
        session.bind_entities(scene_uid, &persistent_section.entities);
        self.play_session = Some(session);
        self.pending_input_events.clear();
        self.pending_ui_passes.clear();
        self.set_active_world(world_id)?;
        self.activation = self.activation.wrapping_add(1);
        self.last_tick = None;
        Ok(())
    }

    /// Stops the active Play simulation session, runs `on_stop`, destroys isolated `WORLD_PLAY`,
    /// and optionally restores `restore_world` (e.g. `WORLD_MAIN` in Editor PIE).
    pub fn stop_play_session(&mut self, restore_world: Option<WorldId>) {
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
                self.lifecycle
                    .on_cpu_ready(uid, kind, version, self.assets.cpu_bytes_of(kind, uid));
            }
            self.transition
                .push(self.lifecycle.acquire_cpu_lease(uid, kind, 0, true));
        }
        version.is_some()
    }

    /// Build and validate the replacement before stopping any existing instance.
    /// The game instance survives. Release maps read their manifest and persistent Cell only.
    pub fn complete_pending_scene_switch(&mut self) -> Result<bool> {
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
        let (mut world, entities) = if let Some(uid) = self.assets.manifest_for_scene(next_uid) {
            if !self.require_transition_file(uid, ResourceKind::WorldManifest) {
                return Ok(false);
            }
            let Some((_, manifest)) = self.assets.world_manifest_by_uid(uid) else {
                return Ok(false);
            };
            if !self.require_transition_file(manifest.persistent_section, ResourceKind::Section) {
                return Ok(false);
            }
            let Some((_, cell)) = self.assets.section_by_uid(manifest.persistent_section) else {
                return Ok(false);
            };
            (
                World::from_world_manifest(
                    world_id,
                    (*manifest).clone(),
                    &cell,
                    &self.assets,
                    width,
                    height,
                    target,
                    ViewId(world_id.0),
                )?,
                cell.entities.clone(),
            )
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
            (
                World::from_scene_asset(
                    world_id,
                    &scene,
                    &self.assets,
                    width,
                    height,
                    target,
                    ViewId(world_id.0),
                )?,
                scene.entities.clone(),
            )
        };
        world.set_root_scene_uid(next_uid);
        let dpi = self.viewport_dpi_scale.clamp(0.5, 4.);
        let mut input = InputState::default();
        input.set_viewport(width.max(1) as f32 / dpi, height.max(1) as f32 / dpi, dpi);
        world.ecs.insert_resource(input);
        ensure_ui_resources(&mut world.ecs);
        if let Some(session) = self.play_session.as_mut() {
            if let Some(old) = self.worlds.get_mut(&world_id) {
                session.stop_host(old, &self.assets, &mut self.lifecycle);
                old.release_all_leases(&mut self.lifecycle);
            }
            session.bind_entities(Some(next_uid), &entities);
            session.reconcile_ui(&mut world, &self.assets, &mut self.lifecycle);
        }
        self.worlds.insert(world_id, world);
        self.render_scenes
            .insert(world_id, RenderScene::new(world_id));
        self.release_transition();
        self.active_world = Some(world_id);
        self.activation = self.activation.wrapping_add(1);
        Ok(true)
    }

    pub fn game(&mut self, dt: f32) -> Result<Vec<(SceneDelta, Vec<RenderCamera>)>> {
        crate::profile_set_frame!(self.number);
        crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Tick", self.number);
        ensure(dt.is_finite() && dt >= 0., "invalid frame interval")?;
        self.lifecycle.set_frame(self.number);
        self.pending_ui_passes.clear();

        // Check if an active PlaySession owns the active world.
        let play_world_id = self.play_session.as_ref().map(|s| s.config.world_id);
        let play_is_active = play_world_id.is_some_and(|pwid| {
            self.active_world.is_none_or(|a| a == pwid) && self.worlds.contains_key(&pwid)
        });

        let mut play_sim_dt = dt;
        if play_is_active && let Some(pwid) = play_world_id {
            // Complete any previously streamed async scene switch before stepping this frame.
            self.complete_pending_scene_switch()?;

            let pending_events = std::mem::take(&mut self.pending_input_events);
            let dpi = self.viewport_dpi_scale.clamp(0.5, 4.0);

            let (target_id, tw, th) = self
                .worlds
                .get(&pwid)
                .and_then(|w| w.views.first())
                .map(|v| {
                    let t = self.targets.get(&v.viewport.target);
                    (
                        v.viewport.target,
                        t.map_or(v.viewport.width.max(1), |rt| rt.width.max(1)),
                        t.map_or(v.viewport.height.max(1), |rt| rt.height.max(1)),
                    )
                })
                .unwrap_or((TargetId(1), 1280, 720));

            let mut vp_size = [tw as f32 / dpi, th as f32 / dpi];
            let mut effective_dpi = dpi;

            if let Some(mut session) = self.play_session.take() {
                if let Some(w) = self.worlds.get_mut(&pwid) {
                    #[cfg(feature = "ecs-monitor")]
                    if let Some(capture) = &mut w.monitor {
                        capture.begin(&w.systems);
                    }
                    // Stage 1: Input state update
                    ecs_stage!(w, "InputState::begin_frame", {
                        if !w.ecs.contains_resource::<InputState>() {
                            w.ecs.insert_resource(InputState::default());
                        }
                        let mut input = w.ecs.resource_mut::<InputState>();
                        input.begin_frame();
                        input.set_viewport(vp_size[0], vp_size[1], dpi);
                        for ev in pending_events {
                            input.apply_event(ev);
                        }
                        vp_size = input.viewport_size;
                        effective_dpi = input.dpi_scale;
                    });

                    // Stage 2: Mount initial UI + pre-layout + UI HitTest / Widget State Machines
                    ecs_stage!(w, "reconcile_ui", {
                        ensure_ui_resources(&mut w.ecs);
                        session.reconcile_ui(w, &self.assets, &mut self.lifecycle);
                    });
                    ecs_stage!(
                        w,
                        "update_ui_layout (pre)",
                        update_ui_layout(&mut w.ecs, Some(&self.assets), vp_size, effective_dpi)
                    );
                    let ui_events = if session.is_running() {
                        ecs_stage!(
                            w,
                            "process_ui_interaction",
                            process_ui_interaction(&mut w.ecs, dt)
                        )
                    } else {
                        Vec::new()
                    };

                    // Stage 3: Entity Rust hooks + deferred UI commands
                    if session.is_running() {
                        ecs_stage!(
                            w,
                            "step_gameplay",
                            session.step_gameplay(
                                w,
                                &self.assets,
                                &mut self.lifecycle,
                                &ui_events,
                                dt
                            )
                        );
                    }
                }
                play_sim_dt = if session.is_running() { dt } else { 0.0 };
                self.play_session = Some(session);
            }

            // Stage 4: Execute deferred scene switch if target SceneAsset is already resident.
            if self.complete_pending_scene_switch()? {
                play_sim_dt = 0.0;
            }

            // Stage 5: World 3D update + final incremental UI layout + 2D UiDrawList extraction
            if let Some(w) = self.worlds.get_mut(&pwid) {
                {
                    crate::profile_scope!(
                        crate::profiler::MODULE_CPU,
                        "Game::WorldUpdate",
                        self.number
                    );
                    w.update(&self.assets, play_sim_dt);
                    w.validate()?;
                }
                ecs_stage!(
                    w,
                    "update_ui_layout",
                    update_ui_layout(&mut w.ecs, Some(&self.assets), vp_size, effective_dpi)
                );
                let draw_list = ecs_stage!(
                    w,
                    "extract_ui_draw_list",
                    extract_ui_draw_list(&mut w.ecs, Some(&self.assets))
                );
                if let Some(session) = self.play_session.as_mut() {
                    session.last_ui_draw_list = Some(draw_list.clone());
                }
                if !draw_list.is_empty() {
                    self.pending_ui_passes.push(UiPass {
                        target: target_id,
                        draw_list,
                        assets: self.assets.clone(),
                    });
                }
            }
        }

        let mut extracted = Vec::new();
        let active = self.active_world;
        for (&wid, w) in self.worlds.iter_mut() {
            if let Some(a) = active
                && wid != a
            {
                continue;
            }
            let is_play_world = play_is_active && play_world_id == Some(wid);
            if !is_play_world {
                #[cfg(feature = "ecs-monitor")]
                if let Some(capture) = &mut w.monitor {
                    capture.begin(&w.systems);
                }
                crate::profile_scope!(
                    crate::profiler::MODULE_CPU,
                    "Game::WorldUpdate",
                    self.number
                );
                w.update(&self.assets, dt);
                w.validate()?;
                // A read-only preview has a layout but no PlaySession or input dispatch.
                if w.ecs.contains_resource::<crate::ui::UiIdIndex>()
                    && let Some(view) = w.views.first()
                {
                    let target = view.viewport.target;
                    if let Some(rt) = self.targets.get(&target) {
                        let dpi = self.viewport_dpi_scale.clamp(0.5, 4.);
                        ecs_stage!(
                            w,
                            "update_ui_layout",
                            update_ui_layout(
                                &mut w.ecs,
                                Some(&self.assets),
                                [rt.width.max(1) as f32 / dpi, rt.height.max(1) as f32 / dpi],
                                dpi,
                            )
                        );
                        let draw_list = ecs_stage!(
                            w,
                            "extract_ui_draw_list",
                            extract_ui_draw_list(&mut w.ecs, Some(&self.assets))
                        );
                        if !draw_list.is_empty() {
                            self.pending_ui_passes.push(UiPass {
                                target,
                                draw_list,
                                assets: self.assets.clone(),
                            });
                        }
                    }
                }
            }
            let cam_dt = if is_play_world { play_sim_dt } else { dt };
            // Layer 2 + Layer 3 scene streaming & atomic LOD/HLOD cut evaluation prior to RenderScene sync.
            let stream_out = step_world_streaming(w, &self.assets, &mut self.lifecycle);
            if !stream_out.sections_to_request.is_empty()
                || !stream_out.sections_to_cancel.is_empty()
                || !stream_out.sections_mounted.is_empty()
                || !stream_out.sections_unmounted.is_empty()
            {
                self.pending_streaming_outputs.push((wid, stream_out));
            }

            let delta = {
                crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::SceneSync", self.number);
                ecs_stage!(
                    w,
                    "extract_world_delta",
                    extract_world_delta(w, &self.assets)
                )
            };
            let mut cameras = Vec::new();
            for v in &w.views {
                ensure(
                    self.targets.contains_key(&v.viewport.target),
                    "Viewport target missing",
                )?;
                for e in &v.cameras {
                    let c = w.ecs.get::<Camera>(*e).expect("validated camera");
                    let target = if *e == v.main_camera {
                        v.viewport.target
                    } else {
                        c.target
                    };
                    // `w.instance_id` uniquely identifies each World instance across reloads
                    // even when `WorldId` is reused.
                    let mut hash = DefaultHasher::new();
                    (wid, w.instance_id, self.activation, v.id, e, target).hash(&mut hash);
                    let orthographic_height = if *e == v.main_camera {
                        v.orthographic_height
                    } else {
                        None
                    };
                    let mut post_process = if cfg!(target_os = "android") || w.bypass_post_process {
                        PostProcessSettings::default()
                    } else {
                        w.post_process
                    };
                    if orthographic_height.is_some() {
                        // A parallel projection has no finite lens or camera ray origin.
                        // Skip perspective-only effects without altering the scene settings.
                        post_process.dof = false;
                        // Reprojection packs previous view depth as clip.w, constant in ortho.
                        post_process.taa = false;
                        post_process.ssr = false;
                        post_process.fog = false;
                        post_process.dust_intensity = 0.;
                        post_process.exterior_density = 0.;
                        post_process.motion_blur = false;
                    }
                    cameras.push(RenderCamera {
                        orthographic_height,
                        post_process,
                        view_key: hash.finish(),
                        dt: cam_dt,
                        pose: c.pose,
                        pipeline: c.pipeline,
                        target,
                        exposure: c.exposure,
                    });
                }
            }
            #[cfg(feature = "ecs-monitor")]
            if let Some(capture) = &mut w.monitor {
                capture.finish(self.number, &w.systems);
            }
            extracted.push((delta, cameras));
        }
        // Layer 1 Grace TTL + Soft/Hard CPU & VRAM LRU eviction pump.
        let evicted = self.lifecycle.pump_evictions(self.number);
        self.apply_evicted_assets(evicted);
        Ok(extracted)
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
    use crate::foundation::Transform;
    use crate::scene::{LocalTransform, Visibility};
    use std::sync::Arc;

    #[test]
    fn orthographic_height_is_temporary_and_local_to_a_view() {
        let mut app = Application::default();
        let mut scene = SceneAsset::default();
        scene.post_process.taa = true;
        scene.post_process.ao = true;
        scene.post_process.dof = true;
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let perspective = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(perspective.orthographic_height, None);
        assert!(app.set_orthographic_height(Some(f32::NAN)).is_err());
        assert!(app.set_orthographic_height(Some(0.)).is_err());
        app.set_orthographic_height(Some(4.)).unwrap();
        let ortho = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(ortho.orthographic_height, Some(4.));
        assert!(!ortho.post_process.dof && !ortho.post_process.taa);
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
        let invalid = PostProcessSettings {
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
            world_partition: None,
            lighting_path: Default::default(),
            post_process: Default::default(),
            name: "SyncTest".into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Cube".into(),
                    transform: Transform::default(),
                    visible: true,
                    mesh_renderer: Some(MeshRendererData {
                        lod_meshes: vec![],
                        material_overrides: vec![],
                        mesh: builtin_uids::cube_mesh(),
                        materials: vec![Some(mat_uid)],
                        cast_shadow: true,
                        receive_shadow: true,
                        lightmap: None,
                        reflection_plane: None,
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

        // Frame 3: mutate ONLY LocalTransform -> ONLY Transform bucket fires, RenderState empty!
        let cube_entity = app.worlds[&WorldId(1)].source_id_to_entity[&1];
        let moved = Transform {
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
            .clone();
        let next_slot = ecs.despawn_no_free(cube_entity).unwrap();
        let replacement = ecs
            .spawn_at(next_slot, (LocalTransform(moved), mesh))
            .unwrap()
            .id();
        assert_eq!(replacement.index(), cube_entity.index());
        assert_ne!(replacement, cube_entity);
        let replaced = app.frame(0.).unwrap().pbr_passes.remove(0);
        assert_eq!(first.view_key, replaced.view_key);
        assert_ne!(first.objects[0].object_key, replaced.objects[0].object_key);
    }
}
