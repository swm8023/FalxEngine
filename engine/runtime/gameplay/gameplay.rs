//! Compiled project behaviors with direct access to the live ECS world.
mod api;
mod fixed_input;
mod physics;
pub use physics::GameplayPhysics;
pub mod bridge;
pub mod components;
pub mod properties;
pub mod session;
pub mod volume;
mod volume_api;
pub use volume_api::VolumeField;

/// ABI 5 adds fixed-step hooks and a tick-specific input view.
pub const ABI: u32 = 5;
pub const EMPTY_MODULE: &[u8] = b"FALX-NO-GAMEPLAY";
pub use components::{GameplayProps, GameplayTags, GameplayValue};
pub use session::{
    DeferredGameplayCmd, GameInstance, GameplayContext, GameplayFactory, GameplayHost, PlayConfig,
    PlaySession, PlayStatus, WORLD_PLAY,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Application;
    use crate::fileloader::cooked::{
        AnimationClipAsset, AnimatorData, BehaviorAsset, LightData, LightKind, RenderBundle,
        SceneAsset, TrackProperty, TransformTrack, UiLayoutAsset, UiNodeDef, UiTextAlign,
        UiTextDef, UiVal, UiWidgetDef,
    };
    use crate::fileloader::uid::AssetUid;
    use crate::foundation::{Result, WorldId};
    use crate::input::{InputEvent, KeyCode, MouseButton};
    use crate::scene::{Camera, Light, Pose, TransformAnimator, Visibility};
    use crate::ui::UiEvent;
    use crate::ui::{
        UiCheckbox, UiDropdown, UiIdIndex, UiModal, UiProgressBar, UiRadioGroup, UiScrollPosition,
        UiSlider, UiText, UiTextInput, UiToggle,
    };
    use GameplayValue as V;
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_basic_scene(
        name: &str,
        behavior_uid: Option<AssetUid>,
        layout_uid: Option<AssetUid>,
    ) -> SceneAsset {
        let mut scene = SceneAsset {
            name: name.into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Hero".into(),
                    transform: Pose::default(),
                    visible: true,
                    mesh_renderer: None,
                    light: None,
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(0),
                RenderBundle {
                    id: 2,
                    parent: None,
                    name: "Sun".into(),
                    transform: Pose::default(),
                    visible: true,
                    mesh_renderer: None,
                    light: Some(LightData {
                        kind: LightKind::Directional,
                        color: [1.0, 1.0, 1.0],
                        intensity: 2.0,
                        cast_shadow: false,
                        ..Default::default()
                    }),
                    camera: None,
                    environment: None,
                    animator: None,
                }
                .record(1),
            ],
            ..Default::default()
        };
        use crate::scene::components::*;
        if let Some(asset) = layout_uid {
            scene.entities[0].put(UiDocument { asset });
        }
        if let Some(behavior) = behavior_uid {
            scene.entities[0].put(Behaviors {
                bindings: vec![Binding {
                    behavior,
                    key: 1,
                    enabled: true,
                    overrides: Default::default(),
                }],
            });
        }
        scene
    }

    fn make_widget_ui() -> UiLayoutAsset {
        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);

        let mut btn = UiNodeDef {
            id: "start_btn".into(),
            parent: Some("root".into()),
            background: Some([0.2, 0.4, 0.8, 1.0]),
            text: Some(UiTextDef {
                content: "Start".into(),
                font: None,
                size: 16.0,
                line_height: None,
                color: [1.0; 4],
                align: UiTextAlign::Center,
                wrap: false,
            }),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        btn.style.width = UiVal::Px(120.0);
        btn.style.height = UiVal::Px(40.0);

        let mut bar = UiNodeDef {
            id: "hp_bar".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::ProgressBar {
                value: 0.25,
                fill_color: [0.1, 0.8, 0.2, 1.0],
                vertical: false,
            }),
            ..Default::default()
        };
        bar.style.width = UiVal::Px(120.0);
        bar.style.height = UiVal::Px(20.0);

        let mut slider = UiNodeDef {
            id: "vol_slider".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Slider {
                min: 0.0,
                max: 100.0,
                value: 20.0,
                step: 5.0,
                vertical: false,
                disabled: false,
                fill_color: [0.2, 0.6, 1.0, 1.0],
                thumb_color: [1.0; 4],
            }),
            ..Default::default()
        };
        slider.style.width = UiVal::Px(120.0);
        slider.style.height = UiVal::Px(24.0);

        let mut cb = UiNodeDef {
            id: "mute_cb".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Checkbox {
                checked: false,
                disabled: false,
                check_color: [0.2, 0.8, 0.3, 1.0],
            }),
            ..Default::default()
        };
        cb.style.width = UiVal::Px(24.0);
        cb.style.height = UiVal::Px(24.0);

        let mut tg = UiNodeDef {
            id: "vsync_tg".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Toggle {
                checked: true,
                disabled: false,
                on_color: [0.2, 0.7, 0.4, 1.0],
                off_color: [0.3, 0.3, 0.35, 1.0],
                knob_color: [1.0; 4],
            }),
            ..Default::default()
        };
        tg.style.width = UiVal::Px(44.0);
        tg.style.height = UiVal::Px(24.0);

        let mut rg = UiNodeDef {
            id: "diff_group".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::RadioGroup {
                selected: "normal".into(),
            }),
            ..Default::default()
        };
        rg.style.width = UiVal::Px(120.0);
        rg.style.height = UiVal::Px(24.0);

        let mut scroll = UiNodeDef {
            id: "log_scroll".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::ScrollView {
                scroll_x: false,
                scroll_y: true,
                show_scrollbar: true,
                scrollbar_color: [0.7; 4],
            }),
            ..Default::default()
        };
        scroll.style.width = UiVal::Px(120.0);
        scroll.style.height = UiVal::Px(60.0);
        scroll.style.overflow_y = crate::fileloader::cooked::UiOverflowAxis::Scroll;

        let mut scroll_item = UiNodeDef {
            id: "log_scroll_item".into(),
            parent: Some("log_scroll".into()),
            ..Default::default()
        };
        scroll_item.style.width = UiVal::Px(100.0);
        scroll_item.style.height = UiVal::Px(200.0);
        scroll_item.style.flex_shrink = 0.0;

        let mut input = UiNodeDef {
            id: "name_input".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::TextInput {
                value: "Player".into(),
                placeholder: "Name".into(),
                max_len: Some(32),
                disabled: false,
                text_color: [1.0; 4],
                placeholder_color: [0.6; 4],
                font_size: 16.0,
            }),
            ..Default::default()
        };
        input.style.width = UiVal::Px(140.0);
        input.style.height = UiVal::Px(30.0);

        let mut dd = UiNodeDef {
            id: "quality_dd".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Dropdown {
                options: vec!["Low".into(), "High".into()],
                selected: 0,
                disabled: false,
                menu_bg: [0.15, 0.17, 0.22, 1.0],
                highlight_color: [0.24, 0.58, 0.96, 1.0],
                text_color: [1.0; 4],
                font_size: 16.0,
            }),
            ..Default::default()
        };
        dd.style.width = UiVal::Px(120.0);
        dd.style.height = UiVal::Px(30.0);

        let mut modal = UiNodeDef {
            id: "pause_modal".into(),
            parent: Some("root".into()),
            widget: Some(UiWidgetDef::Modal {
                open: false,
                close_on_backdrop: true,
                close_on_escape: true,
                scrim_color: [0.0, 0.0, 0.0, 0.6],
            }),
            ..Default::default()
        };
        modal.style.width = UiVal::Percent(100.0);
        modal.style.height = UiVal::Percent(100.0);

        UiLayoutAsset {
            name: "Widgets".into(),
            default_font: None,
            nodes: crate::fileloader::cooked::UiLayoutAsset::records(vec![
                root,
                btn,
                bar,
                slider,
                cb,
                tg,
                rg,
                scroll,
                scroll_item,
                input,
                dd,
                modal,
            ]),
        }
    }

    #[test]
    fn rust_tracks_both_contacts_and_positions_ui_in_logical_pixels() {
        let mut app = Application::default();
        let behavior_uid = AssetUid::deterministic("test", "/gameplay/touch.rs");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/touch.ui.toml");
        let mut layout = make_widget_ui();
        let mut style = layout.nodes[1]
            .require::<crate::scene::components::Layout>()
            .unwrap();
        style.value.position_type = crate::fileloader::cooked::UiPositionType::Absolute;
        layout.nodes[1].put(style);
        app.assets.upsert_ui_layout(ui_uid, Arc::new(layout));
        struct Touch;
        impl GameplayHost for Touch {
            fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
                let touches = &ctx.input().touches;
                let count = touches.len();
                if let [a, b] = touches[..]
                    && ctx.input().touch_enabled
                    && a.id == 9
                    && b.id == 3
                {
                    let height = ctx
                        .world
                        .ecs
                        .get::<crate::ui::UiComputedNode>(ctx.ui_entity("root").unwrap())
                        .unwrap()
                        .rect()[3];
                    let button = ctx.ui_entity("start_btn").unwrap();
                    let mut node = ctx.world.ecs.get_mut::<crate::ui::UiNode>(button).unwrap();
                    node.left = UiVal::Px(a.pos[0] - a.start[0]);
                    node.top = UiVal::Px(height - b.pos[1]);
                }
                ctx.instance.set("contacts", V::Int(count as i64));
                Ok(())
            }
        }
        app.assets.upsert_behavior(
            behavior_uid,
            Arc::new(BehaviorAsset::from_rust("touch", "").unwrap()),
        );
        let scene = make_basic_scene("Touch", Some(behavior_uid), Some(ui_uid));
        app.set_dpi_scale(2.0);
        app.start_play_session(
            PlayConfig {
                factory: Some(|_| Some(Box::new(Touch))),
                ..Default::default()
            },
            None,
            &scene,
            1600,
            1200,
        )
        .unwrap();
        app.push_input_event(InputEvent::TouchStart {
            id: 9,
            x: 10.0,
            y: 500.0,
        });
        app.push_input_event(InputEvent::TouchStart {
            id: 3,
            x: 720.0,
            y: 480.0,
        });
        app.frame(0.016).unwrap();
        let session = app.play_session().unwrap();
        assert!(session.is_running(), "{:?}", session.fault_message());
        app.push_input_event(InputEvent::TouchMove {
            id: 3,
            x: 650.0,
            y: 510.0,
        });
        app.push_input_event(InputEvent::TouchMove {
            id: 9,
            x: 70.0,
            y: 440.0,
        });
        app.frame(0.016).unwrap();
        let ecs = &app.worlds[&WorldId(1)].ecs;
        let button = ecs.resource::<UiIdIndex>().get("start_btn").unwrap();
        let rect = ecs.get::<crate::ui::UiComputedNode>(button).unwrap();
        assert_eq!([rect.x, rect.y], [60.0, 90.0]);
        let input = ecs.resource::<crate::input::InputState>();
        assert_eq!(input.touch(9).unwrap().pos, [70.0, 440.0]);
        assert_eq!(input.touch(9).unwrap().delta, [60.0, -60.0]);
        assert!(!input.is_mouse_down(MouseButton::Left));
        app.push_input_event(InputEvent::TouchEnd {
            id: 9,
            x: 70.0,
            y: 440.0,
        });
        app.frame(0.016).unwrap();
        assert_eq!(
            app.play_session().unwrap().instance.get("contacts"),
            Some(&GameplayValue::Int(1))
        );
        app.push_input_event(InputEvent::FocusLost);
        app.frame(0.016).unwrap();
        assert_eq!(
            app.play_session().unwrap().instance.get("contacts"),
            Some(&GameplayValue::Int(0))
        );
    }

    #[test]
    fn rust_gamemode_controls_3d_world_all_ui_widgets_and_lifecycle() {
        let mut app = Application::default();
        let clip_uid = AssetUid::deterministic("test", "/assets/anim/spin");
        app.assets.upsert_animation(
            clip_uid,
            Arc::new(AnimationClipAsset {
                name: "spin".into(),
                duration: 2.0,
                looping: true,
                tracks: vec![TransformTrack {
                    node_index: None,
                    interpolation: crate::rig::Interpolation::Linear,
                    target_node: "Hero".into(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 2.0],
                    values: vec![[0.0, 0.0, 0.0, 0.0], [2.0, 0.0, 0.0, 0.0]],
                }],
                compressed: None,
            }),
        );

        let behavior_uid = AssetUid::deterministic("test", "/gameplay/main_mode.rs");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/widgets.ui.toml");
        let scene_uid = AssetUid::deterministic("test", "/assets/scenes/main.scene.toml");

        struct Mode(i64);
        impl GameplayHost for Mode {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                let hero = ctx.find_entity("Hero").unwrap();
                let mut tags = GameplayTags::default();
                tags.add("player");
                let mut props = GameplayProps::default();
                props.set("hp", V::Int(95));
                ctx.world
                    .ecs
                    .entity_mut(hero)
                    .insert((tags, props, Visibility(false)));
                {
                    let mut t = ctx.world.ecs.get_mut::<Pose>(hero).unwrap();
                    t.translation = [1.5, 2.5, 3.5];
                    t.rotation = [0., 1., 0.];
                    t.scale = [2.; 3];
                }
                ctx.world
                    .ecs
                    .get_mut::<TransformAnimator>(hero)
                    .unwrap()
                    .playing = false;
                let sun = ctx.find_entity("Sun").unwrap();
                ctx.world.ecs.get_mut::<Light>(sun).unwrap().0.intensity = 7.5;
                let cam = ctx.world.views[0].main_camera;
                ctx.world.ecs.get_mut::<Camera>(cam).unwrap().pose.eye = [0., 5., 10.];
                let temp = ctx.world.ecs.spawn_empty().id();
                ctx.world.ecs.despawn(temp);
                ctx.set_text("start_btn", "Ready");
                ctx.set_progress("hp_bar", 0.75);
                macro_rules! widget {
                    ($id:literal,$ty:ty) => {{
                        let e = ctx.ui_entity($id).unwrap();
                        ctx.world.ecs.get_mut::<$ty>(e).unwrap()
                    }};
                }
                let mut slider = widget!("vol_slider", UiSlider);
                slider.value = slider.clamp_and_snap(63.);
                widget!("mute_cb", UiCheckbox).checked = true;
                widget!("vsync_tg", UiToggle).checked = false;
                widget!("diff_group", UiRadioGroup).selected = "hard".into();
                widget!("log_scroll", UiScrollPosition).y = 12.;
                widget!("name_input", UiTextInput).value = "Alice".into();
                let mut dd = widget!("quality_dd", UiDropdown);
                dd.options = vec!["Low".into(), "Med".into(), "Ultra".into()];
                dd.selected = 2;
                widget!("pause_modal", UiModal).open = false;
                ctx.instance.set("started", V::Bool(true));
                ctx.log("started_ok");
                Ok(())
            }
            fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, ev: &UiEvent) -> Result<()> {
                if matches!(ev,UiEvent::Click{id,..} if id=="start_btn") {
                    self.0 += 1;
                    ctx.set_text("start_btn", format!("Clicked:{}", self.0));
                    ctx.instance
                        .set("ui_captured", V::Bool(ctx.input().pointer_captured_by_ui));
                }
                Ok(())
            }
            fn on_update(&mut self, ctx: &mut GameplayContext<'_>, dt: f32) -> Result<()> {
                let hero = ctx.find_entity("Hero").unwrap();
                if ctx.input().is_key_down(KeyCode::D) && !ctx.input().keyboard_captured_by_ui {
                    ctx.world.ecs.get_mut::<Pose>(hero).unwrap().translation[0] += dt * 10.;
                }
                let count = ctx
                    .world
                    .ecs
                    .query::<&GameplayTags>()
                    .iter(&ctx.world.ecs)
                    .filter(|tags| tags.has("player"))
                    .count();
                ctx.instance.set("tagged_count", V::Int(count as i64));
                ctx.instance.set(
                    "hero_hp",
                    ctx.world
                        .ecs
                        .get::<GameplayProps>(hero)
                        .unwrap()
                        .get("hp")
                        .unwrap()
                        .clone(),
                );
                Ok(())
            }
            fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                ctx.instance.set("stopped", V::Bool(true));
                Ok(())
            }
        }
        app.assets.upsert_behavior(
            behavior_uid,
            Arc::new(BehaviorAsset::from_rust("main_mode", "").unwrap()),
        );
        app.assets
            .upsert_ui_layout(ui_uid, Arc::new(make_widget_ui()));

        let mut scene = make_basic_scene("Main", Some(behavior_uid), Some(ui_uid));
        scene.entities[0].put(AnimatorData {
            clip: clip_uid,
            speed: 1.0,
            playing: true,
            looping: true,
        });
        app.assets.upsert_scene(scene_uid, Arc::new(scene.clone()));

        let cfg = PlayConfig {
            factory: Some(|_| Some(Box::new(Mode(0)))),
            world_id: WorldId(1),
            scenes: BTreeMap::from([("/assets/scenes/main".into(), scene_uid)]),
            ui_layouts: BTreeMap::from([("/assets/ui/widgets".into(), ui_uid)]),
            ..Default::default()
        };
        app.start_play_session(cfg, Some(scene_uid), &scene, 800, 600)
            .unwrap();

        // Frame 1: on_start + on_update run, Frame carries UiPass.
        app.push_input_event(InputEvent::KeyDown { key: KeyCode::D });
        let frame1 = app.frame(0.1).unwrap();
        assert_eq!(frame1.ui_passes.len(), 1);
        assert!(!frame1.ui_passes[0].draw_list.is_empty());

        let world = &app.worlds[&WorldId(1)];
        let hero = world.source_id_to_entity[&1];
        let sun = world.source_id_to_entity[&2];
        let hero_tf = world.ecs.get::<Pose>(hero).unwrap();
        assert!(
            (hero_tf.translation[0] - 2.5).abs() < 1e-4,
            "tf={hero_tf:?}"
        );
        assert!((hero_tf.translation[1] - 2.5).abs() < 1e-4);
        assert_eq!(hero_tf.scale, [2.0, 2.0, 2.0]);
        assert!(!world.ecs.get::<Visibility>(hero).unwrap().0);
        assert!(!world.ecs.get::<TransformAnimator>(hero).unwrap().playing);
        assert!((world.ecs.get::<Light>(sun).unwrap().0.intensity - 7.5).abs() < 1e-4);
        let cam = world.ecs.get::<Camera>(world.views[0].main_camera).unwrap();
        assert_eq!(cam.pose.eye, [0.0, 5.0, 10.0]);

        let idx = world.ecs.resource::<UiIdIndex>();
        assert_eq!(
            world
                .ecs
                .get::<UiText>(idx.get("start_btn").unwrap())
                .unwrap()
                .content,
            "Ready"
        );
        assert!(
            (world
                .ecs
                .get::<UiProgressBar>(idx.get("hp_bar").unwrap())
                .unwrap()
                .value
                - 0.75)
                .abs()
                < 1e-4
        );
        assert!(
            (world
                .ecs
                .get::<UiSlider>(idx.get("vol_slider").unwrap())
                .unwrap()
                .value
                - 65.0)
                .abs()
                < 1e-4
        );
        assert!(
            world
                .ecs
                .get::<UiCheckbox>(idx.get("mute_cb").unwrap())
                .unwrap()
                .checked
        );
        assert!(
            !world
                .ecs
                .get::<UiToggle>(idx.get("vsync_tg").unwrap())
                .unwrap()
                .checked
        );
        assert_eq!(
            world
                .ecs
                .get::<UiRadioGroup>(idx.get("diff_group").unwrap())
                .unwrap()
                .selected,
            "hard"
        );
        assert!(
            (world
                .ecs
                .get::<UiScrollPosition>(idx.get("log_scroll").unwrap())
                .unwrap()
                .y
                - 12.0)
                .abs()
                < 1e-4
        );
        assert_eq!(
            world
                .ecs
                .get::<UiTextInput>(idx.get("name_input").unwrap())
                .unwrap()
                .value,
            "Alice"
        );
        let dd = world
            .ecs
            .get::<UiDropdown>(idx.get("quality_dd").unwrap())
            .unwrap();
        assert_eq!(dd.options, vec!["Low", "Med", "Ultra"]);
        assert_eq!(dd.selected, 2);
        assert!(
            !world
                .ecs
                .get::<UiModal>(idx.get("pause_modal").unwrap())
                .unwrap()
                .open
        );

        let session = app.play_session().unwrap();
        assert_eq!(
            session.instance.get("tagged_count"),
            Some(&GameplayValue::Int(1))
        );
        assert_eq!(
            session.instance.get("hero_hp"),
            Some(&GameplayValue::Int(95))
        );
        assert_eq!(session.logs, vec!["started_ok"]);

        // Frame 2: Click start_btn at (20, 20) -> on_ui_event fires and pointer_captured_by_ui is true.
        app.push_input_event(InputEvent::KeyUp { key: KeyCode::D });
        app.push_input_event(InputEvent::PointerDown {
            button: MouseButton::Left,
            x: 20.0,
            y: 20.0,
        });
        app.frame(0.016).unwrap();
        app.push_input_event(InputEvent::PointerUp {
            button: MouseButton::Left,
            x: 20.0,
            y: 20.0,
        });
        app.frame(0.016).unwrap();

        let world = &app.worlds[&WorldId(1)];
        let btn_e = world.ecs.resource::<UiIdIndex>().get("start_btn").unwrap();
        assert_eq!(world.ecs.get::<UiText>(btn_e).unwrap().content, "Clicked:1");
        assert_eq!(
            app.play_session().unwrap().instance.get("ui_captured"),
            Some(&GameplayValue::Bool(true))
        );

        // Pause freezes simulation; Stop calls on_stop cleanly.
        app.set_play_paused(true);
        app.push_input_event(InputEvent::KeyDown { key: KeyCode::D });
        let before_x = app.worlds[&WorldId(1)]
            .ecs
            .get::<Pose>(hero)
            .unwrap()
            .translation[0];
        let paused_frame = app.frame(0.5).unwrap();
        assert_eq!(paused_frame.ui_passes.len(), 1);
        let after_x = app.worlds[&WorldId(1)]
            .ecs
            .get::<Pose>(hero)
            .unwrap()
            .translation[0];
        assert!((after_x - before_x).abs() < 1e-6);

        let stopped_flag = {
            let mut s = app.play_session.take().unwrap();
            let w = app.worlds.get_mut(&WorldId(1)).unwrap();
            s.stop_host(w, &app.assets, &mut app.lifecycle);
            s.instance.get("stopped").cloned()
        };
        assert_eq!(stopped_flag, Some(GameplayValue::Bool(true)));
    }

    #[test]
    fn an_unavailable_page_does_not_block_a_sibling_behavior() {
        use crate::fileloader::uid::ResourceKind;
        use crate::scene::components::{Behaviors, Binding, UiDocument};
        struct Ready;
        impl GameplayHost for Ready {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                ctx.instance.set("started", V::Bool(true));
                Ok(())
            }
        }
        let page = AssetUid::deterministic("game", "pending");
        let ready = AssetUid::deterministic("game", "ready");
        let later = AssetUid::deterministic("game", "later");
        let mut scene = make_basic_scene("partial", None, None);
        scene.entities[0].put(UiDocument { asset: page });
        for (row, behavior) in scene.entities.iter_mut().zip([later, ready]) {
            row.put(Behaviors {
                bindings: vec![Binding {
                    behavior,
                    key: 1,
                    enabled: true,
                    overrides: Default::default(),
                }],
            });
        }
        let mut app = Application::default();
        app.assets.upsert_behavior(
            ready,
            Arc::new(BehaviorAsset::from_rust("ready", "").unwrap()),
        );
        app.start_play_session(
            PlayConfig {
                world_id: WORLD_PLAY,
                factory: Some(|_| Some(Box::new(Ready))),
                ..Default::default()
            },
            None,
            &scene,
            640,
            480,
        )
        .unwrap();
        app.game(0.016).unwrap();
        assert_eq!(
            app.play_session().unwrap().instance.get("started"),
            Some(&V::Bool(true))
        );
        assert_eq!(
            app.lifecycle
                .entry(page, ResourceKind::UiLayout)
                .unwrap()
                .ref_count,
            1
        );
        assert_eq!(
            app.lifecycle
                .entry(later, ResourceKind::Behavior)
                .unwrap()
                .ref_count,
            1
        );
        app.stop_play_session(None);
        assert_eq!(app.lifecycle.stats().active_leases, 0);
    }

    #[test]
    fn load_scene_switches_maps_bumps_world_instance_and_preserves_game_instance() {
        let mut app = Application::default();
        let title_behavior = AssetUid::deterministic("test", "/gameplay/title.rs");
        let arena_behavior = AssetUid::deterministic("test", "/gameplay/arena.rs");
        let title_uid = AssetUid::deterministic("test", "/assets/scenes/title.scene.toml");
        let arena_uid = AssetUid::deterministic("test", "/assets/scenes/arena.scene.toml");

        struct Level(bool);
        impl GameplayHost for Level {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                if self.0 {
                    ctx.instance.set("player_name", V::String("Nova".into()));
                    ctx.instance.set("score", V::Int(42));
                    ctx.load_scene("arena");
                } else {
                    let name = ctx.instance.get("player_name").unwrap().as_str().unwrap();
                    let score = ctx.instance.get("score").unwrap().as_int().unwrap();
                    ctx.instance
                        .set("arena_greeting", V::String(format!("{name}:{score}")));
                }
                Ok(())
            }
            fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                ctx.instance.set("title_stopped", V::Bool(self.0));
                Ok(())
            }
        }
        for (id, name) in [(title_behavior, "title"), (arena_behavior, "arena")] {
            app.assets
                .upsert_behavior(id, Arc::new(BehaviorAsset::from_rust(name, "").unwrap()));
        }
        let title_scene = make_basic_scene("Title", Some(title_behavior), None);
        let arena_scene = make_basic_scene("Arena", Some(arena_behavior), None);
        app.assets
            .upsert_scene(title_uid, Arc::new(title_scene.clone()));
        app.assets.upsert_scene(arena_uid, Arc::new(arena_scene));

        let cfg = PlayConfig {
            world_id: WorldId(1),
            scenes: BTreeMap::from([
                ("/assets/scenes/title".into(), title_uid),
                ("/assets/scenes/arena".into(), arena_uid),
            ]),
            ..Default::default()
        };
        let cfg = PlayConfig {
            factory: Some(|name| Some(Box::new(Level(name == "title")))),
            ..cfg
        };
        app.start_play_session(cfg, Some(title_uid), &title_scene, 640, 480)
            .unwrap();
        let old = &app.worlds[&WorldId(1)];
        let handle = old.entity_handle(old.source_id_to_entity[&1]).unwrap();
        let inst_before = app.worlds[&WorldId(1)].instance_id;

        // Frame 1: title on_start queues load_scene("arena"); Stage 4 switches immediately (resident).
        let f1 = app.frame(0.016).unwrap();
        let inst_after = app.worlds[&WorldId(1)].instance_id;
        assert_ne!(inst_before, inst_after);
        assert_eq!(
            app.play_session().unwrap().active_scene_uid,
            Some(arena_uid)
        );
        assert_eq!(
            app.play_session().unwrap().instance.get("title_stopped"),
            Some(&GameplayValue::Bool(true))
        );

        // Frame 2: arena behavior executes on_start and reads preserved GameInstance state.
        let f2 = app.frame(0.016).unwrap();
        assert_eq!(f1.pbr_passes.len(), 1);
        assert_eq!(f2.pbr_passes.len(), 1);
        assert_eq!(
            app.play_session().unwrap().instance.get("arena_greeting"),
            Some(&GameplayValue::String("Nova:42".into()))
        );
        let new = &app.worlds[&WorldId(1)];
        assert!(new.resolve_entity(handle).is_none());
        assert!(
            new.ecs
                .get::<Visibility>(new.source_id_to_entity[&1])
                .unwrap()
                .0
        );
    }

    #[test]
    fn baked_lighting_blend_is_world_local_and_resets_on_play() {
        struct Blend;
        impl GameplayHost for Blend {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                assert_eq!(ctx.world.global_params.baked_lighting_blend, 0.);
                ctx.set_global_param(7, [1., 2., 3., 4.]);
                for (input, expected) in [
                    (1.5, 1.), (0.5, 0.5), (-1., 0.), (f32::NAN, 0.),
                    (f32::INFINITY, 0.), (f32::NEG_INFINITY, 0.), (0.75, 0.75),
                ] {
                    ctx.set_baked_lighting_blend(input);
                    assert_eq!(ctx.world.global_params.baked_lighting_blend, expected);
                }
                assert_eq!(ctx.world.global_params.custom[7], [1., 2., 3., 4.]);
                Ok(())
            }
        }
        let mut app = Application::default();
        let uid = AssetUid::deterministic("test", "lighting_blend");
        let scene = make_basic_scene("Blend", Some(uid), None);
        app.assets.upsert_behavior(uid, Arc::new(BehaviorAsset::from_rust("blend", "").unwrap()));
        app.load_scene_asset(&scene, 640, 480).unwrap();
        for _ in 0..2 {
            let play = PlayConfig {
                world_id: WORLD_PLAY,
                factory: Some(|_| Some(Box::new(Blend))),
                ..Default::default()
            };
            app.start_play_session(play, None, &scene, 640, 480).unwrap();
            app.frame(0.016).unwrap();
            assert_eq!(app.worlds[&WORLD_PLAY].global_params.baked_lighting_blend, 0.75);
            assert_eq!(app.worlds[&WorldId(1)].global_params.baked_lighting_blend, 0.);
            app.stop_play_session(Some(WorldId(1)));
            assert!(!app.worlds.contains_key(&WORLD_PLAY));
        }
    }

    #[test]
    fn volume_gameplay_module_switch_revokes_callbacks_even_for_a_captured_config() {
        struct Writer;
        impl GameplayHost for Writer {
            fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _: f32) -> Result<()> {
                ctx.world.global_params.wind[3] += 1.;
                Ok(())
            }
            fn on_stop(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                ctx.world.global_params.wind[3] += 10.;
                Ok(())
            }
        }
        let mut app = Application::default();
        let uid = AssetUid::deterministic("volume", "module");
        let scene = make_basic_scene("module", Some(uid), None);
        app.assets.upsert_behavior(uid, Arc::new(BehaviorAsset::from_rust("writer", "").unwrap()));
        bridge::set_factory(Some(|_| Some(Box::new(Writer))));
        let old = PlayConfig::default();
        app.start_play_session(old.clone(), None, &scene, 320, 200).unwrap();
        let wind = |app: &Application| app.worlds[&WorldId(1)].global_params.wind[3];
        let initial = wind(&app);
        app.simulate(0.).unwrap();
        assert_eq!(wind(&app), initial + 1.);
        bridge::set_factory(None);
        app.simulate(0.).unwrap();
        app.stop_play_session(None);
        assert_eq!(wind(&app), initial + 1.);
        app.start_play_session(old, None, &scene, 320, 200).unwrap();
        app.simulate(0.).unwrap();
        assert_eq!(wind(&app), initial);
    }

    #[test]
    fn missing_or_failing_behavior_faults_only_play() {
        struct Failing;
        impl GameplayHost for Failing {
            fn on_start(&mut self, _: &mut GameplayContext<'_>) -> Result<()> {
                Err(crate::foundation::Error("start failed".into()))
            }
        }
        let uid = AssetUid::deterministic("test", "error");
        let scene = make_basic_scene("Error", Some(uid), None);
        let mut app = Application::default();
        app.assets.upsert_behavior(
            uid,
            Arc::new(BehaviorAsset::from_rust("error", "").unwrap()),
        );
        app.load_scene_asset(&scene, 640, 480).unwrap();
        let initial = app.worlds[&WorldId(1)].instance_id;
        for (registered, expected) in [(false, "not registered"), (true, "start failed")] {
            let cfg = PlayConfig {
                world_id: WORLD_PLAY,
                factory: registered.then_some(
                    (|_| Some(Box::new(Failing) as Box<dyn GameplayHost>)) as GameplayFactory,
                ),
                ..Default::default()
            };
            app.start_play_session(cfg, None, &scene, 640, 480).unwrap();
            app.frame(0.016).unwrap();
            assert!(
                app.play_session()
                    .unwrap()
                    .fault_message()
                    .unwrap()
                    .contains(expected)
            );
            app.stop_play_session(Some(WorldId(1)));
            assert_eq!(app.worlds[&WorldId(1)].instance_id, initial);
        }
    }

    #[test]
    fn rust_gameplay_host_trait_extensibility() {
        struct CountingHost(Arc<AtomicUsize>);
        impl GameplayHost for CountingHost {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> crate::foundation::Result<()> {
                self.0.fetch_add(1, Ordering::SeqCst);
                ctx.instance.set("rust_mode", GameplayValue::Bool(true));
                Ok(())
            }
            fn on_ui_event(
                &mut self,
                _ctx: &mut GameplayContext<'_>,
                _event: &crate::ui::UiEvent,
            ) -> crate::foundation::Result<()> {
                Ok(())
            }
            fn on_update(
                &mut self,
                _ctx: &mut GameplayContext<'_>,
                _dt: f32,
            ) -> crate::foundation::Result<()> {
                self.0.fetch_add(10, Ordering::SeqCst);
                Ok(())
            }
            fn on_stop(&mut self, _ctx: &mut GameplayContext<'_>) -> crate::foundation::Result<()> {
                self.0.fetch_add(100, Ordering::SeqCst);
                Ok(())
            }
        }

        let counter = Arc::new(AtomicUsize::new(0));
        let mut app = Application::default();
        let sc = make_basic_scene("RustMode", None, None);
        app.start_play_session(PlayConfig::default(), None, &sc, 640, 480)
            .unwrap();
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(CountingHost(counter.clone())));

        app.frame(0.016).unwrap();
        assert_eq!(counter.load(Ordering::SeqCst), 11);
        assert_eq!(
            app.play_session().unwrap().instance.get("rust_mode"),
            Some(&GameplayValue::Bool(true))
        );
        app.stop_play_session(None);
        assert_eq!(counter.load(Ordering::SeqCst), 111);
    }

    #[test]
    fn layout_preview_extracts_without_starting_behaviors() {
        use crate::scene::components::{Behaviors, Binding};
        let mut app = Application::default();
        let uid = AssetUid::deterministic("preview", "widgets");
        let mut ui = make_widget_ui();
        ui.nodes[0].put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: uid,
                enabled: true,
                overrides: Default::default(),
            }],
        });
        let preview = WorldId(5);
        app.load_world_in_slot(preview, &SceneAsset::default(), 900, 700)
            .unwrap();
        app.set_active_world(preview).unwrap();
        crate::ui::mount_ui_layout(&mut app.worlds.get_mut(&preview).unwrap().ecs, uid, &ui)
            .unwrap();
        app.game(0.01).unwrap();
        let passes = app.take_ui_passes();
        assert_eq!(passes.len(), 1);
        assert!(!passes[0].draw_list.is_empty());
        assert!(app.play_session().is_none());
        assert!(
            app.worlds[&preview]
                .ecs
                .get_resource::<crate::ui::UiEventQueue>()
                .is_none_or(|q| q.events.is_empty())
        );
    }

    #[test]
    fn repeated_behaviors_and_layouts_keep_local_state() {
        use crate::scene::components::{Behaviors, Binding, UiDocument};
        use crate::ui::{UiEvent, UiId};
        let mut app = Application::default();
        let uid = AssetUid::deterministic("test", "repeat");
        let ui = AssetUid::deterministic("test", "widgets");
        app.assets.upsert_ui_layout(ui, Arc::new(make_widget_ui()));
        struct Repeat(u32);
        impl GameplayHost for Repeat {
            fn on_start(&mut self, c: &mut GameplayContext<'_>) -> Result<()> {
                c.log(format!(
                    "start {}",
                    c.properties["instance"].as_str().unwrap()
                ));
                Ok(())
            }
            fn on_update(&mut self, c: &mut GameplayContext<'_>, _: f32) -> Result<()> {
                self.0 += 1;
                c.log(format!(
                    "{}={}",
                    c.properties["instance"].as_str().unwrap(),
                    self.0
                ));
                Ok(())
            }
            fn on_ui_event(&mut self, c: &mut GameplayContext<'_>, ev: &UiEvent) -> Result<()> {
                if matches!(ev,UiEvent::Click{id,..} if id=="start_btn") {
                    c.log(format!(
                        "clicked {}",
                        c.properties["instance"].as_str().unwrap()
                    ));
                }
                Ok(())
            }
            fn on_stop(&mut self, c: &mut GameplayContext<'_>) -> Result<()> {
                c.log(format!(
                    "stop {}",
                    c.properties["instance"].as_str().unwrap()
                ));
                Ok(())
            }
        }
        app.assets.upsert_behavior(
            uid,
            Arc::new(
                BehaviorAsset::from_rust("repeat", "// @property instance string = \"default\"")
                    .unwrap(),
            ),
        );
        let mut scene = make_basic_scene("Repeat", None, None);
        for (i, row) in scene.entities.iter_mut().enumerate() {
            row.put(UiDocument { asset: ui });
            row.put(Behaviors {
                bindings: (1..=if i == 0 { 2 } else { 1 })
                    .map(|key| Binding {
                        key,
                        behavior: uid,
                        enabled: true,
                        overrides: BTreeMap::from([(
                            "instance".into(),
                            serde_json::json!(format!("{i}-{key}")),
                        )]),
                    })
                    .collect(),
            });
        }
        app.start_play_session(
            PlayConfig {
                factory: Some(|_| Some(Box::new(Repeat(0)))),
                ..Default::default()
            },
            None,
            &scene,
            800,
            600,
        )
        .unwrap();
        app.game(0.01).unwrap();
        let mut session = app.play_session_mut().unwrap().drain_logs();
        for name in ["0-1", "0-2", "1-1"] {
            assert!(session.contains(&format!("{name}=1")), "{session:?}");
        }
        let w = app.worlds.get_mut(&WorldId(1)).unwrap();
        let mut buttons = w
            .ecs
            .query::<(crate::ecs::Entity, &UiId)>()
            .iter(&w.ecs)
            .filter(|(_, id)| id.0 == "start_btn")
            .map(|(e, _)| e)
            .collect::<Vec<_>>();
        assert_eq!(buttons.len(), 2);
        let target = buttons.pop().unwrap();
        let first = w.source_id_to_entity[&1];
        w.ecs.get_mut::<Behaviors>(first).unwrap().bindings[1].enabled = false;
        app.game(0.01).unwrap();
        session = app.play_session_mut().unwrap().drain_logs();
        assert_eq!(session.iter().filter(|x| *x == "stop 0-2").count(), 1);
        assert!(!session.contains(&"0-2=2".into()));
        assert!(session.contains(&"1-1=2".into()));
        let mut play = app.play_session.take().unwrap();
        let w = app.worlds.get_mut(&WorldId(1)).unwrap();
        play.step_gameplay(
            w,
            &app.assets,
            &mut app.lifecycle,
            &[UiEvent::Click {
                id: "start_btn".into(),
                entity: target,
            }],
            0.,
        );
        assert_eq!(
            play.drain_logs()
                .iter()
                .filter(|l| l.starts_with("clicked"))
                .count(),
            1
        );
        w.ecs.entity_mut(first).remove::<UiDocument>();
        play.reconcile_ui(w, &app.assets, &mut app.lifecycle);
        assert_eq!(
            w.ecs
                .query::<&UiId>()
                .iter(&w.ecs)
                .filter(|id| id.0 == "start_btn")
                .count(),
            1
        );
    }

    #[test]
    fn window_commands_roundtrip_and_pie_isolation() {
        use crate::window::{PresentMode, WindowCommand, WindowMode};

        struct WindowDriver;
        impl GameplayHost for WindowDriver {
            fn on_start(&mut self, ctx: &mut GameplayContext<'_>) -> Result<()> {
                assert_eq!(ctx.window().physical_size, [1280, 720]);
                ctx.set_window_mode(WindowMode::BorderlessFullscreen);
                ctx.set_window_size(1600, 900);
                ctx.set_window_title("Should Filter In PIE");
                ctx.set_present_mode(PresentMode::Mailbox);
                ctx.set_frame_rate_limit(120, 20);
                ctx.set_cursor_visible(false);
                ctx.set_cursor_locked(true);
                Ok(())
            }
            fn on_update(&mut self, ctx: &mut GameplayContext<'_>, _dt: f32) -> Result<()> {
                ctx.request_exit();
                Ok(())
            }
        }

        // 1. Standalone mode forwards all commands.
        let mut app = Application::default();
        let scene = make_basic_scene("WinTest", None, None);
        app.start_play_session(PlayConfig::default(), None, &scene, 1280, 720)
            .unwrap();
        app.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(WindowDriver));
        app.game(0.016).unwrap();
        let cmds = app.take_window_commands();
        assert_eq!(cmds.len(), 8);
        assert!(app.play_session().unwrap().stop_requested());

        // 2. PIE mode filters window chrome/mode/present-mode commands, allows cursor & exit,
        // and stop_play_session automatically unlocks & restores cursor visibility.
        let mut pie = Application::default();
        pie.set_pie_embedded(true);
        pie.start_play_session(
            PlayConfig {
                world_id: WORLD_PLAY,
                ..Default::default()
            },
            None,
            &scene,
            1280,
            720,
        )
        .unwrap();
        pie.play_session_mut()
            .unwrap()
            .set_rust_host(Box::new(WindowDriver));
        pie.game(0.016).unwrap();
        let pie_cmds = pie.take_window_commands();
        assert_eq!(
            pie_cmds,
            vec![
                WindowCommand::SetCursorVisible { visible: false },
                WindowCommand::SetCursorLocked { locked: true },
                WindowCommand::RequestExit,
            ]
        );
        assert!(pie.play_session().unwrap().stop_requested());
        assert!(pie.window_state().cursor_locked);
        assert!(!pie.window_state().cursor_visible);

        pie.stop_play_session(None);
        assert!(!pie.window_state().cursor_locked);
        assert!(pie.window_state().cursor_visible);
        assert_eq!(
            pie.take_window_commands(),
            vec![
                WindowCommand::SetCursorLocked { locked: false },
                WindowCommand::SetCursorVisible { visible: true },
            ]
        );
    }

    #[test]
    fn ui_event_ancestor_bubbling_and_stop_propagation() {
        use std::sync::Mutex;
        static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        static STOP_AT_CHILD: AtomicUsize = AtomicUsize::new(0);

        struct NodeBehavior(&'static str);
        impl GameplayHost for NodeBehavior {
            fn on_ui_event(&mut self, ctx: &mut GameplayContext<'_>, ev: &UiEvent) -> Result<()> {
                if let UiEvent::Click { id, .. } = ev {
                    LOG.lock().unwrap().push(format!("{}:{id}", self.0));
                    if self.0 == "child" && STOP_AT_CHILD.load(Ordering::SeqCst) == 1 {
                        ctx.stop_propagation();
                    }
                }
                Ok(())
            }
        }

        let child_bhv = AssetUid::deterministic("test", "/gameplay/bubble_child");
        let parent_bhv = AssetUid::deterministic("test", "/gameplay/bubble_parent");
        let page_uid = AssetUid::deterministic("test", "/assets/ui/bubble");

        let mut root = UiNodeDef {
            id: "root".into(),
            ..Default::default()
        };
        root.style.width = UiVal::Percent(100.0);
        root.style.height = UiVal::Percent(100.0);
        let mut parent = UiNodeDef {
            id: "parent_box".into(),
            parent: Some("root".into()),
            ..Default::default()
        };
        parent.style.width = UiVal::Px(200.0);
        parent.style.height = UiVal::Px(80.0);
        let mut btn = UiNodeDef {
            id: "child_btn".into(),
            parent: Some("parent_box".into()),
            widget: Some(UiWidgetDef::Button {
                disabled: false,
                hover_color: None,
                pressed_color: None,
                disabled_color: None,
            }),
            ..Default::default()
        };
        btn.style.width = UiVal::Px(120.0);
        btn.style.height = UiVal::Px(40.0);

        let mut records = UiLayoutAsset::records(vec![root, parent, btn]);
        use crate::scene::components::{Behaviors, Binding};
        records[1].put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: parent_bhv,
                enabled: true,
                overrides: Default::default(),
            }],
        });
        records[2].put(Behaviors {
            bindings: vec![Binding {
                key: 1,
                behavior: child_bhv,
                enabled: true,
                overrides: Default::default(),
            }],
        });
        let layout = UiLayoutAsset {
            name: "Bubble".into(),
            default_font: None,
            nodes: records,
        };

        let mut app = Application::default();
        app.assets.upsert_behavior(
            child_bhv,
            Arc::new(BehaviorAsset::from_rust("/gameplay/bubble_child", "").unwrap()),
        );
        app.assets.upsert_behavior(
            parent_bhv,
            Arc::new(BehaviorAsset::from_rust("/gameplay/bubble_parent", "").unwrap()),
        );
        app.assets.upsert_ui_layout(page_uid, Arc::new(layout));
        let scene = make_basic_scene("BubbleScene", None, Some(page_uid));
        let cfg = PlayConfig {
            factory: Some(|name| match name {
                "/gameplay/bubble_child" => Some(Box::new(NodeBehavior("child"))),
                "/gameplay/bubble_parent" => Some(Box::new(NodeBehavior("parent"))),
                _ => None,
            }),
            ..Default::default()
        };
        app.start_play_session(cfg, None, &scene, 800, 600).unwrap();
        app.game(0.016).unwrap();

        // Without stop_propagation: child receives Click first, then bubbles to parent.
        LOG.lock().unwrap().clear();
        STOP_AT_CHILD.store(0, Ordering::SeqCst);
        app.push_input_event(InputEvent::PointerDown {
            button: MouseButton::Left,
            x: 50.0,
            y: 20.0,
        });
        app.game(0.016).unwrap();
        app.push_input_event(InputEvent::PointerUp {
            button: MouseButton::Left,
            x: 50.0,
            y: 20.0,
        });
        app.game(0.016).unwrap();
        assert_eq!(
            *LOG.lock().unwrap(),
            vec!["child:child_btn".to_string(), "parent:child_btn".to_string()]
        );

        // With stop_propagation: parent MUST NOT receive Click.
        LOG.lock().unwrap().clear();
        STOP_AT_CHILD.store(1, Ordering::SeqCst);
        app.push_input_event(InputEvent::PointerDown {
            button: MouseButton::Left,
            x: 50.0,
            y: 20.0,
        });
        app.game(0.016).unwrap();
        app.push_input_event(InputEvent::PointerUp {
            button: MouseButton::Left,
            x: 50.0,
            y: 20.0,
        });
        app.game(0.016).unwrap();
        assert_eq!(*LOG.lock().unwrap(), vec!["child:child_btn".to_string()]);
    }
}
