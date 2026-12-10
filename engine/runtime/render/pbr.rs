use super::{RenderTarget, primitive_faces};
use crate::foundation::math::Mat4;
use crate::foundation::{CameraPose, Result, Transform, ensure};
use std::sync::Arc;

pub use crate::fileloader::assets::TextureData;

#[path = "pbr_renderer.rs"]
mod renderer;
pub use renderer::{PbrRenderer, PbrShaders};

#[derive(Debug, Clone)]
pub struct Material {
    pub base_color: [f32; 4],
    pub metallic: f32,
    pub roughness: f32,
    pub texture: Option<Arc<TextureData>>,
    pub shader: String,
}

#[derive(Debug, Clone)]
pub struct PbrObject {
    pub transform: Transform,
    pub primitive: u8,
    pub material: Material,
}

#[derive(Debug, Clone)]
pub struct PbrPass {
    pub target: RenderTarget,
    pub clear: [f32; 4],
    pub camera: CameraPose,
    pub objects: Vec<PbrObject>,
}

impl PbrPass {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure(self.camera.valid(), "invalid PBR camera")?;
        ensure(
            (1..=8192).contains(&self.target.width) && (1..=8192).contains(&self.target.height),
            "invalid PBR target size",
        )?;
        ensure(
            self.clear.iter().all(|value| value.is_finite()),
            "invalid PBR clear color",
        )?;
        ensure(self.objects.len() <= 1024, "too many objects in PBR pass")?;
        for object in &self.objects {
            ensure(
                object.primitive <= 1 && object.transform.valid(),
                "invalid PBR object",
            )?;
            let material = &object.material;
            ensure(!material.shader.is_empty(), "missing PBR shader reference")?;
            ensure(
                material
                    .base_color
                    .into_iter()
                    .chain([material.metallic, material.roughness])
                    .all(|x| (0.0..=1.0).contains(&x)),
                "invalid PBR material parameters",
            )?;
        }
        Ok(())
    }
}

fn matrix_bytes(matrix: Mat4) -> Vec<u8> {
    float_bytes(matrix.to_cols_array())
}

fn float_bytes(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}

fn primitive_mesh(primitive: u8) -> (Vec<u8>, Vec<u16>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    let uv = [[0., 1.], [1., 1.], [1., 0.], [0., 0.]];
    for (i, (normal, corners)) in primitive_faces(primitive).into_iter().enumerate() {
        for (point, uv) in corners.into_iter().zip(uv) {
            vertices.extend(float_bytes(point.into_iter().chain(normal).chain(uv)));
        }
        let base = i as u16 * 4;
        indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }
    (vertices, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mul_uploaded_matrix(matrix: Mat4, vector: [f32; 4]) -> [f32; 4] {
        let bytes = matrix_bytes(matrix);
        let (words, tail) = bytes.as_chunks::<4>();
        assert_eq!(words.len(), 16);
        assert!(tail.is_empty());
        std::array::from_fn(|row| {
            (0..4)
                .map(|col| f32::from_le_bytes(words[col * 4 + row]) * vector[col])
                .sum()
        })
    }

    fn near(actual: [f32; 4], expected: [f32; 4]) {
        for (a, b) in actual.into_iter().zip(expected) {
            assert!((a - b).abs() < 0.00005, "{a} differs from {b}");
        }
    }

    fn rotate_xyz([x, y, z]: [f32; 3], [rx, ry, rz]: [f32; 3]) -> [f32; 3] {
        let (sx, cx) = rx.sin_cos();
        let (sy, cy) = ry.sin_cos();
        let (sz, cz) = rz.sin_cos();
        let (y, z) = (cx * y - sx * z, sx * y + cx * z);
        let (x, z) = (cy * x + sy * z, cy * z - sy * x);
        [cz * x - sz * y, sz * x + cz * y, z]
    }

    #[test]
    fn gpu_matrices_match_scene_transform_and_camera_projection() {
        let transform = Transform {
            translation: [3., -1., 4.],
            rotation: [0.1, 0.4, -0.25],
            scale: [3., 0.25, -0.5],
        };
        let point = [-0.2, 0.3, 0.75];
        let position = rotate_xyz(
            std::array::from_fn(|i| point[i] * transform.scale[i]),
            transform.rotation,
        );
        let [x, y, z] = std::array::from_fn(|i| position[i] + transform.translation[i]);
        let (model, normal_to_world) = transform.matrices();
        near(
            mul_uploaded_matrix(model, [point[0], point[1], point[2], 1.]),
            [x, y, z, 1.],
        );
        let normal = [0.6, 0.25, 0.75];
        let [nx, ny, nz] = rotate_xyz(
            std::array::from_fn(|i| normal[i] / transform.scale[i]),
            transform.rotation,
        );
        near(
            mul_uploaded_matrix(normal_to_world, [normal[0], normal[1], normal[2], 0.]),
            [nx, ny, nz, 0.],
        );
        let camera = CameraPose::default();
        near(
            mul_uploaded_matrix(camera.projection(1.8).view_projection(), [x, y, z, 1.]),
            camera.project([x, y, z], 1.8),
        );
    }

    #[test]
    fn gpu_projection_maps_near_and_far_planes_to_zero_and_one() {
        let diagonal = std::f32::consts::FRAC_1_SQRT_2;
        let camera = CameraPose {
            eye: [2., 3., 4.],
            look_at: [3., 3., 3.],
            fov_y: std::f32::consts::FRAC_PI_2,
            near: 1.,
            far: 11.,
        };
        let projection = camera.projection(2.).view_projection();
        // This point is five units forward, four to the right, and two above the eye.
        near(
            mul_uploaded_matrix(projection, [2. + 9. * diagonal, 5., 4. - diagonal, 1.]),
            [2., 2., 4.4, 5.],
        );
        near(
            mul_uploaded_matrix(projection, [2. + diagonal, 3., 4. - diagonal, 1.]),
            [0., 0., 0., 1.],
        );
        near(
            mul_uploaded_matrix(
                projection,
                [2. + 11. * diagonal, 3., 4. - 11. * diagonal, 1.],
            ),
            [0., 0., 11., 11.],
        );
    }
}
