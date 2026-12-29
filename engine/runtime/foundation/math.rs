pub use glam::{
    Affine3, IVec2, IVec3, IVec4, Mat3, Mat4, Quat, UVec2, UVec3, UVec4, Vec2, Vec3, Vec4,
};
use glam::{EulerRot, camera::rh::proj::directx};

/// Normalizes a direction, treating vectors shorter than 1e-6 as zero.
pub fn normalize(v: Vec3) -> Vec3 {
    let length = v.length();
    if length < 1e-6 {
        Vec3::ZERO
    } else {
        v / length
    }
}

/// Math and file APIs use the same TRS value as the scene's writable pose.
pub use crate::scene::components::Pose as Transform;

impl Transform {
    pub fn valid(&self) -> bool {
        self.translation
            .iter()
            .chain(&self.rotation)
            .chain(&self.scale)
            .all(|x| x.is_finite() && x.abs() <= 100_000.)
            && self.scale.iter().all(|s| s.abs() > 0.0001)
    }

    fn rotation_basis(&self) -> Mat3 {
        let [x, y, z] = self.rotation;
        Mat3::from_euler(EulerRot::XYZEx, x, y, z)
    }

    pub fn rotate(&self, p: [f32; 3]) -> [f32; 3] {
        (self.rotation_basis() * Vec3::from_array(p)).to_array()
    }

    pub fn point(&self, p: [f32; 3]) -> [f32; 3] {
        let scaled = Vec3::from_array(p) * Vec3::from_array(self.scale);
        (self.rotation_basis() * scaled + Vec3::from_array(self.translation)).to_array()
    }

    /// Column-major, unpadded linear map and translation. No normal matrix is
    /// needed to compose a hierarchy, including singular or mirrored poses.
    pub fn affine(&self) -> Affine3 {
        let rotation = self.rotation_basis();
        let [x, y, z] = self.scale;
        Affine3::from_cols(
            rotation.x_axis * x,
            rotation.y_axis * y,
            rotation.z_axis * z,
            Vec3::from_array(self.translation),
        )
    }

    /// Returns the model and inverse-transpose normal transforms for a valid TRS.
    pub fn matrices(&self) -> (Mat4, Mat4) {
        let rotation = self.rotation_basis();
        let [x, y, z] = self.scale;
        let model = Mat4::from_cols(
            (rotation.x_axis * x).extend(0.),
            (rotation.y_axis * y).extend(0.),
            (rotation.z_axis * z).extend(0.),
            Vec3::from_array(self.translation).extend(1.),
        );
        let normal = Mat4::from_cols(
            (rotation.x_axis * x.recip()).extend(0.),
            (rotation.y_axis * y.recip()).extend(0.),
            (rotation.z_axis * z.recip()).extend(0.),
            Vec4::W,
        );
        (model, normal)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CameraPose {
    pub eye: [f32; 3],
    pub look_at: [f32; 3],
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
}

impl Default for CameraPose {
    fn default() -> Self {
        Self {
            eye: [6., 4., 8.],
            look_at: [0., 0.5, 0.],
            fov_y: 0.9,
            near: 0.1,
            far: 1000.,
        }
    }
}

impl CameraPose {
    pub fn valid(&self) -> bool {
        let direction = Vec3::from_array(self.look_at) - Vec3::from_array(self.eye);
        self.eye
            .iter()
            .chain(&self.look_at)
            .all(|v| v.is_finite() && v.abs() < 100_000.)
            && self.fov_y.is_finite()
            && self.fov_y > 0.05
            && self.fov_y < 3.
            && self.near.is_finite()
            && self.far.is_finite()
            && self.near > 0.
            && self.far > self.near
            && direction.length_squared() > 1e-5
    }

    /// Prepares a right-handed, Y-up camera with clip depth 0 to w.
    pub fn projection(&self, aspect: f32) -> CameraProjection {
        self.viewport_projection(aspect, None)
    }

    /// A viewport may override perspective with a vertical span in world units.
    /// The pose itself remains suitable for authored perspective cameras.
    pub fn viewport_projection(&self, aspect: f32, height: Option<f32>) -> CameraProjection {
        let eye = Vec3::from_array(self.eye);
        let forward = normalize(Vec3::from_array(self.look_at) - eye);
        let horizontal = forward.cross(Vec3::Y);
        // Looking straight down/up has no Y-up basis. Keep +X on screen right
        // in both views so the top and bottom grids agree along X.
        let right = if horizontal.length_squared() < 1e-10 {
            Vec3::X
        } else {
            normalize(horizontal)
        };
        let up = right.cross(forward);
        let projection = match height {
            Some(h) => {
                let y = h * 0.5;
                let x = y * aspect;
                directx::orthographic(-x, x, -y, y, self.near, self.far)
            }
            None => directx::perspective(self.fov_y, aspect, self.near, self.far),
        };
        CameraProjection {
            eye,
            view_rotation: Mat3::from_cols(right, up, -forward).transpose(),
            projection,
        }
    }

    pub fn project(&self, p: [f32; 3], aspect: f32) -> [f32; 4] {
        self.projection(aspect)
            .project(Vec3::from_array(p))
            .to_array()
    }
}

/// The camera transform for a single viewport aspect ratio.
pub struct CameraProjection {
    eye: Vec3,
    view_rotation: Mat3,
    projection: Mat4,
}

impl CameraProjection {
    /// Projects camera-relative coordinates to preserve precision near the eye.
    pub fn project(&self, point: Vec3) -> Vec4 {
        let view_point = self.view_rotation * (point - self.eye);
        self.projection * view_point.extend(1.)
    }

    /// Returns the world-to-clip matrix for shader uniform upload.
    pub fn view_projection(&self) -> Mat4 {
        let mut view = Mat4::from_mat3(self.view_rotation);
        view.w_axis = (self.view_rotation * -self.eye).extend(1.);
        self.projection * view
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orthographic_views_have_parallel_rays_and_consistent_axes() {
        for (back, right, up) in [
            (Vec3::Y, Vec3::X, -Vec3::Z),
            (-Vec3::Y, Vec3::X, Vec3::Z),
            (Vec3::Z, Vec3::X, Vec3::Y),
            (-Vec3::Z, -Vec3::X, Vec3::Y),
            (-Vec3::X, Vec3::Z, Vec3::Y),
            (Vec3::X, -Vec3::Z, Vec3::Y),
        ] {
            let eye = back * 5.;
            let pose = CameraPose {
                eye: eye.to_array(),
                look_at: [0.; 3],
                near: 1.,
                far: 9.,
                ..Default::default()
            };
            assert!(pose.valid());
            let projection = pose.viewport_projection(2., Some(4.));
            let corner = eye + right * 4. + up * 2.;
            for (distance, depth) in [(1., 0.), (5., 0.5), (9., 1.)] {
                let point = corner - back * distance;
                let clip = Vec4::new(1., 1., depth, 1.);
                assert!(projection.project(point).abs_diff_eq(clip, 1e-5));
                let unprojected = projection.view_projection().inverse() * clip;
                assert!(unprojected.truncate().abs_diff_eq(point, 1e-5));
            }
        }
    }
}
