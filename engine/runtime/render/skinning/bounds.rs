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
    morph_envelopes: Vec<Vec3>,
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
        Some(Self {
            joints,
            padding,
            morph_envelopes: Vec::new(),
        })
    }

    pub(crate) fn with_morph_envelopes(mut self, per_target_max_abs: &[[f32; 3]]) -> Self {
        self.morph_envelopes = per_target_max_abs
            .iter()
            .map(|&v| Vec3::from_array(v).abs())
            .collect();
        self
    }

    #[cfg(test)]
    pub(super) fn posed(&self, pose: &SkinPose) -> Option<([f32; 3], [f32; 3])> {
        self.posed_with_morphs(pose, None)
    }

    pub(super) fn posed_with_morphs(
        &self,
        pose: &SkinPose,
        morph_weights: Option<&[f32]>,
    ) -> Option<([f32; 3], [f32; 3])> {
        let mut morph_pad = Vec3::ZERO;
        if let Some(weights) = morph_weights {
            for (&env, &w) in self.morph_envelopes.iter().zip(weights.iter()) {
                if !w.is_finite() {
                    return None;
                }
                if w != 0.0 {
                    morph_pad += env * w.abs();
                }
            }
            if !morph_pad.is_finite() {
                return None;
            }
        }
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
            let half = abs_transform(joint.half + morph_pad);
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

    #[test]
    fn morph_envelopes_expand_bounds_conservatively_under_rotated_scaled_joint() {
        let mut mesh = fallback_cube_mesh();
        mesh.binding = Some(Box::new(Binding {
            weights: vec![
                Weights {
                    joints: [0; 4],
                    weights: [1., 0., 0., 0.],
                };
                mesh.vertices.len()
            ],
            ..Default::default()
        }));
        let pose = SkinPose(Arc::from([Mat4::from_scale_rotation_translation(
            Vec3::new(1.5, 2.0, 0.75),
            Quat::from_axis_angle(Vec3::new(1.0, 2.0, -0.5).normalize(), 1.1),
            Vec3::new(3.0, -2.0, 1.5),
        )]));

        let base_bounds = SkinBounds::build(&mesh).unwrap();
        let unmorphed = base_bounds.posed(&pose).unwrap();
        assert_eq!(base_bounds.posed_with_morphs(&pose, None), Some(unmorphed));
        assert_eq!(
            base_bounds.posed_with_morphs(&pose, Some(&[1.0])),
            Some(unmorphed)
        );

        let dp = Vec3::new(0.0, 0.5, 0.0);
        let bounds = base_bounds.with_morph_envelopes(&[dp.to_array()]);
        assert_eq!(bounds.posed_with_morphs(&pose, None), Some(unmorphed));
        assert_eq!(bounds.posed_with_morphs(&pose, Some(&[0.0])), Some(unmorphed));
        assert!(bounds.posed_with_morphs(&pose, Some(&[f32::NAN])).is_none());

        let (min_arr, max_arr) = bounds.posed_with_morphs(&pose, Some(&[1.0])).unwrap();
        let min = Vec3::from_array(min_arr);
        let max = Vec3::from_array(max_arr);
        let unmorphed_min = Vec3::from_array(unmorphed.0);
        let unmorphed_max = Vec3::from_array(unmorphed.1);

        let mut any_escaped_unmorphed = false;
        for v in &mesh.vertices {
            let morphed_local = Vec3::from_array(v.position) + dp;
            let skinned = pose.0[0].transform_point3(morphed_local);
            assert!(
                skinned.cmpgt(min).all() && skinned.cmplt(max).all(),
                "morphed vertex {skinned:?} must stay strictly inside expanded bounds ({min:?}, {max:?})"
            );
            if skinned.cmplt(unmorphed_min).any() || skinned.cmpgt(unmorphed_max).any() {
                any_escaped_unmorphed = true;
            }
        }
        assert!(
            any_escaped_unmorphed,
            "test fixture should verify morph displacement actually exceeds unmorphed bounds"
        );
    }
}
