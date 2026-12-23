//! Both sides generate their method dispatch from this list. Changing a signature
//! incompatibly requires a new ABI. Only byte slices and opaque IDs cross the boundary.
pub const ABI: u32 = 2;
#[cfg(not(target_arch = "wasm32"))]
pub type Sink = unsafe extern "C" fn(*mut std::ffi::c_void, *const u8, usize);
#[cfg(not(target_arch = "wasm32"))]
pub type Host = unsafe extern "C" fn(*const u8, usize, *mut std::ffi::c_void, Sink);
#[cfg(not(target_arch = "wasm32"))]
pub type Entry =
    unsafe extern "C" fn(u32, *const u8, usize, Host, *mut std::ffi::c_void, Sink) -> u32;

#[cfg(not(target_arch = "wasm32"))]
pub unsafe extern "C" fn receive(dest: *mut std::ffi::c_void, ptr: *const u8, len: usize) {
    // The caller supplies a live local Vec and invokes the sink synchronously.
    unsafe {
        (*dest.cast::<Vec<u8>>()).extend_from_slice(std::slice::from_raw_parts(ptr, len));
    }
}

macro_rules! gameplay_api {
    ($bind:ident) => {
        $bind! {
        ScriptCtx entity context_entity();
        ScriptCtx properties context_properties();
        WorldApi find_entity world_find_entity(name: Text);
        WorldApi find_by_tag world_find_by_tag(tag: Text);
        WorldApi spawn_empty world_spawn_empty(name: Text);
        WorldApi despawn world_despawn(id: INT);
        WorldApi get_position world_get_position(id: INT);
        WorldApi set_position world_set_position(id: INT, x: Dynamic, y: Dynamic, z: Dynamic);
        WorldApi get_rotation world_get_rotation(id: INT);
        WorldApi set_rotation world_set_rotation(id: INT, x: Dynamic, y: Dynamic, z: Dynamic);
        WorldApi get_scale world_get_scale(id: INT);
        WorldApi set_scale world_set_scale(id: INT, x: Dynamic, y: Dynamic, z: Dynamic);
        WorldApi get_visible world_get_visible(id: INT);
        WorldApi set_visible world_set_visible(id: INT, visible: bool);
        WorldApi get_camera world_get_camera();
        WorldApi set_camera world_set_camera(eye: Array, look_at: Array, fov_y: Dynamic);
        WorldApi set_light_intensity world_set_light_intensity(id: INT, intensity: Dynamic);
        WorldApi set_animator_playing world_set_animator_playing(id: INT, playing: bool);
        WorldApi add_tag world_add_tag(id: INT, tag: Text);
        WorldApi remove_tag world_remove_tag(id: INT, tag: Text);
        WorldApi has_tag world_has_tag(id: INT, tag: Text);
        WorldApi set_prop world_set_prop(id: INT, key: Text, value: Dynamic);
        WorldApi get_prop world_get_prop(id: INT, key: Text);
        UiApi get_rect ui_get_rect(id: Text);
        UiApi set_offset ui_set_offset(id: Text, x: Dynamic, y: Dynamic);
        UiApi mount ui_mount(target: Text);
        UiApi unmount ui_unmount(target: Text);
        UiApi set_visible ui_set_visible(id: Text, visible: bool);
        UiApi get_text ui_get_text(id: Text);
        UiApi set_text ui_set_text(id: Text, text: Text);
        UiApi set_color ui_set_color(id: Text, r: Dynamic, g: Dynamic, b: Dynamic, a: Dynamic);
        UiApi set_image ui_set_image(id: Text, tex_uid: Text);
        UiApi get_progress ui_get_progress(id: Text);
        UiApi set_progress ui_set_progress(id: Text, val: Dynamic);
        UiApi get_slider ui_get_slider(id: Text);
        UiApi set_slider ui_set_slider(id: Text, val: Dynamic);
        UiApi get_checked ui_get_checked(id: Text);
        UiApi set_checked ui_set_checked(id: Text, checked: bool);
        UiApi get_radio ui_get_radio(group_id: Text);
        UiApi set_radio ui_set_radio(group_id: Text, value: Text);
        UiApi get_scroll ui_get_scroll(id: Text);
        UiApi set_scroll ui_set_scroll(id: Text, x: Dynamic, y: Dynamic);
        UiApi get_input_text ui_get_input_text(id: Text);
        UiApi set_input_text ui_set_input_text(id: Text, text: Text);
        UiApi get_dropdown_index ui_get_dropdown_index(id: Text);
        UiApi set_dropdown_index ui_set_dropdown_index(id: Text, index: INT);
        UiApi set_dropdown_options ui_set_dropdown_options(id: Text, options: Array);
        UiApi set_modal_open ui_set_modal_open(id: Text, open: bool);
        InputApi touch_enabled input_touch_enabled();
        InputApi touches input_touches();
        InputApi key_down input_key_down(key: Text);
        InputApi key_pressed input_key_pressed(key: Text);
        InputApi key_released input_key_released(key: Text);
        InputApi mouse_pos input_mouse_pos();
        InputApi mouse_delta input_mouse_delta();
        InputApi mouse_down input_mouse_down(btn: Text);
        InputApi mouse_pressed input_mouse_pressed(btn: Text);
        InputApi wheel_delta input_wheel_delta();
        InputApi ui_captured_pointer input_ui_captured_pointer();
        InputApi ui_captured_keyboard input_ui_captured_keyboard();
        GameApi get_state game_get_state(key: Text);
        GameApi set_state game_set_state(key: Text, value: Dynamic);
        GameApi load_scene game_load_scene(target: Text);
        GameApi log game_log(msg: Text);
        GameApi stop_play game_stop_play();
        }
    };
}
