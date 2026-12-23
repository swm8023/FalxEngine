//! Entity gameplay instances powered by sandboxed Rhai scripting
//! and an extensible Rust `GameplayHost` trait.

#[macro_use]
#[allow(dead_code)]
#[path = "../../gameplay/abi.rs"]
mod abi;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use abi::ABI;
mod api;
pub mod bridge;
pub mod components;
pub mod properties;
pub mod rhai_host;
pub mod session;

pub use components::{GameplayProps, GameplayTags, GameplayValue};
pub use rhai_host::{DEFAULT_MAX_OPERATIONS_PER_FRAME, RhaiGameplayHost};
pub use session::{
    DeferredGameplayCmd, GameInstance, GameplayContext, GameplayHost, PlayConfig, PlaySession,
    PlayStatus, WORLD_PLAY,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::Application;
    use crate::fileloader::cooked::{
        AnimationClipAsset, AnimatorData, LightData, LightKind, RenderBundle, SceneAsset,
        ScriptAsset, TrackProperty, TransformTrack, UiLayoutAsset, UiNodeDef, UiTextAlign,
        UiTextDef, UiVal, UiWidgetDef,
    };
    use crate::fileloader::uid::AssetUid;
    use crate::foundation::{Transform, WorldId};
    use crate::input::{InputEvent, KeyCode, MouseButton};
    use crate::scene::{Camera, Light, LocalTransform, TransformAnimator, Visibility};
    use crate::ui::{
        UiCheckbox, UiDropdown, UiIdIndex, UiModal, UiProgressBar, UiRadioGroup, UiScrollPosition,
        UiSlider, UiText, UiTextInput, UiToggle,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn make_basic_scene(
        name: &str,
        script_uid: Option<AssetUid>,
        layout_uid: Option<AssetUid>,
    ) -> SceneAsset {
        let mut scene = SceneAsset {
            name: name.into(),
            entities: vec![
                RenderBundle {
                    id: 1,
                    parent: None,
                    name: "Hero".into(),
                    transform: Transform::default(),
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
                    transform: Transform::default(),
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
        use crate::ecs::fields::*;
        if let Some(asset) = layout_uid {
            scene.entities[0].put(UiDocument { asset });
        }
        if let Some(script) = script_uid {
            scene.entities[0].put(Scripts {
                bindings: vec![Binding {
                    script,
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
    fn rhai_tracks_both_contacts_and_positions_ui_in_logical_pixels() {
        let mut app = Application::default();
        let script_uid = AssetUid::deterministic("test", "/scripts/touch.rhai");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/touch.ui.toml");
        let mut layout = make_widget_ui();
        let mut style = layout.nodes[1]
            .require::<crate::ecs::fields::Layout>()
            .unwrap();
        style.value.position_type = crate::fileloader::cooked::UiPositionType::Absolute;
        layout.nodes[1].put(style);
        app.assets.upsert_ui_layout(ui_uid, Arc::new(layout));
        app.assets.upsert_script(script_uid, Arc::new(ScriptAsset {
            name: "touch".into(),
            source: r#"
                fn on_update(ctx, dt) {
                    let touches = ctx.input.touches();
                    let rect = ctx.ui.get_rect("root");
                    if touches.len() == 2 {
                        let a = touches[0];
                        let b = touches[1];
                        if ctx.input.touch_enabled() && a.id == 9 && b.id == 3 {
                            ctx.ui.set_offset("start_btn", a.pos[0] - a.start[0], rect[3] - b.pos[1]);
                        }
                    }
                    ctx.game.set_state("contacts", touches.len());
                }
            "#.into(),
        }));
        let scene = make_basic_scene("Touch", Some(script_uid), Some(ui_uid));
        app.set_dpi_scale(2.0);
        app.start_play_session(PlayConfig::default(), None, &scene, 1600, 1200)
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
        assert_eq!(
            ecs.resource::<crate::input::InputState>().pointer_pos,
            [70.0, 440.0]
        );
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
    fn rhai_gamemode_controls_3d_world_all_ui_widgets_and_lifecycle() {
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
            }),
        );

        let script_uid = AssetUid::deterministic("test", "/scripts/main_mode.rhai");
        let ui_uid = AssetUid::deterministic("test", "/assets/ui/widgets.ui.toml");
        let scene_uid = AssetUid::deterministic("test", "/assets/scenes/main.scene.toml");

        let source = r#"
            let clicks = 0;

            fn on_start(ctx) {
                let hero = ctx.world.find_entity("Hero");
                ctx.world.set_position(hero, 1.5, 2.5, 3.5);
                ctx.world.set_rotation(hero, 0.0, 1.0, 0.0);
                ctx.world.set_scale(hero, 2.0, 2.0, 2.0);
                ctx.world.set_visible(hero, false);
                ctx.world.add_tag(hero, "player");
                ctx.world.set_prop(hero, "hp", 95);
                ctx.world.set_animator_playing(hero, false);

                let sun = ctx.world.find_entity("Sun");
                ctx.world.set_light_intensity(sun, 7.5);
                ctx.world.set_camera([0.0, 5.0, 10.0], [0.0, 0.0, 0.0], 0.9);

                let tmp = ctx.world.spawn_empty("TempMarker");
                ctx.world.add_tag(tmp, "temp");
                ctx.world.despawn(tmp);

                ctx.ui.set_text("start_btn", "Ready");
                ctx.ui.set_progress("hp_bar", 0.75);
                ctx.ui.set_slider("vol_slider", 63.0);
                ctx.ui.set_checked("mute_cb", true);
                ctx.ui.set_checked("vsync_tg", false);
                ctx.ui.set_radio("diff_group", "hard");
                ctx.ui.set_scroll("log_scroll", 0.0, 12.0);
                ctx.ui.set_input_text("name_input", "Alice");
                ctx.ui.set_dropdown_options("quality_dd", ["Low", "Med", "Ultra"]);
                ctx.ui.set_dropdown_index("quality_dd", 2);
                ctx.ui.set_modal_open("pause_modal", false);
                ctx.game.set_state("started", true);
                ctx.log("started_ok");
            }

            fn on_ui_event(ctx, ev) {
                if ev.kind == "click" && ev.id == "start_btn" {
                    clicks += 1;
                    ctx.ui.set_text("start_btn", "Clicked:" + clicks.to_string());
                    ctx.game.set_state("ui_captured", ctx.input.ui_captured_pointer());
                }
            }

            fn on_update(ctx, dt) {
                let hero = ctx.world.find_entity("Hero");
                if ctx.input.key_down("KeyD") && !ctx.input.ui_captured_keyboard() {
                    let pos = ctx.world.get_position(hero);
                    ctx.world.set_position(hero, pos[0] + dt * 10.0, pos[1], pos[2]);
                }
                let tagged = ctx.world.find_by_tag("player");
                ctx.game.set_state("tagged_count", tagged.len());
                ctx.game.set_state("hero_hp", ctx.world.get_prop(hero, "hp"));
            }

            fn on_stop(ctx) {
                ctx.game.set_state("stopped", true);
            }
        "#;

        app.assets.upsert_script(
            script_uid,
            Arc::new(ScriptAsset {
                name: "main_mode".into(),
                source: source.into(),
            }),
        );
        app.assets
            .upsert_ui_layout(ui_uid, Arc::new(make_widget_ui()));

        let mut scene = make_basic_scene("Main", Some(script_uid), Some(ui_uid));
        scene.entities[0].put(AnimatorData {
            clip: clip_uid,
            speed: 1.0,
            playing: true,
            looping: true,
        });
        app.assets.upsert_scene(scene_uid, Arc::new(scene.clone()));

        let cfg = PlayConfig {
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
        let hero_tf = world.ecs.get::<LocalTransform>(hero).unwrap().0;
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
            .get::<LocalTransform>(hero)
            .unwrap()
            .0
            .translation[0];
        let paused_frame = app.frame(0.5).unwrap();
        assert_eq!(paused_frame.ui_passes.len(), 1);
        let after_x = app.worlds[&WorldId(1)]
            .ecs
            .get::<LocalTransform>(hero)
            .unwrap()
            .0
            .translation[0];
        assert!((after_x - before_x).abs() < 1e-6);

        let stopped_flag = {
            let mut s = app.play_session.take().unwrap();
            let w = app.worlds.get_mut(&WorldId(1)).unwrap();
            s.stop_host(w, &app.assets);
            s.instance.get("stopped").cloned()
        };
        assert_eq!(stopped_flag, Some(GameplayValue::Bool(true)));
    }

    #[test]
    fn load_scene_switches_maps_bumps_world_instance_and_preserves_game_instance() {
        let mut app = Application::default();
        let title_script = AssetUid::deterministic("test", "/scripts/title.rhai");
        let arena_script = AssetUid::deterministic("test", "/scripts/arena.rhai");
        let title_uid = AssetUid::deterministic("test", "/assets/scenes/title.scene.toml");
        let arena_uid = AssetUid::deterministic("test", "/assets/scenes/arena.scene.toml");

        app.assets.upsert_script(
            title_script,
            Arc::new(ScriptAsset {
                name: "title".into(),
                source: r#"
                    fn on_start(ctx) {
                        ctx.game.set_state("player_name", "Nova");
                        ctx.game.set_state("score", 42);
                        ctx.game.set_state("title_hero", ctx.world.find_entity("Hero"));
                        ctx.game.load_scene("arena");
                    }
                    fn on_stop(ctx) {
                        ctx.game.set_state("title_stopped", true);
                    }
                "#
                .into(),
            }),
        );
        app.assets.upsert_script(
            arena_script,
            Arc::new(ScriptAsset {
                name: "arena".into(),
                source: r#"
                    fn on_start(ctx) {
                        let name = ctx.game.get_state("player_name");
                        let score = ctx.game.get_state("score");
                        ctx.game.set_state("arena_greeting", name + ":" + score.to_string());
                        let old = ctx.game.get_state("title_hero");
                        let hero = ctx.world.find_entity("Hero");
                        ctx.game.set_state("fresh_handle", old != hero && hero > 0);
                        ctx.world.set_visible(old, false);
                        ctx.game.set_state("hero_visible", ctx.world.get_visible(hero));
                        ctx.game.set_state("removed_old", ctx.world.despawn(old));
                    }
                "#
                .into(),
            }),
        );

        let title_scene = make_basic_scene("Title", Some(title_script), None);
        let arena_scene = make_basic_scene("Arena", Some(arena_script), None);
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
        app.start_play_session(cfg, Some(title_uid), &title_scene, 640, 480)
            .unwrap();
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

        // Frame 2: arena script executes on_start and reads preserved GameInstance state.
        let f2 = app.frame(0.016).unwrap();
        assert_eq!(f1.pbr_passes.len(), 1);
        assert_eq!(f2.pbr_passes.len(), 1);
        assert_eq!(
            app.play_session().unwrap().instance.get("arena_greeting"),
            Some(&GameplayValue::String("Nova:42".into()))
        );
        let instance = &app.play_session().unwrap().instance;
        assert_eq!(
            instance.get("fresh_handle"),
            Some(&GameplayValue::Bool(true))
        );
        assert_eq!(
            instance.get("hero_visible"),
            Some(&GameplayValue::Bool(true))
        );
        assert_eq!(
            instance.get("removed_old"),
            Some(&GameplayValue::Bool(false))
        );
    }

    #[test]
    fn sandbox_contains_syntax_runtime_and_infinite_loop_errors_and_keeps_edit_world_passive() {
        // 1. Edit world stays passive even when SceneAsset has gameplay scripts configured.
        let mut edit_app = Application::default();
        let bad_script = AssetUid::deterministic("test", "/scripts/bad.rhai");
        edit_app.assets.upsert_script(
            bad_script,
            Arc::new(ScriptAsset {
                name: "bad".into(),
                source: "fn on_start(ctx) { throw \"should_not_run\"; }".into(),
            }),
        );
        let edit_scene = make_basic_scene("EditScene", Some(bad_script), None);
        edit_app.load_scene_asset(&edit_scene, 640, 480).unwrap();
        let edit_frame = edit_app.frame(0.016).unwrap();
        assert!(edit_frame.ui_passes.is_empty());

        // 2. Syntax error -> Faulted, no panic.
        let cases = [
            ("syntax_err", "fn on_start(ctx) { let x = ; }"),
            ("runtime_err", "fn on_start(ctx) { throw \"boom\"; }"),
            ("infinite_loop", "fn on_update(ctx, dt) { loop {} }"),
        ];
        for (name, src) in cases {
            let mut app = Application::default();
            let suid = AssetUid::deterministic("test", &format!("/scripts/{name}.rhai"));
            app.assets.upsert_script(
                suid,
                Arc::new(ScriptAsset {
                    name: name.into(),
                    source: src.into(),
                }),
            );
            let sc = make_basic_scene(name, Some(suid), None);
            let cfg = PlayConfig {
                world_id: WORLD_PLAY,
                max_operations_per_frame: 5_000,
                ..Default::default()
            };
            app.start_play_session(cfg, None, &sc, 640, 480).unwrap();
            app.frame(0.016).unwrap();
            let session = app.play_session().unwrap();
            assert!(
                matches!(session.status, PlayStatus::Faulted(_)),
                "case {name} expected Faulted, got {:?}",
                session.status
            );
            assert!(
                !session.errors.is_empty(),
                "case {name} expected logged error"
            );
            // Subsequent frames remain safe and do not panic.
            app.frame(0.016).unwrap();
            app.stop_play_session(None);
            assert!(!app.worlds.contains_key(&WORLD_PLAY));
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
    fn layout_preview_extracts_without_starting_scripts() {
        use crate::ecs::fields::{Binding, Scripts};
        let mut app = Application::default();
        let uid = AssetUid::deterministic("preview", "widgets");
        let mut ui = make_widget_ui();
        ui.nodes[0].put(Scripts {
            bindings: vec![Binding {
                key: 1,
                script: uid,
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
    fn repeated_scripts_and_layouts_keep_local_state() {
        use crate::ecs::fields::{Binding, Scripts, UiDocument};
        use crate::ui::{UiEvent, UiId};
        let mut app = Application::default();
        let uid = AssetUid::deterministic("test", "repeat");
        let ui = AssetUid::deterministic("test", "widgets");
        app.assets.upsert_ui_layout(ui, Arc::new(make_widget_ui()));
        app.assets.upsert_script(
            uid,
            Arc::new(ScriptAsset {
                name: "repeat".into(),
                source: r#"
// @property instance string = "default"
let n=0;
fn on_start(ctx){ctx.log("start "+ctx.properties.instance);}
fn on_update(ctx,dt){n+=1;ctx.log(ctx.properties.instance+"="+n);}
fn on_ui_event(ctx,ev){if ev.id=="start_btn"{ctx.log("clicked "+ctx.properties.instance);}}
fn on_stop(ctx){ctx.log("stop "+ctx.properties.instance);}
"#
                .into(),
            }),
        );
        let mut scene = make_basic_scene("Repeat", None, None);
        for (i, row) in scene.entities.iter_mut().enumerate() {
            row.put(UiDocument { asset: ui });
            row.put(Scripts {
                bindings: (1..=if i == 0 { 2 } else { 1 })
                    .map(|key| Binding {
                        key,
                        script: uid,
                        enabled: true,
                        overrides: BTreeMap::from([(
                            "instance".into(),
                            serde_json::json!(format!("{i}-{key}")),
                        )]),
                    })
                    .collect(),
            });
        }
        app.start_play_session(PlayConfig::default(), None, &scene, 800, 600)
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
        w.ecs.get_mut::<Scripts>(first).unwrap().bindings[1].enabled = false;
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
        play.reconcile_ui(w, &app.assets);
        assert_eq!(
            w.ecs
                .query::<&UiId>()
                .iter(&w.ecs)
                .filter(|id| id.0 == "start_btn")
                .count(),
            1
        );
    }
}
