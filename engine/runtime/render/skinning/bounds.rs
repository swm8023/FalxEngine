//! Bounds built once per resident mesh revision. Every positively weighted
//! vertex is in its joint's box. Linear blend skinning places the result
//! inside the convex hull of those transformed boxes (up to round-off).
use super::SkinPose;
use crate::fileloader::cooked::MeshAsset;
use glam::Vec3;
use std::collections::HashMap;

struct JointBox {
    index: usize,
    center: Vec3,
    half: Vec3,
}

pub(crate) struct SkinBounds {
    joints: Vec<JointBox>,
    padding: f32,
}

impl SkinBounds {
    pub(crate) fn build(mesh: &MeshAsset) -> Option<Self> {
        let weights = &mesh.binding.as_ref()?.weights;
        let stride = weights.len().checked_div(mesh.vertices.len())?;
        if stride == 0 || weights.len() != stride * mesh.vertices.len() {
            return None;
        }
        // Never size an allocation from an unchecked joint index in a cooked mesh.
        let mut boxes = HashMap::new();
        let mut deviation = 0.0_f64;
        for (v, row) in mesh.vertices.iter().zip(weights.chunks_exact(stride)) {
            let p = Vec3::from_array(v.position);
            if !p.is_finite() {
                return None;
            }
            let mut sum = 0.0_f64;
            for set in row {
                for (joint, w) in set.joints.into_iter().zip(set.weights) {
                    if !w.is_finite() || w < 0.0 {
                        return None;
                    }
                    if w > 0.0 {
                        sum += f64::from(w);
                        let (min, max) = boxes.entry(joint as usize).or_insert((p, p));
                        *min = min.min(p);
                        *max = max.max(p);
                    }
                }
            }
            deviation = deviation.max((sum - 1.0).abs());
        }
        // Include the actual deviation from normalized rows and allow for
        // matrix accumulation across all influence sets in skinning.wesl.
        let padding = deviation as f32 + (32.0 + 8.0 * stride as f32) * f32::EPSILON;
        if padding > 0.01 {
            return None;
        }
        let joints = boxes
            .into_iter()
            .map(|(index, (min, max))| JointBox {
                index,
                center: min * 0.5 + max * 0.5,
                half: max * 0.5 - min * 0.5,
            })
            .collect();
        Some(Self { joints, padding })
    }

    pub(super) fn posed(&self, pose: &SkinPose) -> Option<([f32; 3], [f32; 3])> {
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        let mut magnitude = Vec3::ONE;
        for joint in &self.joints {
            let m = *pose.0.get(joint.index)?;
            let center = (m * joint.center.extend(1.0)).truncate();
            let abs_transform = |v: Vec3| {
                m.x_axis.truncate().abs() * v.x
                    + m.y_axis.truncate().abs() * v.y
                    + m.z_axis.truncate().abs() * v.z
            };
            let half = abs_transform(joint.half);
            // Account for cancellation (e.g. a large inverse-bind translation).
            let scale = abs_transform(joint.center.abs()) + half + m.w_axis.truncate().abs();
            if !center.is_finite() || !scale.is_finite() {
                return None;
            }
            min = min.min(center - half);
            max = max.max(center + half);
            magnitude = magnitude.max(scale);
        }
        min -= magnitude * self.padding;
        max += magnitude * self.padding;
        (min.is_finite() && max.is_finite()).then(|| (min.to_array(), max.to_array()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Binding, Weights};
    use crate::scene::assets::fallback_cube_mesh;
    use glam::{Mat4, Quat};
    use std::sync::Arc;

    #[test]
    fn multiple_weight_sets_negative_scales_and_unreferenced_bones() {
        let mut mesh = fallback_cube_mesh();
        let row = [
            Weights {
                joints: [0, 2, 0, 0],
                weights: [0.25, 0., 0., 0.],
            },
            Weights {
                joints: [1; 4],
                weights: [0.74999994, 0., 0., 0.],
            },
        ];
        mesh.binding = Some(Box::new(Binding {
            weights: mesh.vertices.iter().flat_map(|_| row.clone()).collect(),
            ..Default::default()
        }));
        let pose = SkinPose(Arc::from([
            Mat4::from_scale_rotation_translation(
                Vec3::new(-2., 1., 0.5),
                Quat::from_rotation_z(0.7),
                Vec3::X * 4.,
            ),
            Mat4::from_translation(-Vec3::Y * 5.),
            Mat4::from_translation(Vec3::X * 500.),
        ]));
        let bounds = SkinBounds::build(&mesh).unwrap();
        let (min, max) = bounds.posed(&pose).unwrap();
        assert!(max[0] < 10. && min[1] < -5.);
        for v in mesh.vertices {
            let p = Vec3::from_array(v.position);
            let skinned = pose.0[0].transform_point3(p) * row[0].weights[0]
                + pose.0[1].transform_point3(p) * row[1].weights[0];
            assert!(skinned.cmpge(Vec3::from_array(min)).all());
            assert!(skinned.cmple(Vec3::from_array(max)).all());
        }
    }

    #[test]
    fn unsafe_weight_streams_disable_bounds_instead_of_using_the_bind_pose() {
        let mut mesh = fallback_cube_mesh();
        let weights = vec![
            Weights {
                joints: [0; 4],
                weights: [1., 0., 0., 0.]
            };
            mesh.vertices.len()
        ];
        mesh.binding = Some(Box::new(Binding {
            weights,
            ..Default::default()
        }));
        for bad in [f32::NAN, -0.01, 0., 2.] {
            mesh.binding.as_mut().unwrap().weights[0].weights[0] = bad;
            assert!(SkinBounds::build(&mesh).is_none());
        }
        mesh.binding.as_mut().unwrap().weights.pop();
        assert!(SkinBounds::build(&mesh).is_none());
    }
}
