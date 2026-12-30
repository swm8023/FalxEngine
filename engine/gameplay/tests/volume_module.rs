//! Cargo builds the gameplay cdylib alongside this integration test. Load it
//! through the real remote player boundary, including the build ID check.
#![cfg(all(windows, feature = "module"))]

use falx_runtime::{
    application::Application,
    fileloader::{cooked::SceneAsset, release::digest},
    foundation::WorldId,
    gameplay::{PlayConfig, bridge},
};

#[test]
fn volume_dll_reselection_retires_the_previous_play_and_its_slots() {
    let path = std::env::current_exe()
        .unwrap()
        .with_file_name("falx_gameplay.dll");
    let hash = digest(&std::fs::read(&path).unwrap());
    // SAFETY: the cdylib is the sibling produced by this trusted test build.
    let factory = unsafe { bridge::load(&path, &hash) }.unwrap();
    let expected = falx_gameplay::volume_export().validate().unwrap();
    // EntryWorld hands off the factory to the application thread on native.
    let factory = std::thread::spawn(move || {
        bridge::set_factory(Some(factory));
        bridge::factory().unwrap()
    })
    .join()
    .unwrap();
    let mut app = Application::default();
    bridge::set_factory(Some(factory));
    let config = PlayConfig::default();
    app.start_play_session(config.clone(), None, &SceneAsset::default(), 320, 200)
        .unwrap();
    app.simulate(0.).unwrap();
    let world = &app.worlds[&WorldId(1)];
    let table = world.volumes().table().unwrap();
    for d in &expected.definitions {
        assert_eq!(table.definition(&d.key), Some(d));
    }
    bridge::set_factory(None);
    app.simulate(0.).unwrap();
    assert!(!app.play_session().unwrap().is_running());
    for d in &expected.definitions {
        assert!(
            app.worlds[&WorldId(1)]
                .volumes()
                .table()
                .unwrap()
                .definition(&d.key)
                .is_none()
        );
    }
    // SAFETY: same locally-built, cached module as above.
    bridge::set_factory(Some(unsafe { bridge::load(&path, &hash) }.unwrap()));
    app.start_play_session(config, None, &SceneAsset::default(), 320, 200)
        .unwrap();
    app.simulate(0.).unwrap();
    assert!(!app.play_session().unwrap().is_running());
    app.start_play_session(
        PlayConfig::default(),
        None,
        &SceneAsset::default(),
        320,
        200,
    )
    .unwrap();
    app.simulate(0.).unwrap();
    assert!(app.play_session().unwrap().is_running());
    bridge::set_factory(None);
}
