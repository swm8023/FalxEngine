use super::*;
use crate::ecs::{Changed, Entity, Or, Query, RemovedComponents, ResMut, Resource, With};

#[derive(Resource)]
pub struct FrameView {
    pub camera: Option<Entity>,
}

#[derive(Resource)]
pub(crate) struct SimulationTime(pub f32);

use crate::ecs::{EcsWorld, IntoScheduleConfigs, Res, Schedule, schedule::SingleThreadedExecutor};
use crate::scene::{
    animation,
    components::UiDocument,
    hierarchy,
    streaming::{self, StreamingActivity, StreamingActivitySystem, demand, lod_cut},
};
use crate::ui;
use std::{mem, sync::Arc};

/// Only the file commit points need the scene's non-ECS state (views, file
/// indices and instance ID). The system-facing world always owns the actual
/// entity allocator and change ticks. The spare is created once per scene.
#[derive(Resource)]
struct SceneOwner(Box<World>);

#[derive(Resource, Default)]
pub(super) struct Output {
    extract: bool,
    pub error: Option<Error>,
    pub streaming: StreamingStepOutput,
    pub ui: Option<Arc<ui::UiDrawList>>,
}

#[derive(Resource)]
struct Viewport(Option<([f32; 2], f32)>);

fn ui_enabled(viewport: Res<Viewport>) -> bool {
    viewport.0.is_some()
}

fn update_ui_layout(ecs: &mut EcsWorld) {
    let (size, dpi) = ecs.resource::<Viewport>().0.unwrap();
    let assets = ecs.resource::<AssetStore>().clone();
    ui::update_ui_layout(ecs, Some(&assets), size, dpi);
}

fn extract_ui_draw_list(ecs: &mut EcsWorld) {
    let assets = ecs.resource::<AssetStore>().clone();
    let list = ui::extract_ui_draw_list(ecs, Some(&assets));
    ecs.resource_mut::<Output>().ui = Some(list);
}

fn scene_extensions(ecs: &mut EcsWorld) {
    ecs.resource_scope::<SceneOwner, _>(|ecs, mut owner| owner.0.systems.run(ecs));
}

// File operations use the public World API. Rejoin its metadata and storage
// only for the duration of an exclusive system, including on native unwind.
struct Joined<'a> {
    world: &'a mut World,
    ecs: &'a mut EcsWorld,
}
impl Drop for Joined<'_> {
    fn drop(&mut self) {
        mem::swap(self.ecs, &mut self.world.ecs);
    }
}
fn with_world<T>(ecs: &mut EcsWorld, f: impl FnOnce(&mut World) -> T) -> T {
    ecs.resource_scope::<SceneOwner, _>(|ecs, mut owner| {
        mem::swap(ecs, &mut owner.0.ecs);
        let joined = Joined {
            world: &mut owner.0,
            ecs,
        };
        f(joined.world)
    })
}

fn validate_world(ecs: &mut EcsWorld) {
    let error = with_world(ecs, |w| w.validate().err());
    ecs.resource_mut::<Output>().error = error;
}

fn valid(output: Res<Output>) -> bool {
    output.error.is_none()
}

fn begin_streaming_frame(ecs: &mut EcsWorld) {
    with_world(ecs, streaming::begin_streaming_frame)
}
fn step_domains(ecs: &mut EcsWorld) {
    with_world(ecs, streaming::step_domains)
}
fn evaluate_levels(ecs: &mut EcsWorld) {
    with_world(ecs, streaming::evaluate_levels)
}
fn evaluate_cells(ecs: &mut EcsWorld) {
    with_world(ecs, streaming::evaluate_cells)
}
fn end_streaming_frame(ecs: &mut EcsWorld) {
    with_world(ecs, streaming::end_streaming_frame)
}

fn commit<T>(
    ecs: &mut EcsWorld,
    f: impl FnOnce(&mut World, &AssetStore, &mut AssetLifecycleManager) -> T,
) -> T {
    let store = ecs.resource::<AssetStore>().clone();
    ecs.resource_scope::<AssetLifecycleManager, _>(|ecs, mut lifecycle| {
        with_world(ecs, |world| f(world, &store, &mut lifecycle))
    })
}
fn commit_levels(ecs: &mut EcsWorld) {
    commit(ecs, streaming::commit_levels)
}
fn commit_cells(ecs: &mut EcsWorld) {
    let output = commit(ecs, streaming::commit_cells);
    ecs.resource_mut::<Output>().streaming = output;
}

fn advance_environment(ecs: &mut EcsWorld) {
    let dt = ecs.resource::<SimulationTime>().0;
    with_world(ecs, |world| crate::volume::begin(world, dt));
}

fn publish_volumes(ecs: &mut EcsWorld) {
    commit(ecs, crate::volume::publish);
}

pub(crate) struct WorldSchedules {
    pub(crate) play: Schedule,
    pub(crate) frame: Schedule,
}

#[derive(Resource)]
struct GameFrame {
    session: PlaySession,
    input: Vec<InputEvent>,
    events: Vec<ui::UiEvent>,
}

fn begin_input(
    mut input: ResMut<InputState>,
    mut viewport: ResMut<Viewport>,
    mut game: ResMut<GameFrame>,
    mut window: ResMut<WindowState>,
    queue: Option<ResMut<ui::UiEventQueue>>,
) {
    let (size, dpi) = viewport.0.unwrap();
    input.begin_frame();
    input.set_viewport(size[0], size[1], dpi);
    input.cursor_locked = window.cursor_locked;
    input.window_focused = window.focused;
    input.safe_area_insets = window.safe_area_insets;
    for event in game.input.drain(..) {
        input.apply_event(event);
    }
    window.logical_size = input.viewport_size;
    window.dpi_scale = input.dpi_scale;
    window.cursor_locked = input.cursor_locked;
    window.focused = input.window_focused;
    window.safe_area_insets = input.safe_area_insets;
    viewport.0 = Some((input.viewport_size, input.dpi_scale));
    if !game.session.is_running()
        && let Some(mut queue) = queue
    {
        queue.events.clear();
    }
}

fn running(game: Res<GameFrame>) -> bool {
    game.session.is_running()
}

fn reconcile_ui(ecs: &mut EcsWorld) {
    ui::ensure_ui_resources(ecs);
    ecs.resource_scope::<GameFrame, _>(|ecs, mut game| {
        commit(ecs, |world, assets, lifecycle| {
            game.session.reconcile_ui(world, assets, lifecycle)
        })
    });
}

// Input uses the pre-Play mounts. Only revisit them before layout if a page
// or its published gate changed, including files committed since hit testing.
fn pages_changed(
    game: Option<Res<GameFrame>>,
    pages: Query<
        (),
        (
            With<UiDocument>,
            Or<(Changed<UiDocument>, Changed<StreamingActivity>)>,
        ),
    >,
    mut removed: RemovedComponents<UiDocument>,
) -> bool {
    let changed = !removed.is_empty() || !pages.is_empty();
    removed.clear();
    game.is_some() && changed
}

fn pre_layout(ecs: &mut EcsWorld) {
    update_ui_layout(ecs);
}

fn process_ui_interaction(ecs: &mut EcsWorld) {
    let dt = ecs.resource::<SimulationTime>().0;
    let events = ui::process_ui_interaction(ecs, dt);
    ecs.resource_mut::<GameFrame>().events = events;
}

/// Sole gameplay ABI boundary. A requested scene switch is applied by the
/// application after this schedule returns, before simulating the next world.
#[allow(non_snake_case)]
fn GameUpdateSystem(ecs: &mut EcsWorld) {
    let dt = ecs.resource::<SimulationTime>().0;
    ecs.resource_scope::<GameFrame, _>(|ecs, mut game| {
        let game = &mut *game;
        commit(ecs, |world, assets, lifecycle| {
            game.session
                .step_gameplay(world, assets, lifecycle, &game.events, dt)
        })
    });
}

fn play_schedule() -> Schedule {
    let mut play = Schedule::default();
    play.set_executor(SingleThreadedExecutor::new());
    play.add_systems(
        (
            begin_input,
            StreamingActivitySystem,
            reconcile_ui,
            pre_layout,
            process_ui_interaction.run_if(running),
            GameUpdateSystem.run_if(running),
        )
            .chain(),
    );
    play
}

fn build(ecs: &mut EcsWorld) -> Box<WorldSchedules> {
    ecs.init_resource::<lod_cut::rules::LodRuleTable>();
    ecs.init_resource::<lod_cut::BindingWork>();
    ecs.init_resource::<lod_cut::BindingStats>();
    demand::init(ecs);
    crate::animation::init(ecs);
    let mut schedule = Schedule::default();
    // Small passes and ordered structural commits favor a single worker by
    // default. The demand producers have independent access and may run in parallel.
    schedule.set_executor(SingleThreadedExecutor::new());
    schedule.add_systems(
        (
            StreamingActivitySystem,
            advance_environment,
            animation::bind_clips::<false>,
            animation::step_animations,
            scene_extensions,
            crate::animation::bind_characters,
            crate::animation::update_animation_lod_camera,
            crate::animation::step_characters,
            crate::animation::apply_curve_bindings,
            crate::animation::attach_sockets,
            hierarchy::propagate_dirty_transforms,
            validate_world,
            (
                begin_streaming_frame,
                step_domains,
                evaluate_levels,
                commit_levels,
                evaluate_cells,
                commit_cells,
                StreamingActivitySystem,
                (
                    reconcile_ui.run_if(pages_changed),
                    update_ui_layout,
                    extract_ui_draw_list.run_if(|out: Res<Output>| out.extract),
                )
                    .chain()
                    .run_if(ui_enabled),
                animation::bind_clips::<true>,
                animation::step_streamed,
                crate::binding::collect_changes,
                publish_volumes,
                hierarchy::propagate_resolved_poses,
                lod_cut::systems(),
                crate::animation::commit_palettes,
                demand::systems(),
                end_streaming_frame,
            )
                .chain()
                .run_if(valid),
        )
            .chain(),
    );
    Box::new(WorldSchedules {
        play: play_schedule(),
        frame: schedule,
    })
}

#[cfg(all(feature = "multi_threaded", not(target_arch = "wasm32")))]
impl World {
    /// Choose the executor without recreating query state, timers or bindings.
    /// Change only between frames, from a WorldCommand.
    pub fn set_parallel_frame_systems(&mut self, parallel: bool) {
        let schedule = self
            .frame_systems
            .get_or_insert_with(|| build(&mut self.ecs));
        if parallel {
            schedule
                .frame
                .set_executor(crate::ecs::schedule::MultiThreadedExecutor::new());
        } else {
            schedule.frame.set_executor(SingleThreadedExecutor::new());
        }
    }
}

fn exchange_metadata(world: &mut World, owner: &mut SceneOwner) {
    mem::swap(world, &mut owner.0);
    mem::swap(&mut world.ecs, &mut owner.0.ecs);
}

struct Run<'a> {
    world: &'a mut World,
    lifecycle: &'a mut AssetLifecycleManager,
    schedule: Option<Box<WorldSchedules>>,
    play: Option<&'a mut Option<PlaySession>>,
    input: Option<&'a mut Vec<InputEvent>>,
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        let ecs = &mut self.world.ecs;
        if let Some(session) = self.play.take() {
            let game = ecs.remove_resource::<GameFrame>().unwrap();
            if let Some(input) = self.input.take() {
                *input = game.input;
            }
            *session = Some(game.session);
        }
        *self.lifecycle = ecs.remove_resource().unwrap();
        ecs.remove_resource::<AssetStore>();
        ecs.remove_resource::<FrameView>();
        let mut owner = ecs.remove_resource::<SceneOwner>().unwrap();
        exchange_metadata(self.world, &mut owner);
        self.world.ecs.insert_resource(owner);
        self.world.frame_systems = self.schedule.take();
    }
}

impl<'a> Run<'a> {
    fn enter(
        world: &'a mut World,
        assets: &AssetStore,
        lifecycle: &'a mut AssetLifecycleManager,
        dt: f32,
        viewport: Option<([f32; 2], f32)>,
    ) -> Self {
        let schedule = world
            .frame_systems
            .take()
            .unwrap_or_else(|| build(&mut world.ecs));
        #[cfg(feature = "ecs-monitor")]
        let schedule = {
            let mut schedule = schedule;
            if world.systems.is_changed()
                && let Some(capture) = &mut world.monitor
            {
                capture.invalidate();
            }
            let enabled = world.monitor.is_some();
            if enabled && schedule.play.is_changed() {
                // The editor also displays the skipped Play rows.
                schedule
                    .play
                    .initialize(&mut world.ecs)
                    .expect("initialize play schedule");
            }
            schedule.play.set_timing_enabled(enabled);
            schedule.frame.set_timing_enabled(enabled);
            schedule
        };
        let camera = world.views.first().map(|v| v.main_camera);
        let mut owner = world
            .ecs
            .remove_resource::<SceneOwner>()
            .unwrap_or_else(|| SceneOwner(Box::new(World::new(WorldId(0)))));
        exchange_metadata(world, &mut owner);
        world.ecs.insert_resource(owner);
        world.ecs.insert_resource(assets.clone());
        world.ecs.insert_resource(mem::take(lifecycle));
        world.ecs.insert_resource(FrameView { camera });
        world.ecs.insert_resource(SimulationTime(dt));
        world.ecs.insert_resource(Viewport(viewport));
        Self {
            world,
            lifecycle,
            schedule: Some(schedule),
            play: None,
            input: None,
        }
    }

    fn attach_play(
        &mut self,
        session: &'a mut Option<PlaySession>,
        mut input: Option<&'a mut Vec<InputEvent>>,
    ) {
        self.world.ecs.insert_resource(GameFrame {
            session: session.take().expect("active play"),
            input: input.as_deref_mut().map(mem::take).unwrap_or_default(),
            events: Vec::new(),
        });
        self.play = Some(session);
        self.input = input;
    }
}

pub(super) fn play(
    world: &mut World,
    assets: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
    session: &mut Option<PlaySession>,
    input: &mut Vec<InputEvent>,
    dt: f32,
    viewport: ([f32; 2], f32),
) {
    let mut run = Run::enter(world, assets, lifecycle, dt, Some(viewport));
    run.attach_play(session, Some(input));
    let ecs = &mut run.world.ecs;
    ecs.init_resource::<InputState>();
    run.schedule.as_mut().unwrap().play.run(ecs);
}

pub(super) fn run(
    world: &mut World,
    assets: &AssetStore,
    lifecycle: &mut AssetLifecycleManager,
    session: &mut Option<PlaySession>,
    dt: f32,
    viewport: Option<([f32; 2], f32)>,
    extract: bool,
) -> Output {
    let current = session.as_ref().filter(|s| s.config.world_id == world.id);
    world.ecs.insert_resource(crate::animation::CharacterFrame {
        instance: world.instance_id,
        playing: current.is_some_and(|s| s.is_running()),
    });
    let mut run = Run::enter(world, assets, lifecycle, dt, viewport);
    if current.is_some() {
        run.attach_play(session, None);
    }
    let ecs = &mut run.world.ecs;
    ecs.insert_resource(Output {
        extract,
        ..Default::default()
    });
    run.schedule.as_mut().unwrap().frame.run(ecs);
    mem::take(&mut *ecs.resource_mut::<Output>())
}
