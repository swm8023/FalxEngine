use super::*;
use crate::ecs::{
    EcsWorld, IntoScheduleConfigs, Res, ResMut, Resource, Schedule,
    schedule::SingleThreadedExecutor,
};
use crate::environment::render_params::{ViewLimits, ViewPostProcess};
use crate::ui;
use std::any::TypeId;

type Output = Vec<(SceneDelta, Vec<RenderCamera>)>;

impl Application {
    // Projection changes cut only this camera. Neither sampled settings nor
    // the order of views contribute to its identity.
    fn camera_key(
        &self,
        world: &World,
        view: &crate::scene::GameView,
        entity: crate::ecs::Entity,
        target: TargetId,
        orthographic: bool,
    ) -> u64 {
        let mut hash = DefaultHasher::new();
        (
            world.id,
            world.instance_id,
            self.activation,
            view.id,
            entity,
            target,
        )
            .hash(&mut hash);
        orthographic.hash(&mut hash);
        hash.finish()
    }

    fn cameras(&self, wid: WorldId, cam_dt: f32) -> Result<Vec<RenderCamera>> {
        let w = &self.worlds[&wid];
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
                let orthographic_height = if *e == v.main_camera {
                    v.orthographic_height
                } else {
                    None
                };
                let limits = ViewLimits {
                    bypass: w.bypass_post_process,
                    orthographic: orthographic_height.is_some(),
                    ..Default::default()
                };
                let post = w
                    .volume_post_process(v.id, *e, limits)?
                    .unwrap_or_else(|| {
                        ViewPostProcess::limited(w.post_process.to_post_process(), limits)
                    });
                for adjustment in &post.adjustments {
                    log::trace!(
                        "Post-process {wid:?} {:?} {e:?} {:?}: {}",
                        v.id,
                        adjustment.fields,
                        adjustment.reason
                    );
                }
                let global_params = w.volume_global_params(v.id, *e)?;
                let custom_post_passes = if w.bypass_post_process {
                    Vec::new()
                } else {
                    w.volume_custom_post(v.id, *e)?
                };
                cameras.push(RenderCamera {
                    orthographic_height,
                    post_process: post.settings,
                    global_params,
                    custom_post_passes,
                    view_key: self.camera_key(w, v, *e, target, orthographic_height.is_some()),
                    dt: cam_dt,
                    pose: c.pose,
                    pipeline: c.pipeline,
                    target,
                    exposure: c.exposure,
                });
            }
        }
        Ok(cameras)
    }
}

#[cfg(any(test, target_arch = "wasm32", feature = "native-editor"))]
impl Application {
    pub(crate) fn main_scene_view_key(&self) -> Option<u64> {
        let id = WorldId(1);
        if self.active_world.is_some_and(|active| active != id) {
            return None;
        }
        let world = self.worlds.get(&id)?;
        let view = world.views.iter().find(|v| v.id == ViewId(id.0))?;
        world.ecs.get::<Camera>(view.main_camera)?;
        view.cameras.contains(&view.main_camera).then(|| {
            self.camera_key(
                world,
                view,
                view.main_camera,
                view.viewport.target,
                view.orthographic_height.is_some(),
            )
        })
    }

    pub(crate) fn project_sun_views(
        &self,
        extracted: &[(SceneDelta, Vec<RenderCamera>)],
    ) -> crate::render::pipeline::ProjectSunViews {
        // With no exclusive active world a single extraction can contain
        // play, the scene and several independent asset previews.
        let mut views = crate::render::pipeline::ProjectSunViews::default();
        for (delta, cameras) in extracted {
            if matches!(delta.world, WorldId(1) | WORLD_PLAY) {
                views.keys.extend(cameras.iter().map(|c| c.view_key));
            }
        }
        views.main = self.main_scene_view_key().filter(|k| views.keys.contains(k));
        views
    }
}

/// The outer ECS owns cross-scene state. Each scene keeps its own entity allocator,
/// change ticks and extension schedule, including across editor / play switches.
pub(super) struct Driver {
    ecs: EcsWorld,
    frames: Schedule,
    commands: HashMap<TypeId, Schedule>,
    ids: Vec<WorldId>,
}

#[derive(Resource)]
struct Tick {
    extract: bool,
    id: WorldId,
    first: bool,
    last: bool,
    dt: f32,
    simulation_dt: f32,
    ui: Option<(TargetId, [f32; 2], f32)>,
    output: Output,
    error: Option<Error>,
}

fn schedule() -> Schedule {
    let mut schedule = Schedule::default();
    // These systems have explicit order and share the application. Independent
    // scene systems still use their configured executor.
    schedule.set_executor(SingleThreadedExecutor::new());
    schedule
}

impl Driver {
    fn new() -> Self {
        let mut ecs = EcsWorld::new();
        ecs.insert_resource(Application::default());
        ecs.insert_resource(Tick {
            extract: true,
            id: WorldId(0),
            first: false,
            last: false,
            dt: 0.,
            simulation_dt: 0.,
            ui: None,
            output: Vec::new(),
            error: None,
        });
        let mut frames = schedule();
        frames.add_systems(
            (
                begin_frame.run_if(first),
                (
                    (resume_scene_switch, play_systems, apply_scene_switch)
                        .chain()
                        .run_if(playing)
                        .distributive_run_if(healthy),
                    (
                        preview_viewport.run_if(editing),
                        world_systems,
                        extract_world_delta
                            .run_if(healthy)
                            .run_if(|t: Res<Tick>| t.extract),
                    )
                        .chain()
                        .run_if(healthy),
                )
                    .chain()
                    .run_if(has_world),
                pump_evictions.run_if(last).run_if(healthy),
            )
                .chain(),
        );
        Self {
            ecs,
            frames,
            commands: HashMap::new(),
            ids: Vec::new(),
        }
    }

    pub(super) fn frame(&mut self, dt: f32, extract: bool) -> Result<Output> {
        let app = self.ecs.resource::<Application>();
        self.ids.clear();
        if let Some(active) = app.active_world {
            self.ids.push(active);
        } else {
            self.ids.extend(app.worlds.keys().copied());
        }
        // Lifecycle still advances with no active world.
        if self.ids.is_empty() {
            self.ids.push(WorldId(0));
        }
        for (i, &id) in self.ids.iter().enumerate() {
            {
                let mut t = self.ecs.resource_mut::<Tick>();
                t.id = id;
                t.extract = extract;
                t.first = i == 0;
                t.last = i + 1 == self.ids.len();
                t.dt = dt;
                t.simulation_dt = dt;
                t.ui = None;
            }
            #[cfg(feature = "ecs-monitor")]
            let start = {
                let world = self.ecs.resource::<Application>().worlds.get(&id);
                let enabled = world.is_some_and(|w| w.monitor.is_some());
                self.frames.set_timing_enabled(enabled);
                enabled.then(crate::profiler::now_ns)
            };
            self.frames.run(&mut self.ecs);
            #[cfg(feature = "ecs-monitor")]
            if let Some(start) = start {
                let elapsed = crate::profiler::now_ns().saturating_sub(start);
                let mut app = self.ecs.resource_mut::<Application>();
                let number = app.number;
                if let Some(w) = app.worlds.get_mut(&id) {
                    let stats = w.streaming_state().map(|s| s.mount_stats);
                    if let Some(capture) = &mut w.monitor {
                        capture.finish(
                            number,
                            &self.frames,
                            w.frame_systems.as_deref(),
                            &w.systems,
                            elapsed,
                            stats,
                        );
                    }
                }
            }
            let mut t = self.ecs.resource_mut::<Tick>();
            if let Some(error) = t.error.take() {
                t.output.clear();
                return Err(error);
            }
        }
        Ok(std::mem::take(&mut self.ecs.resource_mut::<Tick>().output))
    }
}

// Return ownership to the host even if a native tool unwinds during a callback.
struct Run<'a> {
    host: &'a mut Application,
    driver: Option<Box<Driver>>,
}
impl Drop for Run<'_> {
    fn drop(&mut self) {
        let mut driver = self.driver.take().unwrap();
        std::mem::swap(self.host, &mut *driver.ecs.resource_mut::<Application>());
        self.host.in_schedule = false;
        self.host.driver = Some(driver);
    }
}

impl Application {
    pub(super) fn scheduled<R>(&mut self, f: impl FnOnce(&mut Driver) -> R) -> R {
        assert!(!self.in_schedule, "recursive application frame");
        let mut driver = self
            .driver
            .take()
            .unwrap_or_else(|| Box::new(Driver::new()));
        self.in_schedule = true;
        std::mem::swap(self, &mut *driver.ecs.resource_mut::<Application>());
        let mut run = Run {
            host: self,
            driver: Some(driver),
        };
        f(run.driver.as_deref_mut().unwrap())
    }
}

fn first(t: Res<Tick>) -> bool {
    t.first
}
fn last(t: Res<Tick>) -> bool {
    t.last
}
fn healthy(t: Res<Tick>) -> bool {
    t.error.is_none()
}
fn has_world(app: Res<Application>, t: Res<Tick>) -> bool {
    app.worlds.contains_key(&t.id)
}
fn playing(app: Res<Application>, t: Res<Tick>) -> bool {
    app.play_session
        .as_ref()
        .is_some_and(|s| s.config.world_id == t.id)
}
fn editing(app: Res<Application>, t: Res<Tick>) -> bool {
    !playing(app, t)
}
fn begin_frame(mut app: ResMut<Application>) {
    let number = app.number;
    app.lifecycle.set_frame(number);
    app.pending_ui_passes.clear();
}

fn resume_scene_switch(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    t.error = app.complete_pending_scene_switch().err();
}

fn play_systems(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    let app = &mut *app;
    let dpi = app.viewport_dpi_scale.clamp(0.5, 4.);
    let w = app.worlds.get_mut(&t.id).unwrap();
    let (target, width, height) = w
        .views
        .first()
        .map(|v| {
            let rt = app.targets.get(&v.viewport.target);
            (
                v.viewport.target,
                rt.map_or(v.viewport.width, |rt| rt.width).max(1),
                rt.map_or(v.viewport.height, |rt| rt.height).max(1),
            )
        })
        .unwrap_or((TargetId(1), 1280, 720));
    let viewport = ([width as f32 / dpi, height as f32 / dpi], dpi);
    app.window_state.physical_size = [width, height];
    w.ecs.insert_resource(app.window_state.clone());
    super::world_frame::play(
        w,
        &app.assets,
        &mut app.lifecycle,
        &mut app.play_session,
        &mut app.pending_input_events,
        t.dt,
        viewport,
    );
    let state = w.ecs.resource::<WindowState>();
    app.window_state.clone_from(&state);
    t.ui = Some((target, state.logical_size, state.dpi_scale));
    let session = app.play_session.as_mut().unwrap();
    for cmd in session.take_window_commands() {
        if !app.window_state.is_pie_embedded || cmd.allowed_in_pie() {
            match &cmd {
                WindowCommand::SetCursorVisible { visible } => {
                    app.window_state.cursor_visible = *visible;
                }
                WindowCommand::SetCursorLocked { locked } => {
                    app.window_state.cursor_locked = *locked;
                }
                _ => {}
            }
            app.pending_window_commands.push(cmd);
        }
    }
}

fn apply_scene_switch(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    let paused = !app.play_session.as_ref().unwrap().is_running();
    match app.complete_pending_scene_switch() {
        Err(error) => t.error = Some(error),
        Ok(switched) if switched || paused => t.simulation_dt = 0.,
        _ => {}
    }
}

fn preview_viewport(app: Res<Application>, mut t: ResMut<Tick>) {
    let w = &app.worlds[&t.id];
    if w.ecs.contains_resource::<ui::UiIdIndex>()
        && let Some(v) = w.views.first()
        && let Some(rt) = app.targets.get(&v.viewport.target)
    {
        let dpi = app.viewport_dpi_scale.clamp(0.5, 4.);
        t.ui = Some((
            v.viewport.target,
            [rt.width.max(1) as f32 / dpi, rt.height.max(1) as f32 / dpi],
            dpi,
        ));
    }
}

fn world_systems(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::WorldUpdate", app.number);
    let app = &mut *app;
    let w = app.worlds.get_mut(&t.id).unwrap();
    let frame = super::world_frame::run(
        w,
        &app.assets,
        &mut app.lifecycle,
        &mut app.play_session,
        t.simulation_dt,
        t.ui.map(|(_, size, dpi)| (size, dpi)),
        t.extract,
    );
    if !t.extract {
        // Removal events expire while extraction is suspended. Rebuild the
        // render scene on the first drawn frame, including any despawns.
        w.needs_full_sync = true;
        w.ecs.clear_trackers();
    }
    t.error = frame.error;
    if let Some(draw_list) = frame.ui {
        if let Some(session) = app
            .play_session
            .as_mut()
            .filter(|s| s.config.world_id == t.id)
        {
            session.last_ui_draw_list = Some(draw_list.clone());
        }
        if !draw_list.is_empty() {
            app.pending_ui_passes.push(UiPass {
                target: t.ui.unwrap().0,
                draw_list,
                assets: app.assets.clone(),
            });
        }
    }
    let out = frame.streaming;
    if !out.cells_to_request.is_empty()
        || !out.cells_to_cancel.is_empty()
        || !out.cells_mounted.is_empty()
        || !out.cells_unmounted.is_empty()
    {
        app.pending_streaming_outputs.push((t.id, out));
    }
}

fn extract_world_delta(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::SceneSync", app.number);
    let app = &mut *app;
    match app.cameras(t.id, t.simulation_dt) {
        Err(error) => t.error = Some(error),
        Ok(cameras) => {
            let w = app.worlds.get_mut(&t.id).unwrap();
            let delta = crate::render::extract_world_delta(w, &app.assets);
            t.output.push((delta, cameras));
        }
    }
}
fn pump_evictions(mut app: ResMut<Application>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Evict", app.number);
    let number = app.number;
    let evicted = app.lifecycle.pump_evictions(number);
    app.apply_evicted_assets(evicted);
}

/// A synchronous host command has a typed reply. Running the small command
/// schedule cannot advance gameplay, animation clocks or the frame counter.
pub trait WorldCommand: Send + Sync + 'static {
    type Reply: Send + Sync + 'static;
    fn apply(self, app: &mut Application) -> Self::Reply;
}

#[derive(Resource)]
struct Mailbox<C: WorldCommand> {
    input: Option<C>,
    reply: Option<C::Reply>,
}

fn apply_command<C: WorldCommand>(mut app: ResMut<Application>, mut mail: ResMut<Mailbox<C>>) {
    let command = mail.input.take().expect("command submitted");
    mail.reply = Some(command.apply(&mut app));
}

impl Application {
    pub fn dispatch<C: WorldCommand>(&mut self, command: C) -> C::Reply {
        if self.in_schedule {
            return command.apply(self);
        }
        self.scheduled(|driver| {
            let ecs = &mut driver.ecs;
            let commands = driver.commands.entry(TypeId::of::<C>()).or_insert_with(|| {
                ecs.insert_resource(Mailbox::<C> {
                    input: None,
                    reply: None,
                });
                let mut commands = schedule();
                commands.add_systems(apply_command::<C>);
                commands
            });
            ecs.resource_mut::<Mailbox<C>>().input = Some(command);
            commands.run(ecs);
            ecs.resource_mut::<Mailbox<C>>()
                .reply
                .take()
                .expect("command completed")
        })
    }
}
