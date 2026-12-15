//! Editor-only standard views. Neither the projection nor its pivot is authored.
use super::{AssetUid, CameraPose, EDITOR, Error, Result, Vec3, WORLD_MAIN, runtime};
use falx_runtime::foundation::math::Mat4;
use std::cell::Cell;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::wasm_bindgen;

#[derive(Clone, Copy)]
struct StandardView {
    scene: AssetUid,
    perspective: CameraPose,
    pose: CameraPose,
    axis: i32,
    height: f32,
}

thread_local! {
    static VIEW: Cell<Option<StandardView>> = const { Cell::new(None) };
}

pub(super) fn clear() {
    VIEW.set(None);
}

pub(super) fn is_ortho() -> bool {
    VIEW.get().is_some()
}

pub(super) fn remember_pan(pose: CameraPose) -> bool {
    let Some(view) = VIEW.get() else {
        return false;
    };
    VIEW.set(Some(StandardView { pose, ..view }));
    true
}

/// Reapply after an edit or undo rebuilds the same scene's runtime world.
pub(super) fn restore(scene: AssetUid) -> Result<()> {
    runtime::with(|s| {
        // Scene assets can contain multiple camera entities, all with the same
        // present target. Only one should render into the editor viewport.
        if let Some(world) = s.app.worlds.get_mut(&WORLD_MAIN) {
            for view in &mut world.views {
                view.cameras.retain(|&camera| camera == view.main_camera);
            }
        }
        if let Some(view) = VIEW.get() {
            if view.scene == scene {
                s.app.set_camera(view.pose)?;
                s.app.set_orthographic_height(Some(view.height))?;
            } else {
                clear();
            }
        }
        Ok(())
    })
}

pub(super) fn view_projection(pose: CameraPose, aspect: f32) -> Mat4 {
    pose.viewport_projection(aspect, VIEW.get().map(|v| v.height))
        .view_projection()
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_ortho_height() -> f32 {
    VIEW.get().map_or(0., |v| v.height)
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_projection_axis() -> i32 {
    VIEW.get().map_or(0, |v| v.axis)
}

fn direction(axis: i32) -> Result<Vec3> {
    match axis {
        1 => Ok(Vec3::Y),
        2 => Ok(-Vec3::Y),
        3 => Ok(Vec3::Z),
        4 => Ok(-Vec3::Z),
        5 => Ok(-Vec3::X),
        6 => Ok(Vec3::X),
        _ => Err(Error("invalid standard view".into())),
    }
}

/// Axis 0 restores the pre-switch perspective. Height 0 keeps the scale at
/// the pivot, matching the perspective frustum on the first switch.
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub fn editor_projection(axis: i32, height: f32) -> i32 {
    runtime::result(runtime::with(|s| {
        if s.app.active_world != Some(WORLD_MAIN) {
            return Err(Error("projection requires the scene tab".into()));
        }
        if !height.is_finite() || height < 0. {
            return Err(Error("invalid orthographic height".into()));
        }
        let old = VIEW.get();
        if axis == 0 {
            if let Some(view) = old {
                s.app.set_camera(view.perspective)?;
                s.app.set_orthographic_height(None)?;
                clear();
            }
            return Ok(());
        }
        let back = direction(axis)?;
        let mut pose = s
            .app
            .camera_pose()
            .ok_or_else(|| Error("camera missing".into()))?;
        let perspective = old.map_or(pose, |v| v.perspective);
        let pivot = Vec3::from_array(pose.look_at);
        let distance = Vec3::from_array(pose.eye).distance(pivot);
        let span = if height > 0. {
            height
        } else {
            old.map_or_else(|| 2. * distance * (pose.fov_y * 0.5).tan(), |v| v.height)
        }
        .clamp(0.002, 100_000.);
        if old.is_none_or(|v| v.axis != axis) {
            pose.eye = (pivot + back * distance).to_array();
            s.app.set_camera(pose)?;
            if old.is_some() {
                s.app.camera_cut();
            }
        }
        s.app.set_orthographic_height(Some(span))?;
        VIEW.set(Some(StandardView {
            scene: EDITOR.with(|e| e.borrow().project.active_scene),
            perspective,
            pose,
            axis,
            height: span,
        }));
        Ok(())
    }))
}

pub(super) fn focus(target: Vec3, radius: f32, aspect: f32) -> i32 {
    runtime::result(runtime::with(|s| {
        let mut view = VIEW.get().ok_or_else(|| Error("no standard view".into()))?;
        if s.app.active_world != Some(WORLD_MAIN) || !aspect.is_finite() || aspect <= 0. {
            return Err(Error("invalid focus viewport".into()));
        }
        // In parallel projection distance only affects clipping, not framing.
        let distance = radius + (2. * view.pose.near).max(0.01);
        view.pose.eye = (target + direction(view.axis)? * distance).to_array();
        view.pose.look_at = target.to_array();
        view.height = (2.3 * radius.max(0.001) / aspect.min(1.)).clamp(0.002, 100_000.);
        s.app.set_camera(view.pose)?;
        s.app.set_orthographic_height(Some(view.height))?;
        s.app.camera_cut();
        VIEW.set(Some(view));
        Ok(())
    }))
}
