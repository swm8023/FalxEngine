//! Dual-Quaternion Skinning (DQS) math, rigid-matrix palette packing, and CPU
//! reference evaluators matching `engine/assets/shaders/system/skinning.wesl`.

use glam::{Mat3, Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

/// Skinning algorithm selected for a skinned mesh part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkinMode {
    #[default]
    Linear,
    DualQuaternion,
}

/// Unit dual quaternion packed as two `vec4f` values (32 bytes per joint — half
/// the bandwidth of a 64-byte `Mat4`).
///
/// Layout matches `skinning.wesl`:
/// - `real = [qx, qy, qz, qw]`
/// - `dual = [dx, dy, dz, dw]` where `dual = 0.5 * (tx, ty, tz, 0) * real`
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DualQuat {
    pub real: [f32; 4],
    pub dual: [f32; 4],
}

impl DualQuat {
    pub const IDENTITY: Self = Self {
        real: [0.0, 0.0, 0.0, 1.0],
        dual: [0.0, 0.0, 0.0, 0.0],
    };

    /// Constructs a unit dual quaternion from a rotation and translation.
    ///
    /// Preserves the normalized rotation's hemisphere sign so antipodal pairs
    /// `(-real, -dual)` remain representable and `dual = 0.5 * t_q * q`.
    pub fn from_rotation_translation(rotation: Quat, translation: Vec3) -> Self {
        let q = if rotation.is_finite() && rotation.length_squared() > 1e-16 {
            rotation.normalize()
        } else {
            Quat::IDENTITY
        };
        let (qx, qy, qz, qw) = (q.x, q.y, q.z, q.w);
        let (tx, ty, tz) = (translation.x, translation.y, translation.z);
        let dx = 0.5 * (tx * qw + ty * qz - tz * qy);
        let dy = 0.5 * (-tx * qz + ty * qw + tz * qx);
        let dz = 0.5 * (tx * qy - ty * qx + tz * qw);
        let dw = -0.5 * (tx * qx + ty * qy + tz * qz);
        Self {
            real: [qx, qy, qz, qw],
            dual: [dx, dy, dz, dw],
        }
    }

    /// Converts a right-handed unit-scale rigid transform matrix to a `DualQuat`.
    ///
    /// Returns `None` for non-finite, projective, scaled, non-uniform, sheared,
    /// or mirrored (`det <= 0`) matrices so callers fall back safely to LBS.
    pub fn from_rigid_matrix(m: Mat4) -> Option<Self> {
        const TOL: f32 = 1e-2;
        if !m.is_finite() {
            return None;
        }
        if m.x_axis.w.abs() >= TOL
            || m.y_axis.w.abs() >= TOL
            || m.z_axis.w.abs() >= TOL
            || (m.w_axis.w - 1.0).abs() >= TOL
        {
            return None;
        }
        let x = m.x_axis.truncate();
        let y = m.y_axis.truncate();
        let z = m.z_axis.truncate();
        if (x.length() - 1.0).abs() > TOL
            || (y.length() - 1.0).abs() > TOL
            || (z.length() - 1.0).abs() > TOL
        {
            return None;
        }
        if x.dot(y).abs() >= TOL || y.dot(z).abs() >= TOL || z.dot(x).abs() >= TOL {
            return None;
        }
        // Normalize columns after verifying unit length within TOL so glam's
        // debug rotation-axes assertion holds even with small hierarchy drift.
        let rot = Mat3::from_cols(x.normalize(), y.normalize(), z.normalize());
        if rot.determinant() <= 0.0 {
            return None;
        }
        let q = Quat::from_mat3(&rot);
        if !q.is_finite() || q.length_squared() <= 1e-16 {
            return None;
        }
        let q = q.normalize();
        let translation = m.w_axis.truncate();
        Some(Self::from_rotation_translation(q, translation))
    }

    /// Serializes `real[0..4]` followed by `dual[0..4]` as 8 little-endian `f32`s.
    pub fn to_bytes(self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, f) in self.real.into_iter().chain(self.dual).enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
        }
        out
    }

    /// Rotates a direction vector by the unit real quaternion.
    pub fn rotate_vec(self, v: Vec3) -> Vec3 {
        let qr_xyz = Vec3::new(self.real[0], self.real[1], self.real[2]);
        let qr_w = self.real[3];
        v + 2.0 * qr_xyz.cross(qr_xyz.cross(v) + qr_w * v)
    }

    /// Transforms a 3D point by the rotation and translation of this dual quaternion.
    pub fn transform_point(self, p: Vec3) -> Vec3 {
        let qr_xyz = Vec3::new(self.real[0], self.real[1], self.real[2]);
        let qr_w = self.real[3];
        let qd_xyz = Vec3::new(self.dual[0], self.dual[1], self.dual[2]);
        let qd_w = self.dual[3];
        let t = 2.0 * (qd_xyz * qr_w - qr_xyz * qd_w + qr_xyz.cross(qd_xyz));
        self.rotate_vec(p) + t
    }
}

/// Returns `true` iff `palette` is non-empty and every joint matrix is a rigid
/// right-handed unit-scale transform convertible to `DualQuat`.
pub fn can_use_dqs(palette: &[Mat4]) -> bool {
    !palette.is_empty()
        && palette
            .iter()
            .all(|&m| DualQuat::from_rigid_matrix(m).is_some())
}

/// Packs all joint matrices into unit `DualQuat`s, or returns `None` if `palette`
/// is empty or any joint carries non-unit/non-uniform/mirrored/sheared scale.
pub fn pack_dqs_palette(palette: &[Mat4]) -> Option<Vec<DualQuat>> {
    if palette.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(palette.len());
    for &m in palette {
        out.push(DualQuat::from_rigid_matrix(m)?);
    }
    Some(out)
}

#[inline]
fn safe_unit(v: Vec3, fallback: Vec3) -> Vec3 {
    if v.length_squared() > 1e-16 {
        v.normalize()
    } else {
        fallback
    }
}

/// CPU reference Dual-Quaternion Skinning evaluator mirroring `skinning.wesl`.
pub fn dqs_skin_vertex(
    palette: &[DualQuat],
    joints: &[u32],
    weights: &[f32],
    pos: Vec3,
    normal: Vec3,
    tangent: Vec3,
) -> (Vec3, Vec3, Vec3) {
    let mut has_ref = false;
    let mut first_real = Vec4::ZERO;
    let mut q_real = Vec4::ZERO;
    let mut q_dual = Vec4::ZERO;

    for (&joint, &weight) in joints.iter().zip(weights.iter()) {
        if weight <= 0.0 {
            continue;
        }
        let Some(&dq) = palette.get(joint as usize) else {
            continue;
        };
        let qr = Vec4::from_array(dq.real);
        let qd = Vec4::from_array(dq.dual);
        let sign = if !has_ref {
            has_ref = true;
            first_real = qr;
            1.0_f32
        } else if first_real.dot(qr) < 0.0 {
            -1.0_f32
        } else {
            1.0_f32
        };
        let sw = weight * sign;
        q_real += qr * sw;
        q_dual += qd * sw;
    }

    let len_sq = q_real.length_squared();
    if len_sq <= 1e-16 {
        return (pos, normal, tangent);
    }
    let inv_len = 1.0 / len_sq.sqrt();
    q_real *= inv_len;
    q_dual *= inv_len;
    q_dual -= q_real * q_real.dot(q_dual);

    let blended = DualQuat {
        real: q_real.to_array(),
        dual: q_dual.to_array(),
    };
    let out_pos = blended.transform_point(pos);
    let out_nrm = safe_unit(blended.rotate_vec(normal), normal);
    let rot_tan = blended.rotate_vec(tangent);
    let out_tan = safe_unit(rot_tan - out_nrm * rot_tan.dot(out_nrm), tangent);
    (out_pos, out_nrm, out_tan)
}

/// CPU reference Linear Blend Skinning evaluator mirroring `skinning.wesl`.
pub fn lbs_skin_vertex(
    palette: &[Mat4],
    joints: &[u32],
    weights: &[f32],
    pos: Vec3,
    normal: Vec3,
    tangent: Vec3,
) -> (Vec3, Vec3, Vec3) {
    let mut m = Mat4::ZERO;
    let mut any_weight = false;

    for (&joint, &weight) in joints.iter().zip(weights.iter()) {
        if weight == 0.0 {
            continue;
        }
        let Some(&jm) = palette.get(joint as usize) else {
            continue;
        };
        any_weight = true;
        m += jm * weight;
    }

    if !any_weight {
        return (pos, normal, tangent);
    }

    let out_pos = (m * pos.extend(1.0)).truncate();
    let a = m.x_axis.truncate();
    let b = m.y_axis.truncate();
    let c = m.z_axis.truncate();
    let cof = Mat3::from_cols(b.cross(c), c.cross(a), a.cross(b));
    let orientation = if a.dot(cof.x_axis) < 0.0 { -1.0 } else { 1.0 };
    let out_nrm = safe_unit((cof * normal) * orientation, normal);
    let t = Mat3::from_cols(a, b, c) * tangent;
    let out_tan = safe_unit(t - out_nrm * t.dot(out_nrm), tangent);
    (out_pos, out_nrm, out_tan)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dual_quat_matches_rigid_matrix_transform() {
        let cases = [
            (Quat::IDENTITY, Vec3::ZERO),
            (
                Quat::from_axis_angle(Vec3::new(1.0, 2.0, -0.5).normalize(), 0.85),
                Vec3::new(3.5, -1.25, 7.0),
            ),
            (
                Quat::from_axis_angle(Vec3::new(-0.3, 0.7, 0.6).normalize(), 2.95),
                Vec3::new(-12.0, 4.2, -0.8),
            ),
            (
                Quat::from_rotation_x(std::f32::consts::PI)
                    * Quat::from_rotation_y(0.4)
                    * Quat::from_rotation_z(-1.1),
                Vec3::new(0.25, 9.5, -6.75),
            ),
        ];
        let points = [
            Vec3::ZERO,
            Vec3::new(1.0, -2.0, 0.5),
            Vec3::new(-0.4, 3.2, -5.1),
        ];
        let vectors = [
            Vec3::X,
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(0.6, -0.5, 0.6245).normalize(),
        ];

        let mut matrices = Vec::with_capacity(cases.len());
        for (q, t) in cases {
            let m = Mat4::from_rotation_translation(q, t);
            matrices.push(m);
            let dq = DualQuat::from_rigid_matrix(m).expect("rigid matrix must convert to DualQuat");
            let bytes = dq.to_bytes();
            for (idx, expected) in dq.real.into_iter().chain(dq.dual).enumerate() {
                let actual = f32::from_le_bytes(bytes[idx * 4..idx * 4 + 4].try_into().unwrap());
                assert_eq!(actual.to_bits(), expected.to_bits());
            }
            for p in points {
                let expected = m.transform_point3(p);
                let actual = dq.transform_point(p);
                assert!(
                    (actual - expected).length() < 1e-5,
                    "point mismatch: actual={actual:?}, expected={expected:?}"
                );
            }
            for v in vectors {
                let expected = m.transform_vector3(v);
                let actual = dq.rotate_vec(v);
                assert!(
                    (actual - expected).length() < 1e-5,
                    "vector mismatch: actual={actual:?}, expected={expected:?}"
                );
            }
        }

        assert!(can_use_dqs(&matrices));
        assert_eq!(pack_dqs_palette(&matrices).unwrap().len(), matrices.len());
        assert!(!can_use_dqs(&[]));
        assert!(pack_dqs_palette(&[]).is_none());
        assert_eq!(
            DualQuat::IDENTITY.transform_point(Vec3::new(1.0, 2.0, 3.0)),
            Vec3::new(1.0, 2.0, 3.0)
        );
    }

    #[test]
    fn forearm_150_deg_twist_preserves_volume_over_lbs() {
        let twist_rad = 150.0_f32.to_radians();
        let mats = [Mat4::IDENTITY, Mat4::from_rotation_x(twist_rad)];
        let dqs = pack_dqs_palette(&mats).expect("rigid twist palette must pack cleanly");
        let joints = [0u32, 1u32];
        let weights = [0.5_f32, 0.5_f32];

        for step in 0..16 {
            let angle = (step as f32) * std::f32::consts::TAU / 16.0;
            let (s, c) = angle.sin_cos();
            let pos = Vec3::new(0.5, c, s);
            let normal = Vec3::new(0.0, c, s);
            let tangent = Vec3::new(0.0, -s, c);

            let (lbs_pos, _, _) = lbs_skin_vertex(&mats, &joints, &weights, pos, normal, tangent);
            let lbs_radius = Vec3::new(0.0, lbs_pos.y, lbs_pos.z).length();
            let expected_lbs_radius = (twist_rad * 0.5).cos();
            assert!(
                (lbs_radius - expected_lbs_radius).abs() < 1e-4,
                "expected LBS candy-wrapper collapse to cos(75 deg)={expected_lbs_radius}, got {lbs_radius}"
            );

            let (dqs_pos, dqs_nrm, dqs_tan) =
                dqs_skin_vertex(&dqs, &joints, &weights, pos, normal, tangent);
            let dqs_radius = Vec3::new(0.0, dqs_pos.y, dqs_pos.z).length();
            assert!(
                dqs_radius >= 0.99,
                "DQS must preserve forearm cross-section radius (>= 0.99), got {dqs_radius}"
            );
            assert!(
                (dqs_nrm.length() - 1.0).abs() < 1e-5,
                "DQS normal must remain unit length, got {}",
                dqs_nrm.length()
            );
            assert!(
                (dqs_tan.length() - 1.0).abs() < 1e-5,
                "DQS tangent must remain unit length, got {}",
                dqs_tan.length()
            );
            assert!(
                dqs_nrm.dot(dqs_tan).abs() < 1e-5,
                "DQS normal and tangent must remain orthogonal, dot={}",
                dqs_nrm.dot(dqs_tan)
            );
        }
    }

    #[test]
    fn antipodal_sign_flipped_joints_have_no_tearing() {
        let q0 = Quat::from_axis_angle(Vec3::new(0.2, 0.9, -0.3).normalize(), 0.7);
        let t0 = Vec3::new(1.5, -0.4, 2.2);
        let q1 = Quat::from_axis_angle(Vec3::new(-0.5, 0.6, 0.6).normalize(), 1.4);
        let t1 = Vec3::new(-0.8, 2.1, -1.3);

        let dq0 = DualQuat::from_rotation_translation(q0, t0);
        let dq1 = DualQuat::from_rotation_translation(q1, t1);
        let dq1_neg = DualQuat::from_rotation_translation(-q1, t1);
        let dq0_neg = DualQuat::from_rotation_translation(-q0, t0);

        let joints = [0u32, 1u32];
        let weights = [0.6_f32, 0.4_f32];
        let pos = Vec3::new(0.3, -0.7, 1.1);
        let normal = Vec3::new(0.3, 0.8, -0.5).normalize();
        let raw_tan = Vec3::new(1.0, 0.1, 0.4);
        let tangent = (raw_tan - normal * raw_tan.dot(normal)).normalize();

        let (p_ref, n_ref, t_ref) =
            dqs_skin_vertex(&[dq0, dq1], &joints, &weights, pos, normal, tangent);
        for alt in [[dq0, dq1_neg], [dq0_neg, dq1], [dq0_neg, dq1_neg]] {
            let (p, n, t) = dqs_skin_vertex(&alt, &joints, &weights, pos, normal, tangent);
            assert!(
                (p - p_ref).length() < 1e-5,
                "antipodal flip caused position tearing: {p:?} vs {p_ref:?}"
            );
            assert!(
                (n - n_ref).length() < 1e-5,
                "antipodal flip caused normal tearing: {n:?} vs {n_ref:?}"
            );
            assert!(
                (t - t_ref).length() < 1e-5,
                "antipodal flip caused tangent tearing: {t:?} vs {t_ref:?}"
            );
        }
    }

    #[test]
    fn non_uniform_and_mirrored_scale_triggers_safe_lbs_fallback() {
        let rigid = Mat4::from_rotation_translation(
            Quat::from_rotation_y(0.6),
            Vec3::new(1.0, 2.0, -3.0),
        );
        let non_uniform = Mat4::from_scale(Vec3::new(2.0, 1.0, 1.0));
        let mirrored = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
        let uniform_scaled = Mat4::from_scale(Vec3::splat(1.25));
        let sheared = Mat4::from_cols(
            Vec4::new(1.0, 0.0, 0.0, 0.0),
            Vec4::new(0.2, (1.0_f32 - 0.04).sqrt(), 0.0, 0.0),
            Vec4::new(0.0, 0.0, 1.0, 0.0),
            Vec4::new(0.0, 0.0, 0.0, 1.0),
        );

        assert!(DualQuat::from_rigid_matrix(rigid).is_some());
        for bad in [non_uniform, mirrored, uniform_scaled, sheared, Mat4::NAN] {
            assert!(
                DualQuat::from_rigid_matrix(bad).is_none(),
                "matrix must reject DQS and trigger LBS fallback: {bad:?}"
            );
            let mixed = [rigid, bad];
            assert!(!can_use_dqs(&mixed));
            assert!(pack_dqs_palette(&mixed).is_none());
        }
    }
}
