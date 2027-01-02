use super::*;
use crate::animation::{CharacterSystems, FixedClock, FixedFrame};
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
    refresh_sockets: bool,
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

fn simulating(session: &PlaySession) -> bool {
    session.is_running() && session.pending_scene_switch().is_none() && !session.stop_requested()
}

fn sync_physics(ecs: &mut EcsWorld) {
    if ecs
        .get_resource::<GameFrame>()
        .is_some_and(|game| simulating(&game.session))
    {
        crate::physics::sync(ecs);
    }
}

fn sync_committed_physics(ecs: &mut EcsWorld) {
    sync_physics(ecs);
    // A streamed body can leave the world after simulation and before skinning.
    let in_play = ecs.contains_resource::<GameFrame>();
    if crate::animation::update_ragdolls(ecs, in_play) {
        ecs.resource_mut::<Output>().refresh_sockets = true;
    }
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

/// Per-display-frame gameplay. A requested scene switch is applied by the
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

impl WorldSchedules {
    /// Advance the world's shared clock even when the character query is empty.
    /// A standalone character schedule can run without a Play session.
    pub(crate) fn fixed_frame(ecs: &mut EcsWorld, characters: &mut CharacterSystems) {
        let playing = ecs.resource::<FixedFrame>().playing;
        let elapsed = ecs.resource::<SimulationTime>().0;
        let mut clock = ecs.resource_mut::<FixedClock>();
        let start = clock.tick;
        let final_tick = clock.begin_frame(playing, elapsed);
        characters.get_mut(ecs).unwrap().begin_frame(final_tick);
        characters.apply(ecs);
        if start == final_tick {
            let in_play = ecs.contains_resource::<GameFrame>();
            crate::animation::update_ragdolls(ecs, in_play);
        }

        let dt = FixedClock::STEP;
        let mut step_characters = |ecs: &mut EcsWorld| {
            characters.get_mut(ecs).unwrap().step(final_tick);
            characters.apply(ecs);
        };
        for tick in (start + 1)..=final_tick {
            ecs.resource_mut::<FixedClock>().tick = tick;
            let running = ecs.try_resource_scope::<GameFrame, _>(|ecs, mut game| {
                commit(ecs, |world, assets, lifecycle| {
                    game.session
                        .fixed_update(world, assets, lifecycle, tick, dt)
                });
                crate::physics::begin_step(ecs, tick, dt);
                crate::animation::prepare_ragdolls(ecs, dt);
                step_characters(ecs);
                crate::physics::end_step(ecs, tick, dt);
                commit(ecs, |world, assets, lifecycle| {
                    game.session
                        .fixed_post_update(world, assets, lifecycle, tick, dt)
                });
                crate::animation::update_ragdolls(ecs, true);
                simulating(&game.session)
            });
            match running {
                Some(true) => {}
                Some(false) => {
                    // Finish the current tick, then stop catch-up on a switch or fault.
                    ecs.resource_mut::<FixedFrame>().playing = false;
                    ecs.resource_mut::<FixedClock>().pause();
                    break;
                }
                None => step_characters(ecs),
            }
        }
        characters.get_mut(ecs).unwrap().finish_frame();
    }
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
            sync_physics,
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
            WorldSchedules::fixed_frame,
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
                sync_committed_physics,
                (
                    crate::animation::attach_sockets,
                    hierarchy::propagate_dirty_transforms,
                )
                    .chain()
                    .run_if(|out: Res<Output>| out.refresh_sockets),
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
    world.ecs.insert_resource(FixedFrame {
        instance: world.instance_id,
        playing: current.is_some_and(simulating),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::{DeferredGameplayCmd, GameplayContext, GameplayHost};
    use crate::physics::{self, Collider, RigidBody};
    use crate::scene::streaming::LevelActivity;

    #[test]
    fn physics_without_animators_keeps_time_across_zero_steps_pause_and_catch_up() {
        let mut app = Application::default();
        let id = WorldId(1);
        app.start_play_session(
            PlayConfig::default(),
            None,
            &SceneAsset::default(),
            640,
            480,
        )
        .unwrap();
        let ecs = &mut app.worlds.get_mut(&id).unwrap().ecs;
        let falling = ecs.spawn((RigidBody::default(), Pose::default())).id();
        let sample = |app: &Application| {
            let ecs = &app.worlds[&id].ecs;
            let clock = ecs.resource::<FixedClock>();
            assert_eq!(physics::stats(ecs).tick, clock.tick);
            (clock.tick, clock.render_alpha())
        };
        app.simulate(FixedClock::STEP * 0.5).unwrap();
        assert_eq!(sample(&app), (0, 0.5));
        app.set_play_paused(true);
        app.simulate(1.).unwrap();
        assert_eq!(sample(&app), (0, 0.));
        app.set_play_paused(false);
        app.simulate(FixedClock::STEP * 0.5).unwrap();
        assert_eq!(sample(&app), (1, 0.));
        app.simulate(1.).unwrap();
        assert_eq!(sample(&app), (9, 0.));
        assert!(
            app.worlds[&id]
                .ecs
                .get::<Pose>(falling)
                .unwrap()
                .translation[1]
                < 0.
        );
        app.simulate(0.).unwrap();
        assert_eq!(sample(&app), (9, 0.));
        app.stop_play_session(None);
        app.simulate(0.05).unwrap();
        assert_eq!(sample(&app), (9, 0.));
    }

    #[test]
    fn zero_step_syncs_before_gameplay_and_after_activity_changes() {
        struct Disable(Entity);
        impl GameplayHost for Disable {
            fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
                assert_eq!(physics::stats(&ctx.world.ecs).colliders, 1);
                ctx.world.ecs.get_mut::<LevelActivity>(self.0).unwrap().0 = false;
                Ok(())
            }
        }

        let mut app = Application::default();
        app.start_play_session(
            PlayConfig::default(),
            None,
            &SceneAsset::default(),
            640,
            480,
        )
        .unwrap();
        let ecs = &mut app.worlds.get_mut(&WorldId(1)).unwrap().ecs;
        let collider = ecs
            .spawn((Collider::default(), Pose::default(), LevelActivity(true)))
            .id();
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Disable(collider)));
        app.simulate(0.).unwrap();
        let ecs = &app.worlds[&WorldId(1)].ecs;
        assert!(!streaming::active(ecs, collider));
        assert_eq!(physics::stats(ecs).colliders, 0);
        assert_eq!(ecs.resource::<FixedClock>().tick, 0);
    }

    #[test]
    fn post_step_scene_switch_stops_catch_up_until_the_replacement_is_ready() {
        struct Switch;
        impl GameplayHost for Switch {
            fn on_after_physics(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
                assert_eq!(ctx.fixed_tick, Some(1));
                ctx.deferred
                    .push(DeferredGameplayCmd::LoadScene("next".into()));
                Ok(())
            }
        }

        let mut app = Application::default();
        let next = AssetUid([9; 16]);
        let mut config = PlayConfig::default();
        config.scenes.insert("next".into(), next);
        app.start_play_session(config, None, &SceneAsset::default(), 640, 480)
            .unwrap();
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(Switch));
        for _ in 0..2 {
            app.simulate(0.05).unwrap();
            assert_eq!(
                app.play_session().unwrap().pending_scene_switch(),
                Some(next)
            );
            let clock = app.worlds[&WorldId(1)].ecs.resource::<FixedClock>();
            assert_eq!(clock.tick, 1);
            assert!(!clock.is_interpolated());
        }
    }
}
