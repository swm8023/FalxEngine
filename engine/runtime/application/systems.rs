use super::*;
use crate::ecs::{
    EcsWorld, IntoScheduleConfigs, Res, ResMut, Resource, Schedule,
    schedule::SingleThreadedExecutor,
};
use crate::scene::streaming;
use crate::ui::{self, UiEvent};
use std::any::TypeId;

type Output = Vec<(SceneDelta, Vec<RenderCamera>)>;

impl Application {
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
        Ok(cameras)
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
    id: WorldId,
    first: bool,
    last: bool,
    dt: f32,
    simulation_dt: f32,
    ui: Option<(TargetId, [f32; 2], f32)>,
    events: Vec<UiEvent>,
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
            id: WorldId(0),
            first: false,
            last: false,
            dt: 0.,
            simulation_dt: 0.,
            ui: None,
            events: Vec::new(),
            output: Vec::new(),
            error: None,
        });
        let mut frames = schedule();
        frames.add_systems(
            (
                begin_frame.run_if(first),
                (
                    (
                        resume_scene_switch,
                        begin_input,
                        reconcile_ui,
                        pre_layout,
                        process_ui_interaction.run_if(running),
                        GameUpdateSystem.run_if(running),
                        apply_scene_switch,
                    )
                        .chain()
                        .run_if(playing)
                        .distributive_run_if(healthy),
                    (
                        preview_viewport.run_if(editing),
                        bind_clips,
                        step_animations,
                        world_systems,
                        propagate_transforms,
                        validate_world,
                    )
                        .chain()
                        .run_if(healthy),
                    (
                        (update_ui_layout, extract_ui_draw_list)
                            .chain()
                            .run_if(has_ui),
                        begin_streaming_frame,
                        step_domains,
                        step_levels,
                        step_cells,
                        step_lod_residency_and_cut,
                        reconcile,
                        end_streaming_frame,
                        extract_world_delta,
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

    pub(super) fn frame(&mut self, dt: f32) -> Result<Output> {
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
                t.first = i == 0;
                t.last = i + 1 == self.ids.len();
                t.dt = dt;
                t.simulation_dt = dt;
                t.ui = None;
                t.events.clear();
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
                        capture.finish(number, &self.frames, &w.systems, elapsed, stats);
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
fn running(app: Res<Application>) -> bool {
    app.play_session.as_ref().is_some_and(|s| s.is_running())
}
fn has_ui(t: Res<Tick>) -> bool {
    t.ui.is_some()
}

fn begin_frame(mut app: ResMut<Application>) {
    let number = app.number;
    app.lifecycle.set_frame(number);
    app.pending_ui_passes.clear();
}

fn resume_scene_switch(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    t.error = app.complete_pending_scene_switch().err();
}

fn begin_input(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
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
    w.ecs.init_resource::<InputState>();
    let mut input = w.ecs.resource_mut::<InputState>();
    input.begin_frame();
    input.set_viewport(width as f32 / dpi, height as f32 / dpi, dpi);
    input.cursor_locked = app.window_state.cursor_locked;
    input.window_focused = app.window_state.focused;
    input.safe_area_insets = app.window_state.safe_area_insets;
    for event in app.pending_input_events.drain(..) {
        input.apply_event(event);
    }
    let vp_size = input.viewport_size;
    let effective_dpi = input.dpi_scale;
    app.window_state.physical_size = [width, height];
    app.window_state.logical_size = vp_size;
    app.window_state.dpi_scale = effective_dpi;
    app.window_state.cursor_locked = input.cursor_locked;
    app.window_state.focused = input.window_focused;
    app.window_state.safe_area_insets = input.safe_area_insets;
    w.ecs.insert_resource(app.window_state.clone());
    if !app.play_session.as_ref().is_some_and(|s| s.is_running())
        && let Some(mut queue) = w.ecs.get_resource_mut::<ui::UiEventQueue>()
    {
        queue.events.clear();
    }
    t.ui = Some((target, vp_size, effective_dpi));
}

fn reconcile_ui(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    let w = app.worlds.get_mut(&t.id).unwrap();
    ui::ensure_ui_resources(&mut w.ecs);
    app.play_session
        .as_mut()
        .unwrap()
        .reconcile_ui(w, &app.assets, &mut app.lifecycle);
}

fn pre_layout(app: ResMut<Application>, t: Res<Tick>) {
    update_ui_layout(app, t);
}

fn process_ui_interaction(mut app: ResMut<Application>, mut t: ResMut<Tick>) {
    let w = app.worlds.get_mut(&t.id).unwrap();
    t.events = ui::process_ui_interaction(&mut w.ecs, t.dt);
}

/// Only the play schedule delivers Start, UI events and Update to the gameplay ABI.
#[allow(non_snake_case)]
fn GameUpdateSystem(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    let w = app.worlds.get_mut(&t.id).unwrap();
    let session = app.play_session.as_mut().unwrap();
    session.step_gameplay(w, &app.assets, &mut app.lifecycle, &t.events, t.dt);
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

fn update_ui_layout(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    let (_, size, dpi) = t.ui.unwrap();
    let w = app.worlds.get_mut(&t.id).unwrap();
    ui::update_ui_layout(&mut w.ecs, Some(&app.assets), size, dpi);
}

fn extract_ui_draw_list(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    let (target, _, _) = t.ui.unwrap();
    let w = app.worlds.get_mut(&t.id).unwrap();
    let draw_list = ui::extract_ui_draw_list(&mut w.ecs, Some(&app.assets));
    if let Some(session) = app
        .play_session
        .as_mut()
        .filter(|s| s.config.world_id == t.id)
    {
        session.last_ui_draw_list = Some(draw_list.clone());
    }
    if !draw_list.is_empty() {
        app.pending_ui_passes.push(UiPass {
            target,
            draw_list,
            assets: app.assets.clone(),
        });
    }
}

fn bind_clips(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    let w = app.worlds.get_mut(&t.id).unwrap();
    crate::scene::animation::bind_clips(&mut w.ecs, &app.assets);
}
fn step_animations(mut app: ResMut<Application>, t: Res<Tick>) {
    let w = app.worlds.get_mut(&t.id).unwrap();
    crate::scene::animation::step_animations(&mut w.ecs, t.simulation_dt);
}
fn world_systems(mut app: ResMut<Application>, t: Res<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::WorldUpdate", app.number);
    let w = app.worlds.get_mut(&t.id).unwrap();
    #[cfg(feature = "ecs-monitor")]
    if w.systems.is_changed()
        && let Some(capture) = &mut w.monitor
    {
        capture.invalidate();
    }
    w.systems.run(&mut w.ecs);
}
fn propagate_transforms(mut app: ResMut<Application>, t: Res<Tick>) {
    let w = app.worlds.get_mut(&t.id).unwrap();
    crate::scene::hierarchy::propagate_transforms(&mut w.ecs, w.last_sync_tick);
}
fn validate_world(app: Res<Application>, mut t: ResMut<Tick>) {
    t.error = app.worlds[&t.id].validate().err();
}

fn begin_streaming_frame(mut app: ResMut<Application>, t: Res<Tick>) {
    streaming::begin_streaming_frame(app.worlds.get_mut(&t.id).unwrap());
}
fn step_domains(mut app: ResMut<Application>, t: Res<Tick>) {
    streaming::step_domains(app.worlds.get_mut(&t.id).unwrap());
}
fn step_levels(mut app: ResMut<Application>, t: Res<Tick>) {
    let app = &mut *app;
    streaming::step_levels(
        app.worlds.get_mut(&t.id).unwrap(),
        &app.assets,
        &mut app.lifecycle,
    );
}
fn step_cells(mut app: ResMut<Application>, t: Res<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Cells", app.number);
    let app = &mut *app;
    let out = streaming::step_cells(
        app.worlds.get_mut(&t.id).unwrap(),
        &app.assets,
        &mut app.lifecycle,
    );
    if !out.sections_to_request.is_empty()
        || !out.sections_to_cancel.is_empty()
        || !out.sections_mounted.is_empty()
        || !out.sections_unmounted.is_empty()
    {
        app.pending_streaming_outputs.push((t.id, out));
    }
}
fn step_lod_residency_and_cut(mut app: ResMut<Application>, t: Res<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::LodCut", app.number);
    let app = &mut *app;
    streaming::step_lod_residency_and_cut(
        app.worlds.get_mut(&t.id).unwrap(),
        &app.assets,
        &mut app.lifecycle,
    );
}
fn reconcile(mut app: ResMut<Application>, t: Res<Tick>) {
    crate::profile_scope!(crate::profiler::MODULE_CPU, "Game::Demand", app.number);
    let app = &mut *app;
    streaming::demand::reconcile(
        app.worlds.get_mut(&t.id).unwrap(),
        &app.assets,
        &mut app.lifecycle,
    );
}
fn end_streaming_frame(mut app: ResMut<Application>, t: Res<Tick>) {
    streaming::end_streaming_frame(app.worlds.get_mut(&t.id).unwrap());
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
