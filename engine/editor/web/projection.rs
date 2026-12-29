//! Editor-only standard views. Neither the projection nor its pivot is authored.
use super::{AssetUid, CameraPose, EDITOR, Error, Result, Vec3, WORLD_MAIN, runtime};
use falx_runtime::{
    application::{Application, WorldCommand},
    foundation::math::Mat4,
};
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

/// Apply the editor camera policy when mounting a new Map.
pub(super) fn restore(app: &mut Application, scene: AssetUid) -> Result<()> {
    let view = VIEW.get().filter(|v| v.scene == scene);
    VIEW.set(view);
    app.dispatch(RestoreEditorProjection(view))
}

struct RestoreEditorProjection(Option<StandardView>);

impl WorldCommand for RestoreEditorProjection {
    type Reply = Result<()>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        // A free camera or bookmark must never mutate the authoring entity.
        // Each editor viewport owns a transient camera with no source record.
        if let Some(world) = app.worlds.get_mut(&WORLD_MAIN) {
            use falx_runtime::{
                fileloader::ecs_asset::PersistentId,
                scene::{Camera, StreamingSource},
            };
            for view in &mut world.views {
                if world.ecs.get::<PersistentId>(view.main_camera).is_some() {
                    let camera = *world
                        .ecs
                        .get::<Camera>(view.main_camera)
                        .ok_or_else(|| Error("missing main camera".into()))?;
                    // MountRoot attaches the viewport's source to the original
                    // camera until the editor view exists. Move it too, so Cell
                    // selection follows navigation and keeps no stale source.
                    view.main_camera = if let Some(source) =
                        world.ecs.get::<StreamingSource>(view.main_camera).copied()
                    {
                        world
                            .ecs
                            .entity_mut(view.main_camera)
                            .remove::<StreamingSource>();
                        world.ecs.spawn((camera, source)).id()
                    } else {
                        world.ecs.spawn(camera).id()
                    };
                }
                view.cameras.clear();
                view.cameras.push(view.main_camera);
            }
        }
        if let Some(view) = self.0 {
            app.set_camera(view.pose)?;
            app.set_orthographic_height(Some(view.height))?;
        }
        Ok(())
    }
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
    let command = SetEditorProjection {
        scene: EDITOR.with(|e| e.borrow().project.active_scene),
        old: VIEW.get(),
        axis,
        height,
    };
    runtime::result(runtime::with(|s| s.app.dispatch(command)).map(|view| VIEW.set(view)))
}

struct SetEditorProjection {
    scene: AssetUid,
    old: Option<StandardView>,
    axis: i32,
    height: f32,
}

impl WorldCommand for SetEditorProjection {
    type Reply = Result<Option<StandardView>>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let Self {
            scene,
            old,
            axis,
            height,
        } = self;
        if app.active_world != Some(WORLD_MAIN) {
            return Err(Error("projection requires the scene tab".into()));
        }
        if !height.is_finite() || height < 0. {
            return Err(Error("invalid orthographic height".into()));
        }
        if axis == 0 {
            if let Some(view) = old {
                app.set_camera(view.perspective)?;
                app.set_orthographic_height(None)?;
            }
            return Ok(None);
        }
        let back = direction(axis)?;
        let mut pose = app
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
            app.set_camera(pose)?;
            if old.is_some() {
                app.camera_cut();
            }
        }
        app.set_orthographic_height(Some(span))?;
        Ok(Some(StandardView {
            scene,
            perspective,
            pose,
            axis,
            height: span,
        }))
    }
}

pub(super) fn focus(target: Vec3, radius: f32, aspect: f32) -> i32 {
    let command = FocusEditorProjection {
        view: VIEW.get(),
        target,
        radius,
        aspect,
    };
    runtime::result(runtime::with(|s| s.app.dispatch(command)).map(|view| VIEW.set(Some(view))))
}

struct FocusEditorProjection {
    view: Option<StandardView>,
    target: Vec3,
    radius: f32,
    aspect: f32,
}

impl WorldCommand for FocusEditorProjection {
    type Reply = Result<StandardView>;

    fn apply(self, app: &mut Application) -> Self::Reply {
        let Self {
            view,
            target,
            radius,
            aspect,
        } = self;
        let mut view = view.ok_or_else(|| Error("no standard view".into()))?;
        if app.active_world != Some(WORLD_MAIN) || !aspect.is_finite() || aspect <= 0. {
            return Err(Error("invalid focus viewport".into()));
        }
        // In parallel projection distance only affects clipping, not framing.
        let distance = radius + (2. * view.pose.near).max(0.01);
        view.pose.eye = (target + direction(view.axis)? * distance).to_array();
        view.pose.look_at = target.to_array();
        view.height = (2.3 * radius.max(0.001) / aspect.min(1.)).clamp(0.002, 100_000.);
        app.set_camera(view.pose)?;
        app.set_orthographic_height(Some(view.height))?;
        app.camera_cut();
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::fileloader::cooked::SceneAsset;

    #[test]
    fn navigation_and_bookmarks_do_not_edit_the_authored_camera() {
        use falx_runtime::{
            fileloader::ecs_asset::PersistentId,
            scene::{Camera, StreamingSource},
        };
        let mut app = Application::default();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        let before = app.camera_pose().unwrap();
        let world = app.worlds.get_mut(&WORLD_MAIN).unwrap();
        let source = world.views[0].main_camera;
        world
            .ecs
            .entity_mut(source)
            .insert((PersistentId(42), StreamingSource::default()));
        app.dispatch(RestoreEditorProjection(None)).unwrap();
        let preview = CameraPose {
            eye: [10., 11., 12.],
            ..before
        };
        app.set_camera(preview).unwrap();
        let world = &app.worlds[&WORLD_MAIN];
        assert_eq!(world.ecs.get::<Camera>(source).unwrap().pose, before);
        assert_eq!(app.camera_pose(), Some(preview));
        assert!(world.ecs.get::<StreamingSource>(source).is_none());
        assert!(
            world
                .ecs
                .get::<StreamingSource>(world.views[0].main_camera)
                .is_some()
        );
        assert_eq!(world.views[0].cameras, [world.views[0].main_camera]);
        assert!(
            world
                .ecs
                .get::<PersistentId>(world.views[0].main_camera)
                .is_none()
        );
    }

    #[test]
    fn editor_projection_commands_restore_perspective_after_focus_and_rebuild() {
        let mut app = Application::default();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        let before = app.camera_pose().unwrap();
        let scene = AssetUid::deterministic("test", "projection");
        let old = app
            .dispatch(SetEditorProjection {
                scene,
                old: None,
                axis: 3,
                height: 2.,
            })
            .unwrap();
        let focused = app
            .dispatch(FocusEditorProjection {
                view: old,
                target: Vec3::X,
                radius: 2.,
                aspect: 1.,
            })
            .unwrap();
        app.load_scene_asset(&SceneAsset::default(), 640, 480)
            .unwrap();
        app.dispatch(RestoreEditorProjection(Some(focused)))
            .unwrap();
        assert_eq!(app.camera_pose().unwrap().look_at, Vec3::X.to_array());
        assert_eq!(
            app.worlds[&WORLD_MAIN].views[0].orthographic_height,
            Some(focused.height)
        );
        app.dispatch(SetEditorProjection {
            scene,
            old: Some(focused),
            axis: 0,
            height: 0.,
        })
        .unwrap();
        assert_eq!(app.camera_pose(), Some(before));
        assert_eq!(app.worlds[&WORLD_MAIN].views[0].orthographic_height, None);
    }
}
