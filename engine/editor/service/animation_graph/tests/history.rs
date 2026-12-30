use super::*;
use falx_runtime::foundation::math::Quat;

fn inertial() -> (DirectoryProject, Json, Application) {
    let (project, mut source, mut app) = preview_fixture();
    source["pose_graph"] = json!({"nodes":[
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"adapt","position":[1,0],"kind":"inertial","input":"base","duration":0.2},
        {"id":"out","position":[2,0],"kind":"output","input":"adapt"}
    ]});
    source["clips"][0]["motion"] = json!([
        {"time":0,"translation":[0,0,0],"yaw":0},
        {"time":1,"translation":[0,0,1],"yaw":0}
    ]);
    let uid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let mut clip = (*app.assets.get_animation_by_uid(uid).unwrap().1).clone();
    // One quarter turn per second makes the previous solved pose observable.
    let track = &mut clip.tracks[0];
    track.property = TrackProperty::RotationQuat;
    track.values = vec![
        Quat::IDENTITY.to_array(),
        Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array(),
    ];
    app.install_streamed_asset(uid, CookedAsset::AnimationClip(clip));
    (project, source, app)
}

#[test]
fn history_without_transitions_solves_at_zero_every_tick_and_the_exact_remainder() {
    let (project, source, mut app) = inertial();
    let seek = |app: &mut Application, time: f32| {
        call(
            &project,
            app,
            json!({"op":"preview","source":source,"time":time}),
        )
        .unwrap()
    };
    let step = AnimationClock::STEP;
    let start = seek(&mut app, 0.);
    assert_eq!(start["samples"][0]["time"], 0.);
    assert_eq!(start["quality"]["joint_delta_deg"], 0.);
    for (time, dt) in [
        (step, step),
        (step * 2.5, step * 0.5),
        (0.25, step),
        (0.1, step),
    ] {
        let frame = seek(&mut app, time);
        let delta = frame["quality"]["joint_delta_deg"].as_f64().unwrap() as f32;
        assert!((delta - 90. * dt).abs() < 0.03, "{time}: {delta}");
        let travel = frame["motion"]["translation"][2].as_f64().unwrap() as f32;
        assert!((travel - dt).abs() < 1e-6, "{time}: {travel}");
        assert!((frame["samples"][0]["time"].as_f64().unwrap() as f32 - time).abs() < 1e-6);
    }
    // A rounding-only extra step would clear this boundary event.
    let boundary = seek(&mut app, 0.25);
    assert_eq!(boundary["events"].as_array().unwrap().len(), 1);
    assert_eq!(seek(&mut app, 0.), start);
    assert_eq!(seek(&mut app, 0.25), boundary);
}

#[test]
fn seeking_back_across_a_cut_rebuilds_the_same_inertial_pose() {
    let (project, mut source, mut app) = inertial();
    let asset = source["clips"][0]["asset"].clone();
    source["clips"].as_array_mut().unwrap().push(json!({
        "name":"turn", "asset":asset, "start":0.5, "end":1.
    }));
    source["states"].as_array_mut().unwrap().push(json!({
        "name":"turning","pose":{"kind":"clip","clip":"turn"}
    }));
    source["transitions"] = json!([{"from":"walk","to":"turning","exit_phase":0.05}]);
    let seek = |app: &mut Application, ticks: u32| {
        let time = ticks as f32 * AnimationClock::STEP;
        call(
            &project,
            app,
            json!({"op":"preview","source":source,"time":time}),
        )
        .unwrap()
    };
    let cut = seek(&mut app, 4);
    assert_eq!(cut["graph"]["state"], "turning");
    assert!(cut["quality"]["inertia"].as_f64().unwrap() > 0.);
    assert!(cut["quality"]["joint_delta_deg"].as_f64().unwrap() < 5.);
    assert_eq!(seek(&mut app, 24)["quality"]["inertia"], 0.);
    assert_eq!(seek(&mut app, 2)["graph"]["state"], "walk");
    assert_eq!(seek(&mut app, 4), cut);
}

#[test]
fn history_limit_is_explicit_and_does_not_restrict_single_clip_seeks() {
    let (project, mut source, mut app) = inertial();
    let request = |source: &Json, time: f32| json!({"op":"preview","source":source,"time":time});
    call(&project, &mut app, request(&source, 10.)).unwrap();
    let error = call(&project, &mut app, request(&source, 10.01)).unwrap_err();
    assert!(error.0.contains("10 秒"));
    source.as_object_mut().unwrap().remove("pose_graph");
    let frame = call(&project, &mut app, request(&source, 10.25)).unwrap();
    assert_eq!(frame["samples"][0]["time"], 0.25);
}

fn grounded() -> (DirectoryProject, Json, Application) {
    let (project, mut source, mut app) = preview_fixture();
    let skeleton = serde_json::from_value(source["skeleton"].clone()).unwrap();
    let mut mesh = (*app.assets.get_mesh_by_uid(skeleton).unwrap().1).clone();
    let rig = &mut mesh.binding.as_mut().unwrap().rig;
    for (name, parent, translation) in [
        ("hips", 0, [0., 1., 0.]),
        ("thigh", 2, [0.15, 0., 0.]),
        ("shin", 3, [0., -0.5, 0.2]),
        ("ankle", 4, [0., -0.45, -0.2]),
    ] {
        rig.nodes.push(Node {
            name: name.into(),
            parent: Some(parent),
            mesh: None,
            skin: None,
            translation,
            rotation: Quat::IDENTITY.to_array(),
            scale: [1.; 3],
        });
    }
    let world = app.worlds.get_mut(&WORLD_MODEL_PREVIEW).unwrap();
    world.ecs.resource_mut::<RigPreview>().rig = rig.clone();
    app.install_streamed_asset(skeleton, CookedAsset::Mesh(mesh));
    let uid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let mut clip = (*app.assets.get_animation_by_uid(uid).unwrap().1).clone();
    clip.tracks[0].values[1] = [0.; 4];
    app.install_streamed_asset(uid, CookedAsset::AnimationClip(clip));
    source["clips"][0]["motion"] = json!([
        {"time":0,"translation":[0,0,0],"yaw":0},
        {"time":1,"translation":[0,0,0.5],"yaw":2.0}
    ]);
    source["pose_graph"] = json!({"nodes":[
        {"id":"base","position":[0,0],"kind":"machine"},
        {"id":"feet","position":[1,0],"kind":"ground","input":"base","pelvis":"hips",
         "legs":[{"thigh":"thigh","shin":"shin","ankle":"ankle","pole":[0.15,0.5,1.],"sole_height":0.05}],
         "plant":0.02,"release":0.08,"max_distance":0.4,"max_pelvis":0.1},
        {"id":"out","position":[2,0],"kind":"output","input":"feet"}
    ]});
    (project, source, app)
}

#[test]
fn in_place_blend_keeps_stride_and_softens_lift_off_during_preview() {
    let (project, mut source, mut app) = grounded();
    source["parameters"]
        .as_array_mut()
        .unwrap()
        .push(json!({"name":"right","default":{"float":0.25}}));
    source["states"][0]["pose"] = json!({"kind":"blend2d","x":"speed","y":"right","samples":[
        {"x":0,"y":0,"clip":"move"},{"x":1,"y":0,"clip":"move"},{"x":0,"y":1,"clip":"move"}]});
    source["clips"][0]["looping"] = json!(true);
    source["clips"][0]["motion"] = json!([]);
    let uid = serde_json::from_value(source["clips"][0]["asset"].clone()).unwrap();
    let mut clip = (*app.assets.get_animation_by_uid(uid).unwrap().1).clone();
    let track = &mut clip.tracks[0];
    track.target_node = "ankle".into();
    track.node_index = Some(5);
    track.times = vec![0., 0.5, 1.];
    track.values = vec![
        [0., -0.44, 0.1, 0.],
        [0., -0.44, -0.5, 0.],
        [0., -0.30, -0.5, 0.],
    ];
    app.install_streamed_asset(uid, CookedAsset::AnimationClip(clip));
    let mut previous = None;
    for tick in 0..=60 {
        let t = tick as f32 * AnimationClock::STEP;
        let frame = call(
            &project,
            &mut app,
            json!({"op":"preview","source":source,"time":t}),
        )
        .unwrap();
        let ankle: [f32; 3] =
            serde_json::from_value(frame["joints"][5]["position"].clone()).unwrap();
        if tick < 30 {
            assert!(
                (ankle[2] - (0.3 - t * 1.2)).abs() < 0.002,
                "stride snapped at {tick}: {ankle:?}"
            );
            assert!(
                (ankle[1] - 0.05).abs() < 0.002,
                "sole missed plane at {tick}: {ankle:?}"
            );
        }
        if (31..55).contains(&tick) {
            assert!(
                (ankle[1] - previous.unwrap_or(0_f32)).abs() < 0.014,
                "lift popped at {tick}: {ankle:?}"
            );
        }
        if tick == 55 {
            assert!(ankle[1] > 0.16);
        }
        previous = Some(ankle[1]);
    }
}

#[test]
fn planted_foot_stays_on_the_plane_as_the_preview_root_moves_and_turns() {
    let (project, source, mut app) = grounded();
    let mut planted = None;
    for time in [AnimationClock::STEP, 0.225, 0.125, 0.225] {
        let frame = call(
            &project,
            &mut app,
            json!({"op":"preview","source":source,"time":time}),
        )
        .unwrap();
        assert_eq!(frame["quality"]["locked"], 1);
        let ankle: [f32; 3] =
            serde_json::from_value(frame["joints"][5]["position"].clone()).unwrap();
        // Compare against the authored absolute trajectory, independent of
        // how the preview accumulates player-local incremental motion.
        let point = Quat::from_rotation_y(2. * time) * Vec3::from(ankle) + Vec3::Z * (0.5 * time);
        assert!((point.y - 0.05).abs() < 1e-3);
        assert!(
            point.distance(*planted.get_or_insert(point)) < 1e-3,
            "{time}: {point:?}"
        );
    }
}
