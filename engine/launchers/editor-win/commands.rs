use falx_editor::session as e;
use falx_runtime::application::browser as rt;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn arg<T: DeserializeOwned>(args: &[Value], i: usize) -> Result<T, String> {
    serde_json::from_value(args.get(i).ok_or("missing argument")?.clone())
        .map_err(|e| e.to_string())
}

fn status(code: i32) -> Result<i32, String> {
    if code < 0 {
        Err(rt::with(|s| s.error.clone()))
    } else {
        Ok(code)
    }
}

pub fn dispatch(name: &str, a: &[Value], input: Vec<u8>) -> Result<Value, String> {
    // Texture preview uses a borrowed byte slice. All other commands consume the
    // same input/output buffers as the browser adapter, without exposing pointers.
    let mut input = input;
    rt::with(|s| {
        s.output.clear();
        s.error.clear();
        s.input.clear();
        if name != "editor_cache_texture_variant" {
            s.input = std::mem::take(&mut input);
        }
        s.input_len = s.input.len();
    });
    let mask = || -> Result<u64, String> {
        Ok(arg::<u32>(a, 0)? as u64 | ((arg::<u32>(a, 1)? as u64) << 32))
    };
    Ok(match name {
        "editor_map_open" => json!(status(e::editor_map_open())?),
        "editor_volume" => json!(status(e::editor_volume())?),
        "editor_map_command" => json!(status(e::editor_map_command())?),
        "editor_map_reply" => json!(status(e::editor_map_reply(arg(a, 0)?, arg(a, 1)?))?),
        "editor_map_index" => json!(status(e::editor_map_index(arg(a, 0)?, arg(a, 1)?))?),
        "editor_post_warning" => json!(e::editor_post_warning()),
        "editor_streaming_snapshot" => json!(status(e::editor_streaming_snapshot())?),
        "editor_streaming_set_mode" => json!(status(e::editor_streaming_set_mode(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_streaming_request" => {
            json!(status(e::editor_streaming_request(arg(a, 0)?, arg(a, 1)?))?)
        }
        "editor_streaming_pin_cell" => {
            json!(status(e::editor_streaming_pin_cell(
                arg(a, 0)?,
                arg(a, 1)?
            ))?)
        }
        "editor_streaming_unload_cell" => {
            json!(status(e::editor_streaming_unload_cell(arg(a, 0)?))?)
        }
        "editor_streaming_set_data_layer" => json!(status(e::editor_streaming_set_data_layer(
            arg(a, 0)?,
            arg(a, 1)?
        ))?),
        "editor_streaming_evict_unused" => json!(status(e::editor_streaming_evict_unused())?),
        "editor_rg_set_capture" => json!(status(e::editor_rg_set_capture(arg(a, 0)?))?),
        "editor_rg_snapshot" => json!(status(e::editor_rg_snapshot())?),
        "editor_ecs_monitor" => json!(status(e::editor_ecs_monitor(arg(a, 0)?))?),
        "editor_set_lighting_path" => json!(status(e::editor_set_lighting_path())?),
        "editor_set_post_process" => json!(status(e::editor_set_post_process(arg(a, 0)?))?),
        "editor_set_post_process_bypass" => {
            json!(status(e::editor_set_post_process_bypass(arg(a, 0)?))?)
        }
        "editor_get_shader_schemas" => json!(status(e::editor_get_shader_schemas())?),
        "editor_set_debug_view_mode" => {
            json!(status(e::editor_set_debug_view_mode(arg(a, 0)?))?)
        }
        "editor_get_debug_view_mode" => json!(e::editor_get_debug_view_mode()),
        "editor_sync_backend" => json!(status(e::editor_sync_backend())?),
        "editor_apply_cooked_asset" => json!(status(e::editor_apply_cooked_asset(arg(a, 0)?))?),
        "editor_pending_scene_deps" => json!(status(e::editor_pending_scene_deps())?),
        "editor_state" => {
            e::editor_state();
            json!(0)
        }
        "editor_read_file" => json!(status(e::editor_read_file(arg(a, 0)?))?),
        "editor_ack_save" => {
            e::editor_ack_save();
            json!(0)
        }
        "editor_undo" => json!(status(e::editor_undo())?),
        "editor_redo" => json!(status(e::editor_redo())?),
        "editor_add_entity" => json!(status(e::editor_add_entity(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_delete_entity" => json!(status(e::editor_delete_entity(arg(a, 0)?))?),
        "editor_duplicate_entity" => json!(status(e::editor_duplicate_entity(arg(a, 0)?))?),
        "editor_reparent_entity" => {
            json!(status(e::editor_reparent_entity(arg(a, 0)?, arg(a, 1)?))?)
        }
        "editor_rename_entity" => json!(status(e::editor_rename_entity(arg(a, 0)?, arg(a, 1)?))?),
        "editor_transform" => json!(status(e::editor_transform(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?,
            arg(a, 3)?,
            arg(a, 4)?,
            arg(a, 5)?,
            arg(a, 6)?,
            arg(a, 7)?,
            arg(a, 8)?,
            arg(a, 9)?
        ))?),
        "editor_preview_transform" => json!(status(e::editor_preview_transform(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?,
            arg(a, 3)?,
            arg(a, 4)?,
            arg(a, 5)?,
            arg(a, 6)?,
            arg(a, 7)?,
            arg(a, 8)?,
            arg(a, 9)?
        ))?),
        "editor_set_entity_camera" => json!(status(e::editor_set_entity_camera(arg(a, 0)?))?),
        "editor_set_visibility" => json!(status(e::editor_set_visibility(arg(a, 0)?, arg(a, 1)?))?),
        "editor_set_entity_material" => json!(status(e::editor_set_entity_material(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_set_entity_shadows" => json!(status(e::editor_set_entity_shadows(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_set_reflection_plane" => json!(status(e::editor_set_reflection_plane(arg(a, 0)?))?),
        "editor_set_entity_light" => json!(status(e::editor_set_entity_light(arg(a, 0)?))?),
        "editor_set_entity_environment" => {
            json!(status(e::editor_set_entity_environment(arg(a, 0)?))?)
        }
        "editor_set_entity_animator" => json!(status(e::editor_set_entity_animator(arg(a, 0)?))?),
        "editor_preview_camera" => json!(status(e::editor_preview_camera(arg(a, 0)?))?),
        "editor_commit_camera" => json!(status(e::editor_commit_camera())?),
        "editor_navigate" => json!(status(e::editor_navigate(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?,
            arg(a, 3)?,
            arg(a, 4)?,
            arg(a, 5)?,
            arg(a, 6)?
        ))?),
        "editor_focus_entity" => json!(status(e::editor_focus_entity(arg(a, 0)?, arg(a, 1)?))?),
        "editor_pick" => json!(e::editor_pick(arg(a, 0)?, arg(a, 1)?, arg(a, 2)?)),
        "editor_geometry" => json!(e::editor_geometry(arg(a, 0)?, arg(a, 1)?)),
        "editor_outline" => json!(e::editor_outline(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?,
            arg(a, 3)?
        )),
        "editor_component_command" => json!(status(e::editor_component_command())?),
        "editor_move_entity" => json!(status(e::editor_move_entity(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_play_start" => json!(status(e::editor_play_start())?),
        "editor_play_pause" => json!(status(e::editor_play_pause(arg(a, 0)?))?),
        "editor_play_stop" => json!(status(e::editor_play_stop())?),
        "editor_play_state" => json!(status(e::editor_play_state())?),
        "editor_push_input" => json!(status(e::editor_push_input())?),
        "editor_take_play_window_commands" => {
            json!(status(e::editor_take_play_window_commands())?)
        }
        "engine_push_input" => json!(status(rt::result(rt::push_input_json(&rt::input())))?),
        "engine_set_dpi_scale" => {
            rt::set_dpi_scale(arg(a, 0)?);
            json!(0)
        }
        "engine_set_window_state" => {
            json!(status(rt::result(rt::set_window_state_json(&rt::input())))?)
        }
        "engine_take_window_commands" => {
            rt::output(rt::take_window_commands_json());
            json!(0)
        }
        "engine_ui_captured_pointer" => json!(rt::ui_captured_pointer()),
        "engine_ui_captured_keyboard" => json!(rt::ui_captured_keyboard()),
        "engine_has_behaviors" => json!(rt::has_behaviors()),
        "engine_play_state" => {
            rt::output(rt::play_state_json());
            json!(0)
        }
        "editor_create_material" => {
            json!(status(e::editor_create_material(arg(a, 0)?, arg(a, 1)?))?)
        }
        "editor_create_material_instance" => json!(status(e::editor_create_material_instance(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_create_scene" => json!(status(e::editor_create_scene(arg(a, 0)?, arg(a, 1)?))?),
        "editor_inspect_material" => json!(status(e::editor_inspect_material(arg(a, 0)?))?),
        "editor_get_material" => json!(status(e::editor_get_material(arg(a, 0)?))?),
        "editor_update_material" => json!(status(e::editor_update_material(arg(a, 0)?))?),
        "editor_clean_ghost_textures" => {
            json!(status(e::editor_clean_ghost_textures(arg(a, 0)?))?)
        }
        "editor_fix_texture_srgb" => {
            json!(status(e::editor_fix_texture_srgb(arg(a, 0)?, arg(a, 1)?))?)
        }
        "editor_cache_texture_variant" => json!(status(e::editor_cache_texture_variant(
            arg(a, 0)?,
            arg(a, 1)?,
            input.as_slice()
        ))?),
        "editor_texture_mip" => json!(
            e::editor_texture_mip(arg(a, 0)?, arg(a, 1)?, arg(a, 2)?).map_err(|e| e.to_string())?
        ),
        "editor_prepare_texture_meta_write" => {
            json!(status(e::editor_prepare_texture_meta_write(arg(a, 0)?))?)
        }
        "editor_prepare_model_slot_write" => json!(status(e::editor_prepare_model_slot_write(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        ))?),
        "editor_prepare_model_variant_write" => json!(status(
            e::editor_prepare_model_variant_write(arg(a, 0)?, arg(a, 1)?)
        )?),
        "editor_activate_preview" => json!(status(e::editor_activate_preview(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?,
            arg(a, 3)?
        ))?),
        "editor_ortho_height" => json!(e::projection::editor_ortho_height()),
        "editor_projection_axis" => json!(e::projection::editor_projection_axis()),
        "editor_projection" => json!(status(e::projection::editor_projection(
            arg(a, 0)?,
            arg(a, 1)?
        ))?),
        "editor_rig_open" => json!(status(e::animation_preview::editor_rig_open())?),
        "editor_rig_sample" => json!(status(e::animation_preview::editor_rig_sample())?),
        "editor_animation_graph" => json!(status(e::animation_preview::editor_animation_graph())?),
        "engine_orbit" => json!(status(rt::result(rt::orbit(
            arg(a, 0)?,
            arg(a, 1)?,
            arg(a, 2)?
        )))?),
        "engine_camera" => {
            rt::output(rt::camera().map_err(|e| e.0)?);
            json!(0)
        }
        "engine_profiler_hud" => {
            rt::output(rt::profiler_hud_bytes());
            json!(0)
        }
        "engine_profiler_start" => json!(rt::profiler_start(mask()?)),
        "engine_profiler_stop" => {
            rt::profiler_stop();
            json!(0)
        }
        "engine_profiler_set_categories" => {
            rt::profiler_set_categories(mask()?);
            json!(0)
        }
        "engine_profiler_drain" => {
            rt::output(rt::profiler_drain_chunks());
            json!(0)
        }
        "engine_profiler_reset_hud" => {
            rt::profiler_reset_hud();
            json!(0)
        }
        _ => return Err(format!("unknown editor command {name}")),
    })
}

#[test]
fn rejects_unknown_commands_and_bad_arguments() {
    assert!(dispatch("exec", &[], vec![]).is_err());
    assert!(dispatch("editor_pick", &[json!("invalid")], vec![]).is_err());
}

#[test]
fn volume_commands_use_the_shared_world_and_errors() {
    rt::with(|s| {
        s.app
            .load_scene_asset(&Default::default(), 640, 480)
            .unwrap()
    });
    dispatch("editor_volume", &[], br#"{"op":"worlds"}"#.to_vec()).unwrap();
    let worlds = rt::with(|s| serde_json::from_slice::<Value>(&s.output).unwrap());
    assert_eq!(worlds[0]["world"], 1);
    let error = dispatch(
        "editor_volume",
        &[],
        br#"{"op":"state","world":12345}"#.to_vec(),
    )
    .unwrap_err();
    assert!(error.contains("Volume World replaced"));
}

#[test]
fn animation_graph_uses_the_shared_input_output_and_error_protocol() {
    let input = br#"{"op":"inspect"}"#.to_vec();
    assert_eq!(
        dispatch("editor_animation_graph", &[], input).unwrap(),
        json!(0)
    );
    let output = rt::with(|s| serde_json::from_slice::<Value>(&s.output).unwrap());
    assert_eq!(output, json!([]));
    let error = dispatch(
        "editor_animation_graph",
        &[],
        br#"{"op":"unknown"}"#.to_vec(),
    )
    .unwrap_err();
    assert!(!error.is_empty() && !error.contains("unknown editor command"));
}

#[test]
fn ecs_monitor_command_samples_the_native_session_and_releases_history() {
    rt::with(|s| {
        s.app
            .load_scene_asset(&Default::default(), 640, 480)
            .unwrap()
    });
    let poll = || {
        dispatch("editor_ecs_monitor", &[json!(true)], vec![]).unwrap();
        rt::with(|s| serde_json::from_slice::<Value>(&s.output).unwrap())
    };
    assert_eq!(poll()["frames"], json!([]));
    rt::with(|s| s.app.frame(0.016).unwrap());
    let snapshot = poll();
    assert_eq!(snapshot["world"], 1);
    assert_eq!(snapshot["stages"], json!(["Schedule::run"]));
    let frame = &snapshot["frames"][0];
    assert_eq!(frame["stages"].as_array().unwrap().len(), 1);
    let systems = snapshot["systems"].as_array().unwrap();
    let times = frame["systems"].as_array().unwrap();
    assert_eq!(snapshot["systemCount"], systems.len());
    assert_eq!(times.len(), systems.len());
    let sample = |name: &str| {
        let i = systems
            .iter()
            .position(|s| s.as_str().is_some_and(|s| s.ends_with(name)))
            .unwrap();
        &times[i]
    };
    assert!(sample("GameUpdateSystem").is_null());
    assert!(sample("commit_cells").is_u64());
    assert!(sample("extract_world_delta").is_u64());
    dispatch("editor_ecs_monitor", &[json!(false)], vec![]).unwrap();
    rt::with(|s| assert!(s.output.is_empty()));
    assert_eq!(poll()["frames"], json!([]));
}
