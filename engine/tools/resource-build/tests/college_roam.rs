//! Exercise the local behavior and HUD without requiring the imported art.
#![cfg(local_college_roam)]

#[path = "../../../../examples/college-office/gameplay/roam.rs"]
mod roam;
use falx_build::{
    meta::AssetMeta,
    project::{SceneToml, UiLayoutToml},
};
use falx_runtime::{
    application::Application,
    fileloader::cooked::{BehaviorAsset, FontAsset},
    foundation::{CameraPose, WorldId},
    input::{InputEvent::*, KeyCode, MouseButton},
    ui::{UiComputedNode, UiIdIndex},
};
use std::sync::Arc;

fn start() -> Application {
    let mut app = Application::default();
    let ui = UiLayoutToml::parse(
        "roam.ui.toml",
        include_bytes!("../../../../examples/college-office/assets/ui/roam.ui.toml"),
    )
    .unwrap();
    let font = AssetMeta::parse(
        "tour_sc.ttf.meta",
        include_bytes!("../../../../examples/college-office/assets/ui/tour_sc.ttf.meta"),
    )
    .unwrap();
    assert_eq!(ui.default_font, Some(font.uid));
    app.assets.upsert_font(
        font.uid,
        Arc::new(FontAsset {
            name: "roam".into(),
            bytes: include_bytes!("../../../../examples/college-office/assets/ui/tour_sc.ttf")
                .to_vec(),
        }),
    );
    app.assets
        .upsert_ui_layout(ui.uid, Arc::new(ui.to_cooked().unwrap()));
    let mode = AssetMeta::parse(
        "roam.rs.meta",
        include_bytes!("../../../../examples/college-office/gameplay/roam.rs.meta"),
    )
    .unwrap();
    app.assets.upsert_behavior(
        mode.uid,
        Arc::new(
            BehaviorAsset::from_rust(
                "/gameplay/roam",
                include_str!("../../../../examples/college-office/gameplay/roam.rs"),
            )
            .unwrap(),
        ),
    );
    let scene = SceneToml::parse(
        "office.scene.toml",
        format!(
            r#"
        format = "falx.ecs"
        version = 2
        kind = "scene"
        next_id = 4
        uid = "e8784d57-17c9-5250-b7a8-fceb614b8e20"
        name = "Office"
        [[entities]]
        id = 1
        [entities.components]
        "falx.name"={{version=1,value="Camera"}}
        "falx.transform"={{version=1,translation=[-6.0,1.6,6.0]}}
        "falx.hierarchy"={{version=1,order=0}}
        "falx.camera"={{version=1,eye=[-6.0,1.6,6.0],look_at=[-6.0,1.6,2.0],fov_y=0.85}}
        [[entities]]
        id = 2
        [entities.components]
        "falx.name"={{version=1,value="Tour UI"}}
        "falx.transform"={{version=1}}
        "falx.hierarchy"={{version=1,order=1}}
        "falx.ui_document"={{version=1,asset="{}"}}
        [[entities]]
        id = 3
        [entities.components]
        "falx.name"={{version=1,value="Tour Controller"}}
        "falx.transform"={{version=1}}
        "falx.hierarchy"={{version=1,order=2}}
        [entities.components."falx.behaviors"]
        version=1
        [[entities.components."falx.behaviors".bindings]]
        key=1
        behavior="{}"
        [entities.components."falx.behaviors".bindings.overrides]
        camera={{entity=1,component="falx.camera"}}
        tour_ui={{entity=2,component="falx.ui_document"}}
    "#,
            ui.uid, mode.uid
        )
        .as_bytes(),
    )
    .unwrap()
    .to_cooked()
    .unwrap();
    app.set_dpi_scale(2.0);
    let config = falx_runtime::gameplay::PlayConfig {
        factory: Some(|name| {
            (name == "/gameplay/roam").then(|| {
                Box::new(roam::Behavior::default()) as Box<dyn falx_runtime::gameplay::GameplayHost>
            })
        }),
        ..Default::default()
    };
    app.start_play_session(config, None, &scene, 1600, 720)
        .unwrap();
    tick(&mut app);
    app
}

fn tick(app: &mut Application) -> CameraPose {
    app.game(0.04).unwrap();
    let session = app.play_session().unwrap();
    assert!(session.is_running(), "{:?}", session.fault_message());
    app.camera_pose().unwrap()
}

fn center(app: &Application, id: &str) -> [f32; 2] {
    let ecs = &app.worlds[&WorldId(1)].ecs;
    let node = ecs
        .get::<UiComputedNode>(ecs.resource::<UiIdIndex>().get(id).unwrap())
        .unwrap();
    assert!(node.visible, "{id}");
    [node.x + node.width * 0.5, node.y + node.height * 0.5]
}

#[test]
fn six_shortcuts_and_visibility_toggle_use_the_mounted_tour() {
    let mut app = start();
    let home = app.camera_pose().unwrap();
    for (key, expected_x) in [
        (KeyCode::Digit2, -4.784748),
        (KeyCode::Digit3, -6.630567),
        (KeyCode::Digit4, -7.365493),
        (KeyCode::Digit5, -9.675),
        (KeyCode::Digit6, -5.539404),
        (KeyCode::Digit1, home.eye[0]),
    ] {
        app.push_input_event(KeyDown { key });
        assert!((tick(&mut app).eye[0] - expected_x).abs() < 0.001);
        app.push_input_event(KeyUp { key });
        tick(&mut app);
    }
    for visible in [false, true] {
        app.push_input_event(KeyDown { key: KeyCode::H });
        tick(&mut app);
        app.push_input_event(KeyUp { key: KeyCode::H });
        assert_eq!(tick(&mut app).eye, home.eye);
        let ecs = &app.worlds[&WorldId(1)].ecs;
        let bar = ecs.resource::<UiIdIndex>().get("view_bar").unwrap();
        assert_eq!(ecs.get::<UiComputedNode>(bar).unwrap().visible, visible);
    }
}

#[test]
fn presets_and_mouse_look_continue_from_the_selected_view() {
    let mut app = start();
    let home = app.camera_pose().unwrap();
    let [x, y] = center(&app, "next");
    app.push_input_event(PointerDown {
        button: MouseButton::Left,
        x,
        y,
    });
    assert_eq!(tick(&mut app).eye, home.eye);
    app.push_input_event(PointerUp {
        button: MouseButton::Left,
        x,
        y,
    });
    let tea = tick(&mut app);
    assert!((tea.eye[0] + 4.784748).abs() < 0.001);
    assert!((tea.fov_y - 0.386423).abs() < 0.001);
    app.push_input_event(PointerDown {
        button: MouseButton::Right,
        x: 400.0,
        y: 200.0,
    });
    assert_eq!(tick(&mut app).look_at, tea.look_at);
    app.push_input_event(PointerMove { x: 470.0, y: 190.0 });
    let turned = tick(&mut app);
    assert_eq!(turned.eye, tea.eye);
    assert_ne!(turned.look_at, tea.look_at);
    app.push_input_event(KeyDown { key: KeyCode::W });
    let walked = tick(&mut app);
    assert!(walked.eye[0] < tea.eye[0] && walked.eye[2] > tea.eye[2]);
    assert_eq!(walked.fov_y, tea.fov_y);
    app.push_input_event(FocusLost);
    assert_eq!(tick(&mut app).eye, walked.eye);
    let [x, y] = center(&app, "home");
    app.push_input_event(TouchStart { id: 5, x, y });
    tick(&mut app);
    app.push_input_event(TouchEnd { id: 5, x, y });
    let reset = tick(&mut app);
    assert_eq!(reset.eye, home.eye);
    assert_eq!(reset.look_at, home.look_at);
    assert_eq!(reset.fov_y, home.fov_y);
}

#[test]
fn independent_sticks_follow_each_thumb_until_release_or_cancel() {
    let mut app = start();
    let home = app.camera_pose().unwrap();
    app.push_input_event(TouchStart {
        id: 8,
        x: 400.0,
        y: 150.0,
    });
    tick(&mut app);
    app.push_input_event(TouchEnd {
        id: 8,
        x: 400.0,
        y: 150.0,
    });
    tick(&mut app);
    let [lx, ly] = center(&app, "move_pad");
    let [rx, ry] = center(&app, "look_pad");
    assert!(lx < 200.0 && rx > 600.0 && ly > 180.0 && ry > 180.0);
    app.push_input_event(TouchStart {
        id: 9,
        x: lx,
        y: ly,
    });
    app.push_input_event(TouchStart {
        id: 2,
        x: rx,
        y: ry,
    });
    assert_eq!(tick(&mut app).eye, home.eye);
    app.push_input_event(TouchMove {
        id: 2,
        x: rx + 52.0,
        y: ry,
    });
    app.push_input_event(TouchMove {
        id: 9,
        x: lx,
        y: ly - 50.0,
    });
    let both = tick(&mut app);
    assert!(both.eye[2] < home.eye[2] && both.look_at[0] > both.eye[0]);
    assert!(center(&app, "move_knob")[1] < ly && center(&app, "look_knob")[0] > rx);
    app.push_input_event(TouchEnd {
        id: 9,
        x: lx,
        y: ly,
    });
    let look = tick(&mut app);
    assert_eq!(look.eye, both.eye);
    assert!(look.look_at[0] > both.look_at[0]);
    assert_eq!(center(&app, "move_knob"), [lx, ly]);
    app.push_input_event(TouchCancel { id: 2 });
    assert_eq!(tick(&mut app).look_at, look.look_at);
    assert_eq!(center(&app, "look_knob"), [rx, ry]);
}
