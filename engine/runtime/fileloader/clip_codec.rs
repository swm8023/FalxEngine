//! Pure-Rust `FLXANM02` quantized animation clip codec and O(1) keyframe sampling cursor.
//!
//! Produces identical byte output and sampled poses across Windows, WebGPU/Wasm, and Android.

use super::cooked::{
    AnimationClipAsset, MAX_COOKED_ENTRY, MAX_TRACKS, TrackProperty, TransformTrack,
};
use crate::{
    foundation::{
        Error, Result,
        binary::{Reader, Writer},
        ensure,
    },
    rig::{Interpolation, Node, Rig},
};
use glam::{Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const ANIMATION_V2_MAGIC: &[u8; 8] = b"FLXANM02";
pub const ANIMATION_V2_VERSION: u32 = 1;

const MAX_KEYS_PER_TRACK: usize = 100_000;
const MAX_U16_TIME_DURATION: f32 = 60.0;
const QUAT48_MAX_SIGNED: i32 = 16_383;
const QUAT48_SCALE: f32 = 16_383.0;
const INV_QUAT48_SCALE: f32 = 1.0 / 16_383.0;
const U16_MAX_F32: f32 = 65_535.0;
const INV_U16_MAX_F32: f32 = 1.0 / 65_535.0;
const MAX_ROT_SEGMENT_DEG: f32 = 150.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompressionTier {
    Lossless,
    High,
    #[default]
    Standard,
    Compact,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CompressionStats {
    pub uncompressed_bytes: usize,
    pub compressed_bytes: usize,
    pub ratio: f32,
    pub max_position_error: f32,
    pub max_rotation_error_deg: f32,
    pub max_scale_error: f32,
    pub tracks_original: usize,
    pub tracks_kept: usize,
    pub tracks_constant: usize,
    pub tracks_stripped: usize,
    pub keyframes_original: usize,
    pub keyframes_kept: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TimeEncoding {
    U16Normalized = 0,
    F32 = 1,
}

/// Per-track payload layout inside [`CompressedClip`].
///
/// - `times_offset` indexes `times_u16` (for [`TimeEncoding::U16Normalized`]) or `times_f32`
///   (for [`TimeEncoding::F32`]) with length `key_count`.
/// - `QuantizedRot48::data_offset` is a byte offset into `rot48_bytes` (`key_count * 6` bytes).
/// - `QuantizedVec3_16::data_offset` is an element index into `vec3_u16` (`key_count * 3` items).
/// - `RawVec4::data_offset` is an element index into `raw_vec4` (`key_count * stride` items, where
///   `stride` is 3 for [`Interpolation::Cubic`] and 1 otherwise).
#[derive(Clone, Debug, PartialEq)]
pub enum TrackEncoding {
    Constant([f32; 4]),
    QuantizedRot48 {
        time_fmt: TimeEncoding,
        times_offset: u32,
        key_count: u32,
        data_offset: u32,
    },
    QuantizedVec3_16 {
        min: [f32; 3],
        extent: [f32; 3],
        time_fmt: TimeEncoding,
        times_offset: u32,
        key_count: u32,
        data_offset: u32,
    },
    RawVec4 {
        time_fmt: TimeEncoding,
        times_offset: u32,
        key_count: u32,
        data_offset: u32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompressedTrackHeader {
    pub target_node: String,
    pub node_index: Option<u32>,
    pub property: TrackProperty,
    pub interpolation: Interpolation,
    pub encoding: TrackEncoding,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CompressedClip {
    pub name: String,
    pub duration: f32,
    pub looping: bool,
    pub tier: CompressionTier,
    pub tracks: Vec<CompressedTrackHeader>,
    pub times_u16: Vec<u16>,
    pub times_f32: Vec<f32>,
    pub rot48_bytes: Vec<u8>,
    pub vec3_u16: Vec<u16>,
    pub raw_vec4: Vec<[f32; 4]>,
}

#[derive(Clone, Debug, Default)]
pub struct SampleCursor {
    track_keys: Vec<u32>,
}

#[derive(Clone, Copy, Debug)]
struct TierTolerance {
    pos: f32,
    rot_deg: f32,
    scale: f32,
    euler: f32,
}

impl TierTolerance {
    fn for_tier(tier: CompressionTier) -> Self {
        match tier {
            CompressionTier::Lossless => Self {
                pos: 1e-5,
                rot_deg: 1e-3,
                scale: 1e-5,
                euler: 1e-5,
            },
            CompressionTier::High => Self {
                pos: 0.00025,
                rot_deg: 0.025,
                scale: 0.00025,
                euler: 0.00025,
            },
            CompressionTier::Standard => Self {
                pos: 0.0005,
                rot_deg: 0.05,
                scale: 0.0005,
                euler: 0.0005,
            },
            CompressionTier::Compact => Self {
                pos: 0.002,
                rot_deg: 0.15,
                scale: 0.002,
                euler: 0.002,
            },
        }
    }

    fn for_property(self, property: TrackProperty) -> f32 {
        match property {
            TrackProperty::Translation => self.pos,
            TrackProperty::RotationQuat => self.rot_deg,
            TrackProperty::Scale | TrackProperty::MorphWeight => self.scale,
            TrackProperty::RotationEuler => self.euler,
        }
    }
}

fn tier_to_u8(tier: CompressionTier) -> u8 {
    match tier {
        CompressionTier::Lossless => 0,
        CompressionTier::High => 1,
        CompressionTier::Standard => 2,
        CompressionTier::Compact => 3,
    }
}

fn tier_from_u8(v: u8) -> Result<CompressionTier> {
    match v {
        0 => Ok(CompressionTier::Lossless),
        1 => Ok(CompressionTier::High),
        2 => Ok(CompressionTier::Standard),
        3 => Ok(CompressionTier::Compact),
        _ => Err(Error(format!("invalid compression tier {v}"))),
    }
}

fn time_encoding_from_u8(v: u8) -> Result<TimeEncoding> {
    match v {
        0 => Ok(TimeEncoding::U16Normalized),
        1 => Ok(TimeEncoding::F32),
        _ => Err(Error(format!("invalid time encoding {v}"))),
    }
}

fn track_property_from_u8(v: u8) -> Result<TrackProperty> {
    match v {
        0 => Ok(TrackProperty::Translation),
        1 => Ok(TrackProperty::RotationEuler),
        2 => Ok(TrackProperty::RotationQuat),
        3 => Ok(TrackProperty::Scale),
        4 => Ok(TrackProperty::MorphWeight),
        _ => Err(Error("invalid animation track property".into())),
    }
}

fn interpolation_to_u8(interp: Interpolation) -> u8 {
    match interp {
        Interpolation::Linear => 0,
        Interpolation::Step => 1,
        Interpolation::Cubic => 2,
    }
}

fn interpolation_from_u8(v: u8) -> Result<Interpolation> {
    match v {
        0 => Ok(Interpolation::Linear),
        1 => Ok(Interpolation::Step),
        2 => Ok(Interpolation::Cubic),
        _ => Err(Error("invalid interpolation".into())),
    }
}

#[inline]
fn safe_normalize_quat(v: [f32; 4]) -> Quat {
    let q = Quat::from_array(v);
    let len_sq = q.length_squared();
    if len_sq.is_finite() && len_sq > 1e-20 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

/// Double-cover-safe angular distance between two quaternions in degrees, using Kahan's
/// `atan2` formula in `f64` to preserve precision for sub-0.01 degree differences.
#[inline]
fn quat_angle_deg(a: Quat, b: Quat) -> f32 {
    let qa = safe_normalize_quat(a.to_array()).to_array();
    let qb = safe_normalize_quat(b.to_array()).to_array();
    let dot = qa[0] as f64 * qb[0] as f64
        + qa[1] as f64 * qb[1] as f64
        + qa[2] as f64 * qb[2] as f64
        + qa[3] as f64 * qb[3] as f64;
    let sign = if dot < 0.0 { -1.0 } else { 1.0 };
    let dx = qa[0] as f64 - sign * qb[0] as f64;
    let dy = qa[1] as f64 - sign * qb[1] as f64;
    let dz = qa[2] as f64 - sign * qb[2] as f64;
    let dw = qa[3] as f64 - sign * qb[3] as f64;
    let diff = (dx * dx + dy * dy + dz * dz + dw * dw).sqrt();
    let sx = qa[0] as f64 + sign * qb[0] as f64;
    let sy = qa[1] as f64 + sign * qb[1] as f64;
    let sz = qa[2] as f64 + sign * qb[2] as f64;
    let sw = qa[3] as f64 + sign * qb[3] as f64;
    let sum = (sx * sx + sy * sy + sz * sz + sw * sw).sqrt();
    (4.0 * diff.atan2(sum)).to_degrees() as f32
}

#[inline]
fn value_error(property: TrackProperty, a: [f32; 4], b: [f32; 4]) -> f32 {
    match property {
        TrackProperty::RotationQuat => quat_angle_deg(Quat::from_array(a), Quat::from_array(b)),
        TrackProperty::MorphWeight => (a[0] - b[0]).abs(),
        TrackProperty::Translation | TrackProperty::Scale | TrackProperty::RotationEuler => {
            let va = Vec3::new(a[0], a[1], a[2]);
            let vb = Vec3::new(b[0], b[1], b[2]);
            va.distance(vb).max((a[3] - b[3]).abs())
        }
    }
}

/// Encodes a unit quaternion into 48 bits (6 bytes little-endian) using Smallest-Three encoding:
/// 2-bit omitted largest-component index + 3 × 15-bit signed quantized values in `[-16383, 16383]`
/// spanning `[-FRAC_1_SQRT_2, FRAC_1_SQRT_2]`.
pub fn pack_quat48(q: Quat) -> [u8; 6] {
    let q_norm = safe_normalize_quat(q.to_array());
    let mut arr = q_norm.to_array();
    let mut largest = 0usize;
    let mut max_abs = arr[0].abs();
    for (idx, &v) in arr.iter().enumerate().skip(1) {
        let a = v.abs();
        if a > max_abs {
            max_abs = a;
            largest = idx;
        }
    }
    if arr[largest] < 0.0 {
        for v in &mut arr {
            *v = -*v;
        }
    }

    let rem = match largest {
        0 => [arr[1], arr[2], arr[3]],
        1 => [arr[0], arr[2], arr[3]],
        2 => [arr[0], arr[1], arr[3]],
        _ => [arr[0], arr[1], arr[2]],
    };
    let inv_range = QUAT48_SCALE / std::f32::consts::FRAC_1_SQRT_2;
    let bounds: [(i32, i32); 3] = rem.map(|c| {
        let f = (c * inv_range).clamp(-QUAT48_SCALE, QUAT48_SCALE);
        let lo = (f.floor() as i32).clamp(-QUAT48_MAX_SIGNED, QUAT48_MAX_SIGNED);
        let hi = (f.ceil() as i32).clamp(-QUAT48_MAX_SIGNED, QUAT48_MAX_SIGNED);
        (lo, hi)
    });

    // Search the surrounding lattice corners (at most 8) so rounding errors cancel in the
    // reconstructed omitted component instead of stacking constructively.
    let mut best = [
        (rem[0] * inv_range).round().clamp(-QUAT48_SCALE, QUAT48_SCALE) as i32,
        (rem[1] * inv_range).round().clamp(-QUAT48_SCALE, QUAT48_SCALE) as i32,
        (rem[2] * inv_range).round().clamp(-QUAT48_SCALE, QUAT48_SCALE) as i32,
    ];
    let mut best_err_sq = f32::INFINITY;

    let candidates = |pair: (i32, i32)| -> ([i32; 2], usize) {
        if pair.0 == pair.1 {
            ([pair.0, pair.0], 1)
        } else {
            ([pair.0, pair.1], 2)
        }
    };
    let (c0, n0) = candidates(bounds[0]);
    let (c1, n1) = candidates(bounds[1]);
    let (c2, n2) = candidates(bounds[2]);

    for &q0 in &c0[..n0] {
        let a = (q0 as f32 * INV_QUAT48_SCALE) * std::f32::consts::FRAC_1_SQRT_2;
        for &q1 in &c1[..n1] {
            let b = (q1 as f32 * INV_QUAT48_SCALE) * std::f32::consts::FRAC_1_SQRT_2;
            for &q2 in &c2[..n2] {
                let c = (q2 as f32 * INV_QUAT48_SCALE) * std::f32::consts::FRAC_1_SQRT_2;
                let omitted = (1.0 - (a * a + b * b + c * c)).max(0.0).sqrt();
                let cand = match largest {
                    0 => [omitted, a, b, c],
                    1 => [a, omitted, b, c],
                    2 => [a, b, omitted, c],
                    _ => [a, b, c, omitted],
                };
                let norm = Quat::from_array(cand).normalize().to_array();
                let d0 = norm[0] - arr[0];
                let d1 = norm[1] - arr[1];
                let d2 = norm[2] - arr[2];
                let d3 = norm[3] - arr[3];
                let err_sq = d0 * d0 + d1 * d1 + d2 * d2 + d3 * d3;
                if err_sq < best_err_sq {
                    best_err_sq = err_sq;
                    best = [q0, q1, q2];
                }
            }
        }
    }

    let u0 = (best[0] + QUAT48_MAX_SIGNED) as u64;
    let u1 = (best[1] + QUAT48_MAX_SIGNED) as u64;
    let u2 = (best[2] + QUAT48_MAX_SIGNED) as u64;
    let bits = (largest as u64) | (u0 << 2) | (u1 << 17) | (u2 << 32);
    let le = bits.to_le_bytes();
    [le[0], le[1], le[2], le[3], le[4], le[5]]
}

/// Decodes a 48-bit Smallest-Three quaternion back into a normalized [`Quat`].
pub fn unpack_quat48(bytes: [u8; 6]) -> Quat {
    let bits = u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], 0, 0,
    ]);
    let largest = (bits & 0x3) as usize;
    let decode = |shift: u32| -> f32 {
        let raw = ((bits >> shift) & 0x7FFF) as i32;
        let signed = (raw - QUAT48_MAX_SIGNED).clamp(-QUAT48_MAX_SIGNED, QUAT48_MAX_SIGNED);
        (signed as f32 * INV_QUAT48_SCALE) * std::f32::consts::FRAC_1_SQRT_2
    };
    let a = decode(2);
    let b = decode(17);
    let c = decode(32);
    let omitted = (1.0 - (a * a + b * b + c * c)).max(0.0).sqrt();
    let arr = match largest {
        0 => [omitted, a, b, c],
        1 => [a, omitted, b, c],
        2 => [a, b, omitted, c],
        _ => [a, b, c, omitted],
    };
    safe_normalize_quat(arr)
}

#[inline]
fn unpack_quat48_at(bytes: &[u8], offset: usize) -> Quat {
    unpack_quat48([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
        bytes[offset + 4],
        bytes[offset + 5],
    ])
}

#[inline]
fn unpack_vec3_16_at(buf: &[u16], offset: usize, min: [f32; 3], extent: [f32; 3]) -> Vec3 {
    Vec3::new(
        min[0] + (buf[offset] as f32 * INV_U16_MAX_F32) * extent[0],
        min[1] + (buf[offset + 1] as f32 * INV_U16_MAX_F32) * extent[1],
        min[2] + (buf[offset + 2] as f32 * INV_U16_MAX_F32) * extent[2],
    )
}

#[inline]
fn quantize_time_u16(time: f32, duration: f32) -> u16 {
    ((time / duration).clamp(0.0, 1.0) * U16_MAX_F32).round() as u16
}

#[inline]
fn dequantize_time_u16(q: u16, duration: f32) -> f32 {
    (q as f32 * INV_U16_MAX_F32) * duration
}

fn find_key_f32(times: &[f32], time: f32, cursor: Option<&mut u32>) -> usize {
    let n = times.len();
    if n <= 1 {
        if let Some(c) = cursor {
            *c = 0;
        }
        return 0;
    }
    let Some(c) = cursor else {
        return times.partition_point(|&x| x <= time).saturating_sub(1);
    };
    let last = (*c as usize).min(n - 1);
    if last + 1 < n && (times[last]..times[last + 1]).contains(&time) {
        return last;
    }
    let next = last + 1;
    if next + 1 < n && (times[next]..times[next + 1]).contains(&time) {
        *c = next as u32;
        return next;
    }
    if next == n - 1 && time >= times[n - 1] {
        *c = (n - 1) as u32;
        return n - 1;
    }
    if last == 0 && time < times[0] {
        return 0;
    }
    if last == n - 1 && time >= times[n - 1] {
        return n - 1;
    }
    let i = times.partition_point(|&x| x <= time).saturating_sub(1);
    *c = i as u32;
    i
}

fn find_key_u16(times: &[u16], duration: f32, time: f32, cursor: Option<&mut u32>) -> usize {
    let n = times.len();
    if n <= 1 {
        if let Some(c) = cursor {
            *c = 0;
        }
        return 0;
    }
    let t_at = |k: usize| dequantize_time_u16(times[k], duration);
    let Some(c) = cursor else {
        return times
            .partition_point(|&q| dequantize_time_u16(q, duration) <= time)
            .saturating_sub(1);
    };
    let last = (*c as usize).min(n - 1);
    if last + 1 < n && (t_at(last)..t_at(last + 1)).contains(&time) {
        return last;
    }
    let next = last + 1;
    if next + 1 < n && (t_at(next)..t_at(next + 1)).contains(&time) {
        *c = next as u32;
        return next;
    }
    if next == n - 1 && time >= t_at(n - 1) {
        *c = (n - 1) as u32;
        return n - 1;
    }
    if last == 0 && time < t_at(0) {
        return 0;
    }
    if last == n - 1 && time >= t_at(n - 1) {
        return n - 1;
    }
    let i = times
        .partition_point(|&q| dequantize_time_u16(q, duration) <= time)
        .saturating_sub(1);
    *c = i as u32;
    i
}

fn resolve_rig_node<'a>(
    rig: &'a Rig,
    target_node: &str,
    node_index: Option<u32>,
) -> Option<&'a Node> {
    let leaf = target_node.rsplit('/').next().unwrap_or(target_node);
    if let Some(idx) = node_index
        && let Some(node) = rig.nodes.get(idx as usize)
        && (target_node.is_empty() || node.name == leaf)
    {
        return Some(node);
    }
    if target_node.is_empty() {
        return None;
    }
    if let Some((path, name)) = target_node.rsplit_once('/') {
        let mut matched = None;
        for (i, node) in rig.nodes.iter().enumerate() {
            if node.name != name {
                continue;
            }
            let mut parent = node.parent;
            let mut steps = 0usize;
            let mut ok = true;
            for part in path.rsplit('/') {
                steps += 1;
                if steps > rig.nodes.len() {
                    ok = false;
                    break;
                }
                let Some(p) = parent else {
                    ok = false;
                    break;
                };
                let Some(pnode) = rig.nodes.get(p) else {
                    ok = false;
                    break;
                };
                if pnode.name != part {
                    ok = false;
                    break;
                }
                parent = pnode.parent;
            }
            if ok && parent.is_none() {
                if matched.is_some() {
                    return None;
                }
                matched = Some(&rig.nodes[i]);
            }
        }
        return matched;
    }
    let mut matched = None;
    for node in &rig.nodes {
        if node.name == target_node {
            if matched.is_some() {
                return None;
            }
            matched = Some(node);
        }
    }
    matched
}

fn rest_value_for_property(node: &Node, property: TrackProperty) -> Option<[f32; 4]> {
    match property {
        TrackProperty::Translation => Some([
            node.translation[0],
            node.translation[1],
            node.translation[2],
            0.0,
        ]),
        TrackProperty::RotationQuat => Some(safe_normalize_quat(node.rotation).to_array()),
        TrackProperty::Scale => Some([node.scale[0], node.scale[1], node.scale[2], 0.0]),
        TrackProperty::RotationEuler | TrackProperty::MorphWeight => None,
    }
}

fn canonical_key_value(property: TrackProperty, v: [f32; 4]) -> [f32; 4] {
    if property == TrackProperty::RotationQuat {
        safe_normalize_quat(v).to_array()
    } else {
        v
    }
}

fn interpolate_linear(property: TrackProperty, a: [f32; 4], b: [f32; 4], u: f32) -> [f32; 4] {
    if property == TrackProperty::RotationQuat {
        safe_normalize_quat(a)
            .slerp(safe_normalize_quat(b), u)
            .normalize()
            .to_array()
    } else {
        Vec4::from_array(a).lerp(Vec4::from_array(b), u).to_array()
    }
}

fn sample_raw_keys(
    times: &[f32],
    values: &[[f32; 4]],
    property: TrackProperty,
    interpolation: Interpolation,
    t: f32,
) -> [f32; 4] {
    let i = times.partition_point(|&x| x <= t).saturating_sub(1);
    let j = (i + 1).min(times.len() - 1);
    let dt = times[j] - times[i];
    let u = if dt > 0.0 {
        ((t - times[i]) / dt).clamp(0.0, 1.0)
    } else {
        0.0
    };
    match interpolation {
        Interpolation::Step => canonical_key_value(property, values[i]),
        Interpolation::Linear => interpolate_linear(property, values[i], values[j], u),
        Interpolation::Cubic => {
            let u2 = u * u;
            let u3 = u2 * u;
            let v = |k: usize| Vec4::from_array(values[k]);
            let res = v(3 * i + 1) * (2.0 * u3 - 3.0 * u2 + 1.0)
                + v(3 * i + 2) * ((u3 - 2.0 * u2 + u) * dt)
                + v(3 * j + 1) * (3.0 * u2 - 2.0 * u3)
                + v(3 * j) * ((u3 - u2) * dt);
            canonical_key_value(property, res.to_array())
        }
    }
}

/// Iterative Ramer-Douglas-Peucker keyframe reduction for `Linear` tracks.
fn rdp_reduce_linear(
    times: &[f32],
    values: &[[f32; 4]],
    property: TrackProperty,
    tol: f32,
) -> (Vec<f32>, Vec<[f32; 4]>) {
    let n = times.len();
    if n <= 2 {
        return (
            times.to_vec(),
            values
                .iter()
                .map(|&v| canonical_key_value(property, v))
                .collect(),
        );
    }

    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;

    let mut stack = vec![(0usize, n - 1)];
    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let t0 = times[start];
        let t1 = times[end];
        let dt = t1 - t0;
        let v0 = canonical_key_value(property, values[start]);
        let v1 = canonical_key_value(property, values[end]);

        let force_split = property == TrackProperty::RotationQuat
            && quat_angle_deg(Quat::from_array(v0), Quat::from_array(v1)) > MAX_ROT_SEGMENT_DEG;

        let mut worst_idx = start + (end - start) / 2;
        let mut worst_err = -1.0_f32;
        for m in (start + 1)..end {
            let u = if dt > 0.0 {
                ((times[m] - t0) / dt).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let approx = interpolate_linear(property, v0, v1, u);
            let err = value_error(property, approx, values[m]);
            if err > worst_err {
                worst_err = err;
                worst_idx = m;
            }
        }

        if worst_err > tol {
            keep[worst_idx] = true;
            stack.push((worst_idx, end));
            stack.push((start, worst_idx));
        } else if force_split {
            let mid = start + (end - start) / 2;
            keep[mid] = true;
            stack.push((mid, end));
            stack.push((start, mid));
        }
    }

    let mut out_times = Vec::new();
    let mut out_values = Vec::new();
    for (idx, &flag) in keep.iter().enumerate() {
        if flag {
            out_times.push(times[idx]);
            out_values.push(canonical_key_value(property, values[idx]));
        }
    }
    (out_times, out_values)
}

fn try_quantize_times_u16(
    times: &[f32],
    values: &[[f32; 4]],
    track: &TransformTrack,
    duration: f32,
    tier: CompressionTier,
    tol: f32,
) -> Option<Vec<u16>> {
    if tier == CompressionTier::Lossless
        || track.interpolation == Interpolation::Cubic
        || duration <= 0.0
        || duration > MAX_U16_TIME_DURATION
    {
        return None;
    }
    if times.iter().any(|&t| !(0.0..=duration).contains(&t)) {
        return None;
    }
    let q_times: Vec<u16> = times
        .iter()
        .map(|&t| quantize_time_u16(t, duration))
        .collect();
    let strict = track.node_index.is_some();
    let monotonic = q_times
        .windows(2)
        .all(|w| if strict { w[0] < w[1] } else { w[0] <= w[1] });
    if !monotonic {
        return None;
    }

    let deq_times: Vec<f32> = q_times
        .iter()
        .map(|&q| dequantize_time_u16(q, duration))
        .collect();

    match track.interpolation {
        Interpolation::Step => {
            for (k, (&t_orig, &t_q)) in times.iter().zip(&deq_times).enumerate() {
                if k > 0
                    && value_error(track.property, values[k - 1], values[k]) > tol
                    && (t_q - t_orig).abs() > 1e-6
                {
                    return None;
                }
                let sampled =
                    sample_raw_keys(&deq_times, values, track.property, Interpolation::Step, t_orig);
                if value_error(track.property, sampled, values[k]) > tol {
                    return None;
                }
            }
        }
        Interpolation::Linear => {
            let time_tol = tol * 0.5;
            for (k, &t_orig) in times.iter().enumerate() {
                let sampled = sample_raw_keys(
                    &deq_times,
                    values,
                    track.property,
                    Interpolation::Linear,
                    t_orig,
                );
                if value_error(track.property, sampled, values[k]) > time_tol {
                    return None;
                }
            }
        }
        Interpolation::Cubic => return None,
    }

    Some(q_times)
}

fn try_pack_vec3_16(values: &[[f32; 4]], tol: f32) -> Option<([f32; 3], [f32; 3], Vec<u16>)> {
    if values.iter().any(|v| v[3].abs() > 1e-6) {
        return None;
    }
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for v in values {
        for ((mn, mx), &val) in min.iter_mut().zip(&mut max).zip(&v[..3]) {
            *mn = mn.min(val);
            *mx = mx.max(val);
        }
    }
    let mut extent = [0.0_f32; 3];
    for ((e_slot, &mn), &mx) in extent.iter_mut().zip(&min).zip(&max) {
        let e = mx - mn;
        if !e.is_finite() {
            return None;
        }
        *e_slot = e.max(0.0);
    }

    let mut packed = Vec::with_capacity(values.len() * 3);
    for v in values {
        let q = [0, 1, 2].map(|axis| {
            if extent[axis] > 0.0 {
                (((v[axis] - min[axis]) / extent[axis]).clamp(0.0, 1.0) * U16_MAX_F32).round()
                    as u16
            } else {
                0
            }
        });
        let dec = Vec3::new(
            min[0] + (q[0] as f32 * INV_U16_MAX_F32) * extent[0],
            min[1] + (q[1] as f32 * INV_U16_MAX_F32) * extent[1],
            min[2] + (q[2] as f32 * INV_U16_MAX_F32) * extent[2],
        );
        if dec.distance(Vec3::new(v[0], v[1], v[2])) > tol {
            return None;
        }
        packed.extend_from_slice(&q);
    }
    Some((min, extent, packed))
}

struct TimePool {
    times_u16: Vec<u16>,
    times_f32: Vec<f32>,
    u16_dedup: BTreeMap<Vec<u16>, u32>,
    f32_dedup: BTreeMap<Vec<u32>, u32>,
}

impl TimePool {
    fn new() -> Self {
        Self {
            times_u16: Vec::new(),
            times_f32: Vec::new(),
            u16_dedup: BTreeMap::new(),
            f32_dedup: BTreeMap::new(),
        }
    }

    fn intern_u16(&mut self, slice: Vec<u16>) -> Result<u32> {
        if let Some(&offset) = self.u16_dedup.get(&slice) {
            return Ok(offset);
        }
        let offset = u32::try_from(self.times_u16.len())
            .map_err(|_| Error("compressed u16 time buffer overflow".into()))?;
        self.times_u16.extend_from_slice(&slice);
        self.u16_dedup.insert(slice, offset);
        Ok(offset)
    }

    fn intern_f32(&mut self, slice: &[f32]) -> Result<u32> {
        let key: Vec<u32> = slice.iter().map(|t| t.to_bits()).collect();
        if let Some(&offset) = self.f32_dedup.get(&key) {
            return Ok(offset);
        }
        let offset = u32::try_from(self.times_f32.len())
            .map_err(|_| Error("compressed f32 time buffer overflow".into()))?;
        self.times_f32.extend_from_slice(slice);
        self.f32_dedup.insert(key, offset);
        Ok(offset)
    }
}

enum TrackSourceMap {
    Kept(usize),
    Stripped([f32; 4]),
}

/// Compresses an uncompressed [`AnimationClipAsset`] into a quantized `FLXANM02` [`CompressedClip`]
/// and measures exact size, ratio, and worst-case reconstruction error across all original keyframes
/// and midpoints.
pub fn compress_clip(
    clip: &AnimationClipAsset,
    tier: CompressionTier,
    rest_rig: Option<&Rig>,
) -> Result<(CompressedClip, CompressionStats)> {
    let unpacked;
    let clip = if clip.compressed.is_some() {
        unpacked = clip.to_uncompressed();
        &unpacked
    } else {
        clip
    };
    clip.validate()?;
    let uncompressed_bytes = clip.encode()?.len();
    let tolerances = TierTolerance::for_tier(tier);

    let mut time_pool = TimePool::new();
    let mut tracks = Vec::with_capacity(clip.tracks.len());
    let mut rot48_bytes = Vec::new();
    let mut vec3_u16 = Vec::new();
    let mut raw_vec4 = Vec::new();
    let mut source_map = Vec::with_capacity(clip.tracks.len());

    let mut stats = CompressionStats {
        uncompressed_bytes,
        tracks_original: clip.tracks.len(),
        ..Default::default()
    };

    for track in &clip.tracks {
        stats.keyframes_original += track.times.len();
        let tol = tolerances.for_property(track.property);

        // Cubic tracks always stay RawVec4 + F32 to preserve tangent continuity losslessly.
        if track.interpolation == Interpolation::Cubic {
            let times_offset = time_pool.intern_f32(&track.times)?;
            let data_offset = u32::try_from(raw_vec4.len())
                .map_err(|_| Error("compressed raw_vec4 buffer overflow".into()))?;
            raw_vec4.extend_from_slice(&track.values);
            let kept_idx = tracks.len();
            tracks.push(CompressedTrackHeader {
                target_node: track.target_node.clone(),
                node_index: track.node_index,
                property: track.property,
                interpolation: track.interpolation,
                encoding: TrackEncoding::RawVec4 {
                    time_fmt: TimeEncoding::F32,
                    times_offset,
                    key_count: track.times.len() as u32,
                    data_offset,
                },
            });
            stats.tracks_kept += 1;
            stats.keyframes_kept += track.times.len();
            source_map.push(TrackSourceMap::Kept(kept_idx));
            continue;
        }

        // Check whether the track stays constant within tier tolerance.
        let first_val = canonical_key_value(track.property, track.values[0]);
        let is_constant = track
            .values
            .iter()
            .skip(1)
            .all(|&v| value_error(track.property, first_val, v) <= tol);
        if is_constant {
            if let Some(rig) = rest_rig
                && let Some(node) = resolve_rig_node(rig, &track.target_node, track.node_index)
                && let Some(rest_val) = rest_value_for_property(node, track.property)
                && track
                    .values
                    .iter()
                    .all(|&v| value_error(track.property, rest_val, v) <= tol)
            {
                stats.tracks_stripped += 1;
                source_map.push(TrackSourceMap::Stripped(rest_val));
                continue;
            }
            let kept_idx = tracks.len();
            tracks.push(CompressedTrackHeader {
                target_node: track.target_node.clone(),
                node_index: track.node_index,
                property: track.property,
                interpolation: track.interpolation,
                encoding: TrackEncoding::Constant(first_val),
            });
            stats.tracks_kept += 1;
            stats.tracks_constant += 1;
            stats.keyframes_kept += 1;
            source_map.push(TrackSourceMap::Kept(kept_idx));
            continue;
        }

        // Adaptive RDP keyframe reduction for Linear tracks on lossy tiers.
        let (kept_times, kept_values) =
            if tier != CompressionTier::Lossless && track.interpolation == Interpolation::Linear {
                rdp_reduce_linear(&track.times, &track.values, track.property, tol)
            } else {
                (
                    track.times.clone(),
                    track
                        .values
                        .iter()
                        .map(|&v| canonical_key_value(track.property, v))
                        .collect(),
                )
            };

        let key_count = u32::try_from(kept_times.len())
            .map_err(|_| Error("compressed key count overflow".into()))?;
        let (time_fmt, times_offset) = if let Some(q_times) =
            try_quantize_times_u16(&kept_times, &kept_values, track, clip.duration, tier, tol)
        {
            (TimeEncoding::U16Normalized, time_pool.intern_u16(q_times)?)
        } else {
            (TimeEncoding::F32, time_pool.intern_f32(&kept_times)?)
        };

        let encoding = if tier == CompressionTier::Lossless {
            let data_offset = u32::try_from(raw_vec4.len())
                .map_err(|_| Error("compressed raw_vec4 buffer overflow".into()))?;
            raw_vec4.extend_from_slice(&kept_values);
            TrackEncoding::RawVec4 {
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            }
        } else if track.property == TrackProperty::RotationQuat {
            let data_offset = u32::try_from(rot48_bytes.len())
                .map_err(|_| Error("compressed rot48 buffer overflow".into()))?;
            rot48_bytes.reserve(kept_values.len() * 6);
            for &v in &kept_values {
                rot48_bytes.extend_from_slice(&pack_quat48(Quat::from_array(v)));
            }
            TrackEncoding::QuantizedRot48 {
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            }
        } else if let Some((min, extent, packed)) = try_pack_vec3_16(&kept_values, tol) {
            let data_offset = u32::try_from(vec3_u16.len())
                .map_err(|_| Error("compressed vec3_u16 buffer overflow".into()))?;
            vec3_u16.extend_from_slice(&packed);
            TrackEncoding::QuantizedVec3_16 {
                min,
                extent,
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            }
        } else {
            let data_offset = u32::try_from(raw_vec4.len())
                .map_err(|_| Error("compressed raw_vec4 buffer overflow".into()))?;
            raw_vec4.extend_from_slice(&kept_values);
            TrackEncoding::RawVec4 {
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            }
        };

        let kept_idx = tracks.len();
        tracks.push(CompressedTrackHeader {
            target_node: track.target_node.clone(),
            node_index: track.node_index,
            property: track.property,
            interpolation: track.interpolation,
            encoding,
        });
        stats.tracks_kept += 1;
        stats.keyframes_kept += kept_times.len();
        source_map.push(TrackSourceMap::Kept(kept_idx));
    }

    let compressed = CompressedClip {
        name: clip.name.clone(),
        duration: clip.duration,
        looping: clip.looping,
        tier,
        tracks,
        times_u16: time_pool.times_u16,
        times_f32: time_pool.times_f32,
        rot48_bytes,
        vec3_u16,
        raw_vec4,
    };
    let encoded = compressed.encode()?;
    stats.compressed_bytes = encoded.len();
    stats.ratio = if stats.compressed_bytes > 0 {
        stats.uncompressed_bytes as f32 / stats.compressed_bytes as f32
    } else {
        1.0
    };

    // Measure worst-case reconstruction error across all original keyframes and midpoints.
    for (orig, mapping) in clip.tracks.iter().zip(&source_map) {
        let mut record_err = |t: f32| {
            let expected = orig.sample(t);
            let actual = match *mapping {
                TrackSourceMap::Kept(idx) => compressed.sample_track(idx, t),
                TrackSourceMap::Stripped(rest_val) => rest_val,
            };
            match orig.property {
                TrackProperty::Translation => {
                    let err = value_error(TrackProperty::Translation, expected, actual);
                    stats.max_position_error = stats.max_position_error.max(err);
                }
                TrackProperty::RotationQuat => {
                    let err = quat_angle_deg(Quat::from_array(expected), Quat::from_array(actual));
                    stats.max_rotation_error_deg = stats.max_rotation_error_deg.max(err);
                }
                TrackProperty::RotationEuler => {
                    let err =
                        value_error(TrackProperty::RotationEuler, expected, actual).to_degrees();
                    stats.max_rotation_error_deg = stats.max_rotation_error_deg.max(err);
                }
                TrackProperty::Scale => {
                    let err = value_error(TrackProperty::Scale, expected, actual);
                    stats.max_scale_error = stats.max_scale_error.max(err);
                }
                TrackProperty::MorphWeight => {}
            }
        };

        for &t in &orig.times {
            record_err(t);
        }
        for pair in orig.times.windows(2) {
            record_err(0.5 * (pair[0] + pair[1]));
        }
    }

    Ok((compressed, stats))
}

impl CompressedClip {
    fn validate_time_slice(
        &self,
        time_fmt: TimeEncoding,
        times_offset: u32,
        key_count: u32,
        strict: bool,
    ) -> Result<()> {
        let count = key_count as usize;
        ensure(
            (1..=MAX_KEYS_PER_TRACK).contains(&count),
            "invalid compressed keyframe count",
        )?;
        let start = times_offset as usize;
        let end = start
            .checked_add(count)
            .ok_or_else(|| Error("compressed time offset overflow".into()))?;
        match time_fmt {
            TimeEncoding::U16Normalized => {
                ensure(
                    end <= self.times_u16.len(),
                    "compressed u16 time range out of bounds",
                )?;
                ensure(
                    count <= 1 || !strict || self.duration > 0.0,
                    "strict u16 timestamps require positive clip duration",
                )?;
                let slice = &self.times_u16[start..end];
                ensure(
                    slice
                        .windows(2)
                        .all(|w| if strict { w[0] < w[1] } else { w[0] <= w[1] }),
                    "compressed u16 keyframe times must be monotonic",
                )?;
            }
            TimeEncoding::F32 => {
                ensure(
                    end <= self.times_f32.len(),
                    "compressed f32 time range out of bounds",
                )?;
                let slice = &self.times_f32[start..end];
                ensure(
                    slice.iter().all(|t| t.is_finite())
                        && slice
                            .windows(2)
                            .all(|w| if strict { w[0] < w[1] } else { w[0] <= w[1] }),
                    "compressed f32 keyframe times must be finite and monotonic",
                )?;
            }
        }
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        ensure(self.name.len() <= 256, "animation clip name too long")?;
        ensure(
            self.duration.is_finite() && self.duration >= 0.0,
            "invalid animation duration",
        )?;
        ensure(
            self.tracks.len() <= MAX_TRACKS,
            "too many compressed animation tracks",
        )?;
        ensure(
            self.times_f32.iter().all(|t| t.is_finite()),
            "non-finite compressed timestamp",
        )?;
        ensure(
            self.raw_vec4.iter().flatten().all(|v| v.is_finite()),
            "non-finite compressed raw keyframe value",
        )?;

        for track in &self.tracks {
            ensure(
                track.target_node.len() <= 512,
                "compressed animation target path too long",
            )?;
            let strict = track.node_index.is_some();
            match &track.encoding {
                TrackEncoding::Constant(val) => {
                    ensure(
                        val.iter().all(|v| v.is_finite()),
                        "non-finite constant animation track value",
                    )?;
                }
                TrackEncoding::QuantizedRot48 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    ensure(
                        track.property == TrackProperty::RotationQuat
                            && track.interpolation != Interpolation::Cubic,
                        "rot48 encoding requires non-cubic rotation_quat track",
                    )?;
                    self.validate_time_slice(*time_fmt, *times_offset, *key_count, strict)?;
                    let bytes_needed = (*key_count as usize)
                        .checked_mul(6)
                        .ok_or_else(|| Error("rot48 byte length overflow".into()))?;
                    let end = (*data_offset as usize)
                        .checked_add(bytes_needed)
                        .ok_or_else(|| Error("rot48 offset overflow".into()))?;
                    ensure(
                        end <= self.rot48_bytes.len(),
                        "rot48 data range out of bounds",
                    )?;
                }
                TrackEncoding::QuantizedVec3_16 {
                    min,
                    extent,
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    ensure(
                        track.property != TrackProperty::RotationQuat
                            && track.interpolation != Interpolation::Cubic,
                        "vec3_16 encoding requires non-cubic vec3 track",
                    )?;
                    ensure(
                        min.iter().all(|v| v.is_finite())
                            && extent.iter().all(|v| v.is_finite() && *v >= 0.0),
                        "invalid vec3_16 quantization bounds",
                    )?;
                    self.validate_time_slice(*time_fmt, *times_offset, *key_count, strict)?;
                    let elems_needed = (*key_count as usize)
                        .checked_mul(3)
                        .ok_or_else(|| Error("vec3_16 length overflow".into()))?;
                    let end = (*data_offset as usize)
                        .checked_add(elems_needed)
                        .ok_or_else(|| Error("vec3_16 offset overflow".into()))?;
                    ensure(end <= self.vec3_u16.len(), "vec3_16 data range out of bounds")?;
                }
                TrackEncoding::RawVec4 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    self.validate_time_slice(*time_fmt, *times_offset, *key_count, strict)?;
                    let stride = if track.interpolation == Interpolation::Cubic {
                        3usize
                    } else {
                        1usize
                    };
                    let elems_needed = (*key_count as usize)
                        .checked_mul(stride)
                        .ok_or_else(|| Error("raw_vec4 length overflow".into()))?;
                    let end = (*data_offset as usize)
                        .checked_add(elems_needed)
                        .ok_or_else(|| Error("raw_vec4 offset overflow".into()))?;
                    ensure(
                        end <= self.raw_vec4.len(),
                        "raw_vec4 data range out of bounds",
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        self.validate()?;
        let mut w = Writer::default();
        w.bytes(ANIMATION_V2_MAGIC);
        w.u32(ANIMATION_V2_VERSION);
        w.string(&self.name);
        w.f32(self.duration);
        w.bool(self.looping);
        w.u8(tier_to_u8(self.tier));
        w.u32(self.tracks.len() as u32);
        for track in &self.tracks {
            w.string(&track.target_node);
            w.u32(track.node_index.unwrap_or(u32::MAX));
            w.u8(track.property as u8);
            w.u8(interpolation_to_u8(track.interpolation));
            match &track.encoding {
                TrackEncoding::Constant(val) => {
                    w.u8(0);
                    for &f in val {
                        w.f32(f);
                    }
                }
                TrackEncoding::QuantizedRot48 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    w.u8(1);
                    w.u8(*time_fmt as u8);
                    w.u32(*times_offset);
                    w.u32(*key_count);
                    w.u32(*data_offset);
                }
                TrackEncoding::QuantizedVec3_16 {
                    min,
                    extent,
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    w.u8(2);
                    for &f in min {
                        w.f32(f);
                    }
                    for &f in extent {
                        w.f32(f);
                    }
                    w.u8(*time_fmt as u8);
                    w.u32(*times_offset);
                    w.u32(*key_count);
                    w.u32(*data_offset);
                }
                TrackEncoding::RawVec4 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    w.u8(3);
                    w.u8(*time_fmt as u8);
                    w.u32(*times_offset);
                    w.u32(*key_count);
                    w.u32(*data_offset);
                }
            }
        }

        w.u32(
            u32::try_from(self.times_u16.len())
                .map_err(|_| Error("times_u16 exceeds u32 limit".into()))?,
        );
        for &t in &self.times_u16 {
            w.u16(t);
        }

        w.u32(
            u32::try_from(self.times_f32.len())
                .map_err(|_| Error("times_f32 exceeds u32 limit".into()))?,
        );
        for &t in &self.times_f32 {
            w.f32(t);
        }

        w.u32(
            u32::try_from(self.rot48_bytes.len())
                .map_err(|_| Error("rot48_bytes exceeds u32 limit".into()))?,
        );
        w.bytes(&self.rot48_bytes);

        w.u32(
            u32::try_from(self.vec3_u16.len())
                .map_err(|_| Error("vec3_u16 exceeds u32 limit".into()))?,
        );
        for &v in &self.vec3_u16 {
            w.u16(v);
        }

        w.u32(
            u32::try_from(self.raw_vec4.len())
                .map_err(|_| Error("raw_vec4 exceeds u32 limit".into()))?,
        );
        for val in &self.raw_vec4 {
            for &f in val {
                w.f32(f);
            }
        }

        ensure(
            w.0.len() as u64 <= MAX_COOKED_ENTRY,
            "compressed animation exceeds size limit",
        )?;
        Ok(w.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        ensure(
            bytes.len() as u64 <= MAX_COOKED_ENTRY,
            "compressed animation exceeds size limit",
        )?;
        let mut r = Reader::new(bytes);
        ensure(
            r.bytes(8)? == ANIMATION_V2_MAGIC,
            "invalid compressed animation signature",
        )?;
        ensure(
            r.u32()? == ANIMATION_V2_VERSION,
            "unsupported compressed animation version",
        )?;
        let name = r.string(256)?;
        let duration = r.f32()?;
        let looping = r.bool()?;
        let tier = tier_from_u8(r.u8()?)?;
        let track_count = r.u32()? as usize;
        // Minimum track header size: name_len(4) + node_index(4) + prop(1) + interp(1) + tag(1) + body(>=13) = 24.
        ensure(
            track_count <= MAX_TRACKS
                && track_count
                    .checked_mul(24)
                    .is_some_and(|min_b| min_b <= r.remaining()),
            "invalid compressed animation track count",
        )?;
        let mut tracks = Vec::with_capacity(track_count);
        for _ in 0..track_count {
            let target_node = r.string(512)?;
            let raw_idx = r.u32()?;
            let node_index = (raw_idx != u32::MAX).then_some(raw_idx);
            let property = track_property_from_u8(r.u8()?)?;
            let interpolation = interpolation_from_u8(r.u8()?)?;
            let encoding = match r.u8()? {
                0 => TrackEncoding::Constant([r.f32()?, r.f32()?, r.f32()?, r.f32()?]),
                1 => TrackEncoding::QuantizedRot48 {
                    time_fmt: time_encoding_from_u8(r.u8()?)?,
                    times_offset: r.u32()?,
                    key_count: r.u32()?,
                    data_offset: r.u32()?,
                },
                2 => TrackEncoding::QuantizedVec3_16 {
                    min: [r.f32()?, r.f32()?, r.f32()?],
                    extent: [r.f32()?, r.f32()?, r.f32()?],
                    time_fmt: time_encoding_from_u8(r.u8()?)?,
                    times_offset: r.u32()?,
                    key_count: r.u32()?,
                    data_offset: r.u32()?,
                },
                3 => TrackEncoding::RawVec4 {
                    time_fmt: time_encoding_from_u8(r.u8()?)?,
                    times_offset: r.u32()?,
                    key_count: r.u32()?,
                    data_offset: r.u32()?,
                },
                tag => return Err(Error(format!("invalid track encoding tag {tag}"))),
            };
            tracks.push(CompressedTrackHeader {
                target_node,
                node_index,
                property,
                interpolation,
                encoding,
            });
        }

        let times_u16_len = r.u32()? as usize;
        ensure(
            times_u16_len
                .checked_mul(2)
                .is_some_and(|n| n <= r.remaining()),
            "truncated compressed u16 time table",
        )?;
        let mut times_u16 = Vec::with_capacity(times_u16_len);
        for _ in 0..times_u16_len {
            times_u16.push(r.u16()?);
        }

        let times_f32_len = r.u32()? as usize;
        ensure(
            times_f32_len
                .checked_mul(4)
                .is_some_and(|n| n <= r.remaining()),
            "truncated compressed f32 time table",
        )?;
        let mut times_f32 = Vec::with_capacity(times_f32_len);
        for _ in 0..times_f32_len {
            times_f32.push(r.f32()?);
        }

        let rot48_len = r.u32()? as usize;
        ensure(rot48_len <= r.remaining(), "truncated compressed rot48 data")?;
        let rot48_bytes = r.bytes(rot48_len)?.to_vec();

        let vec3_u16_len = r.u32()? as usize;
        ensure(
            vec3_u16_len
                .checked_mul(2)
                .is_some_and(|n| n <= r.remaining()),
            "truncated compressed vec3_u16 data",
        )?;
        let mut vec3_u16 = Vec::with_capacity(vec3_u16_len);
        for _ in 0..vec3_u16_len {
            vec3_u16.push(r.u16()?);
        }

        let raw_vec4_len = r.u32()? as usize;
        ensure(
            raw_vec4_len
                .checked_mul(16)
                .is_some_and(|n| n <= r.remaining()),
            "truncated compressed raw_vec4 data",
        )?;
        let mut raw_vec4 = Vec::with_capacity(raw_vec4_len);
        for _ in 0..raw_vec4_len {
            raw_vec4.push([r.f32()?, r.f32()?, r.f32()?, r.f32()?]);
        }

        r.done()?;
        let clip = Self {
            name,
            duration,
            looping,
            tier,
            tracks,
            times_u16,
            times_f32,
            rot48_bytes,
            vec3_u16,
            raw_vec4,
        };
        clip.validate()?;
        Ok(clip)
    }

    fn locate_interval(
        &self,
        time_fmt: TimeEncoding,
        times_offset: u32,
        key_count: u32,
        time: f32,
        cursor: Option<&mut u32>,
    ) -> (usize, usize, f32, f32) {
        let start = times_offset as usize;
        let count = key_count as usize;
        let (i, j, ti, tj) = match time_fmt {
            TimeEncoding::U16Normalized => {
                let slice = &self.times_u16[start..start + count];
                let i = find_key_u16(slice, self.duration, time, cursor);
                let j = (i + 1).min(count - 1);
                (
                    i,
                    j,
                    dequantize_time_u16(slice[i], self.duration),
                    dequantize_time_u16(slice[j], self.duration),
                )
            }
            TimeEncoding::F32 => {
                let slice = &self.times_f32[start..start + count];
                let i = find_key_f32(slice, time, cursor);
                let j = (i + 1).min(count - 1);
                (i, j, slice[i], slice[j])
            }
        };
        let dt = tj - ti;
        let u = if dt > 0.0 {
            ((time - ti) / dt).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (i, j, u, dt)
    }

    fn sample_track_inner(
        &self,
        track_idx: usize,
        time: f32,
        cursor: Option<&mut u32>,
    ) -> [f32; 4] {
        let track = &self.tracks[track_idx];
        match &track.encoding {
            TrackEncoding::Constant(val) => canonical_key_value(track.property, *val),
            TrackEncoding::QuantizedRot48 {
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            } => {
                let (i, j, u, _) =
                    self.locate_interval(*time_fmt, *times_offset, *key_count, time, cursor);
                let base = *data_offset as usize;
                let qi = unpack_quat48_at(&self.rot48_bytes, base + i * 6);
                if track.interpolation == Interpolation::Step || i == j || u <= 0.0 {
                    return qi.to_array();
                }
                let qj = unpack_quat48_at(&self.rot48_bytes, base + j * 6);
                qi.slerp(qj, u).normalize().to_array()
            }
            TrackEncoding::QuantizedVec3_16 {
                min,
                extent,
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            } => {
                let (i, j, u, _) =
                    self.locate_interval(*time_fmt, *times_offset, *key_count, time, cursor);
                let base = *data_offset as usize;
                let vi = unpack_vec3_16_at(&self.vec3_u16, base + i * 3, *min, *extent);
                if track.interpolation == Interpolation::Step || i == j || u <= 0.0 {
                    return [vi.x, vi.y, vi.z, 0.0];
                }
                let vj = unpack_vec3_16_at(&self.vec3_u16, base + j * 3, *min, *extent);
                let out = vi.lerp(vj, u);
                [out.x, out.y, out.z, 0.0]
            }
            TrackEncoding::RawVec4 {
                time_fmt,
                times_offset,
                key_count,
                data_offset,
            } => {
                let (i, j, u, dt) =
                    self.locate_interval(*time_fmt, *times_offset, *key_count, time, cursor);
                let base = *data_offset as usize;
                let rotation = track.property == TrackProperty::RotationQuat;
                let result = match track.interpolation {
                    Interpolation::Step => Vec4::from_array(self.raw_vec4[base + i]),
                    Interpolation::Linear if rotation => {
                        return safe_normalize_quat(self.raw_vec4[base + i])
                            .slerp(safe_normalize_quat(self.raw_vec4[base + j]), u)
                            .normalize()
                            .to_array();
                    }
                    Interpolation::Linear => Vec4::from_array(self.raw_vec4[base + i])
                        .lerp(Vec4::from_array(self.raw_vec4[base + j]), u),
                    Interpolation::Cubic => {
                        let u2 = u * u;
                        let u3 = u2 * u;
                        let v = |k: usize| Vec4::from_array(self.raw_vec4[base + k]);
                        v(3 * i + 1) * (2.0 * u3 - 3.0 * u2 + 1.0)
                            + v(3 * i + 2) * ((u3 - 2.0 * u2 + u) * dt)
                            + v(3 * j + 1) * (3.0 * u2 - 2.0 * u3)
                            + v(3 * j) * ((u3 - u2) * dt)
                    }
                };
                if rotation {
                    safe_normalize_quat(result.to_array()).to_array()
                } else {
                    result.to_array()
                }
            }
        }
    }

    pub fn sample_track(&self, track_idx: usize, time: f32) -> [f32; 4] {
        self.sample_track_inner(track_idx, time, None)
    }

    fn decode_times(&self, time_fmt: TimeEncoding, times_offset: u32, key_count: u32) -> Vec<f32> {
        let start = times_offset as usize;
        let count = key_count as usize;
        match time_fmt {
            TimeEncoding::U16Normalized => self.times_u16[start..start + count]
                .iter()
                .map(|&q| dequantize_time_u16(q, self.duration))
                .collect(),
            TimeEncoding::F32 => self.times_f32[start..start + count].to_vec(),
        }
    }

    pub fn to_uncompressed(&self) -> AnimationClipAsset {
        let mut tracks = Vec::with_capacity(self.tracks.len());
        for track in &self.tracks {
            let (times, values) = match &track.encoding {
                TrackEncoding::Constant(val) => {
                    let v = canonical_key_value(track.property, *val);
                    if track.interpolation == Interpolation::Cubic {
                        (vec![0.0], vec![[0.0; 4], v, [0.0; 4]])
                    } else {
                        (vec![0.0], vec![v])
                    }
                }
                TrackEncoding::QuantizedRot48 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    let times = self.decode_times(*time_fmt, *times_offset, *key_count);
                    let base = *data_offset as usize;
                    let count = *key_count as usize;
                    let mut values = Vec::with_capacity(count);
                    for k in 0..count {
                        values.push(unpack_quat48_at(&self.rot48_bytes, base + k * 6).to_array());
                    }
                    (times, values)
                }
                TrackEncoding::QuantizedVec3_16 {
                    min,
                    extent,
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    let times = self.decode_times(*time_fmt, *times_offset, *key_count);
                    let base = *data_offset as usize;
                    let count = *key_count as usize;
                    let mut values = Vec::with_capacity(count);
                    for k in 0..count {
                        let v = unpack_vec3_16_at(&self.vec3_u16, base + k * 3, *min, *extent);
                        values.push([v.x, v.y, v.z, 0.0]);
                    }
                    (times, values)
                }
                TrackEncoding::RawVec4 {
                    time_fmt,
                    times_offset,
                    key_count,
                    data_offset,
                } => {
                    let times = self.decode_times(*time_fmt, *times_offset, *key_count);
                    let stride = if track.interpolation == Interpolation::Cubic {
                        3usize
                    } else {
                        1usize
                    };
                    let base = *data_offset as usize;
                    let len = *key_count as usize * stride;
                    (times, self.raw_vec4[base..base + len].to_vec())
                }
            };
            tracks.push(TransformTrack {
                node_index: track.node_index,
                interpolation: track.interpolation,
                target_node: track.target_node.clone(),
                property: track.property,
                times,
                values,
            });
        }
        AnimationClipAsset {
            name: self.name.clone(),
            duration: self.duration,
            looping: self.looping,
            tracks,
            compressed: None,
        }
    }

    pub fn ram_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.name.len()
            + self.tracks.len() * std::mem::size_of::<CompressedTrackHeader>()
            + self
                .tracks
                .iter()
                .map(|t| t.target_node.len())
                .sum::<usize>()
            + self.times_u16.len() * std::mem::size_of::<u16>()
            + self.times_f32.len() * std::mem::size_of::<f32>()
            + self.rot48_bytes.len()
            + self.vec3_u16.len() * std::mem::size_of::<u16>()
            + self.raw_vec4.len() * std::mem::size_of::<[f32; 4]>()
    }

    pub fn track_count(&self) -> usize {
        self.tracks.len()
    }
}

impl SampleCursor {
    pub fn new(track_count: usize) -> Self {
        Self {
            track_keys: vec![0; track_count],
        }
    }

    pub fn ensure_len(&mut self, track_count: usize) {
        if self.track_keys.len() < track_count {
            self.track_keys.resize(track_count, 0);
        }
    }

    pub fn reset(&mut self) {
        self.track_keys.fill(0);
    }

    pub fn sample_compressed(
        &mut self,
        clip: &CompressedClip,
        track_idx: usize,
        time: f32,
    ) -> [f32; 4] {
        self.ensure_len(track_idx + 1);
        clip.sample_track_inner(track_idx, time, Some(&mut self.track_keys[track_idx]))
    }

    pub fn sample_track(
        &mut self,
        track: &TransformTrack,
        track_idx: usize,
        time: f32,
    ) -> [f32; 4] {
        if track.times.is_empty() {
            return [0.0; 4];
        }
        self.ensure_len(track_idx + 1);
        let i = find_key_f32(&track.times, time, Some(&mut self.track_keys[track_idx]));
        let j = (i + 1).min(track.times.len() - 1);
        let dt = track.times[j] - track.times[i];
        let u = if dt > 0.0 {
            ((time - track.times[i]) / dt).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let v = |k: usize| Vec4::from_array(track.values[k]);
        let rotation = matches!(track.property, TrackProperty::RotationQuat);
        let result = match track.interpolation {
            Interpolation::Step => v(i),
            Interpolation::Linear if rotation => {
                return safe_normalize_quat(track.values[i])
                    .slerp(safe_normalize_quat(track.values[j]), u)
                    .normalize()
                    .to_array();
            }
            Interpolation::Linear => v(i).lerp(v(j), u),
            Interpolation::Cubic => {
                let u2 = u * u;
                let u3 = u2 * u;
                v(3 * i + 1) * (2.0 * u3 - 3.0 * u2 + 1.0)
                    + v(3 * i + 2) * ((u3 - 2.0 * u2 + u) * dt)
                    + v(3 * j + 1) * (3.0 * u2 - 2.0 * u3)
                    + v(3 * j) * ((u3 - u2) * dt)
            }
        };
        if rotation {
            safe_normalize_quat(result.to_array()).to_array()
        } else {
            result.to_array()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::{FRAC_1_SQRT_2, FRAC_PI_2, PI, TAU};

    fn lcg_next(state: &mut u64) -> f32 {
        *state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((*state >> 40) as f32) / ((1u32 << 24) as f32)
    }

    fn build_humanoid_rig_and_clip(
        bone_count: usize,
        key_count: usize,
        duration: f32,
    ) -> (Rig, AnimationClipAsset) {
        let mut nodes = Vec::with_capacity(bone_count);
        for b in 0..bone_count {
            let parent = if b == 0 {
                None
            } else if b <= 5 {
                Some(b - 1)
            } else {
                Some((b - 1) % 5)
            };
            nodes.push(Node {
                name: format!("Bone_{b:02}"),
                parent,
                mesh: None,
                skin: None,
                translation: if b == 0 {
                    [0.0, 0.95, 0.0]
                } else {
                    [0.0, 0.15, 0.0]
                },
                rotation: Quat::IDENTITY.to_array(),
                scale: [1.0, 1.0, 1.0],
            });
        }
        let rig = Rig {
            nodes,
            skins: Vec::new(),
            roots: vec![0],
            diagnostic: None,
        };

        let times: Vec<f32> = (0..key_count)
            .map(|k| duration * (k as f32) / ((key_count - 1) as f32))
            .collect();
        let mut tracks = Vec::with_capacity(bone_count * 3);
        for b in 0..bone_count {
            let phase = b as f32 * 0.37;
            // Translation: root animates, bone 1 has constant non-rest offset, rest match bind pose.
            let trans_values: Vec<[f32; 4]> = times
                .iter()
                .map(|&t| {
                    let u = t / duration;
                    if b == 0 {
                        [
                            0.04 * (TAU * u).sin(),
                            0.95 + 0.03 * (2.0 * TAU * u).cos(),
                            1.5 * u,
                            0.0,
                        ]
                    } else if b == 1 {
                        [0.02, 0.18, -0.01, 0.0]
                    } else {
                        [0.0, 0.15, 0.0, 0.0]
                    }
                })
                .collect();
            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::Translation,
                times: times.clone(),
                values: trans_values,
            });

            // Rotation: every bone animates smoothly with realistic humanoid joint amplitudes.
            let amp = if b < 6 {
                0.22
            } else if b < 18 {
                0.55
            } else {
                0.18
            };
            let rot_values: Vec<[f32; 4]> = times
                .iter()
                .map(|&t| {
                    let u = t / duration;
                    let ax = amp * (TAU * u + phase).sin();
                    let ay = (amp * 0.5) * (TAU * u + phase * 1.3).cos();
                    let az = (amp * 0.25) * (2.0 * TAU * u + phase).sin();
                    Quat::from_euler(glam::EulerRot::XYZ, ax, ay, az).to_array()
                })
                .collect();
            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::RotationQuat,
                times: times.clone(),
                values: rot_values,
            });

            // Scale: constant rest [1, 1, 1].
            let scale_values = vec![[1.0, 1.0, 1.0, 0.0]; key_count];
            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::Scale,
                times: times.clone(),
                values: scale_values,
            });
        }

        let clip = AnimationClipAsset {
            name: "WalkCycle".into(),
            duration,
            looping: true,
            tracks,
            compressed: None,
        };
        (rig, clip)
    }

    #[test]
    fn quat48_precision_across_1000_orientations() {
        let mut orientations = vec![
            Quat::IDENTITY,
            -Quat::IDENTITY,
            Quat::from_rotation_x(FRAC_PI_2),
            Quat::from_rotation_y(PI),
            Quat::from_rotation_z(-FRAC_PI_2),
            Quat::from_array([0.5, 0.5, 0.5, 0.5]),
            Quat::from_array([-0.5, 0.5, -0.5, 0.5]),
            Quat::from_array([FRAC_1_SQRT_2, FRAC_1_SQRT_2, 0.0, 0.0]),
            Quat::from_array([0.0, -FRAC_1_SQRT_2, 0.0, FRAC_1_SQRT_2]),
        ];

        let mut seed = 0x5EED_CAFE_BABE_1234_u64;
        while orientations.len() < 1000 {
            let u1 = lcg_next(&mut seed);
            let u2 = lcg_next(&mut seed) * TAU;
            let u3 = lcg_next(&mut seed) * TAU;
            let s1 = (1.0 - u1).sqrt();
            let s2 = u1.sqrt();
            let q = Quat::from_xyzw(s1 * u2.sin(), s1 * u2.cos(), s2 * u3.sin(), s2 * u3.cos())
                .normalize();
            orientations.push(q);
        }

        let mut max_err_deg = 0.0_f32;
        for q in orientations {
            let packed = pack_quat48(q);
            let unpacked = unpack_quat48(packed);
            assert!(unpacked.is_normalized());
            let err = quat_angle_deg(q, unpacked);
            max_err_deg = max_err_deg.max(err);
            assert!(
                err < 0.006,
                "quat48 error {err:.6} deg exceeded 0.006 deg for {q:?}"
            );
        }
        assert!(max_err_deg < 0.006);
    }

    #[test]
    fn humanoid_36_bone_120_key_compression_ratio_and_accuracy() {
        let (rig, clip) = build_humanoid_rig_and_clip(36, 120, 4.0);

        let (std_clip, std_stats) =
            compress_clip(&clip, CompressionTier::Standard, Some(&rig)).unwrap();
        assert_eq!(std_stats.tracks_original, 108);
        assert_eq!(std_stats.tracks_kept + std_stats.tracks_stripped, 108);
        assert!(std_stats.tracks_stripped >= 70);
        assert_eq!(std_stats.tracks_constant, 1);
        assert_eq!(std_clip.track_count(), std_stats.tracks_kept);
        assert!(
            std_stats.ratio >= 6.0,
            "expected Standard ratio >= 6.0x, got {:.2}x ({} -> {} bytes)",
            std_stats.ratio,
            std_stats.uncompressed_bytes,
            std_stats.compressed_bytes
        );
        assert!(
            std_stats.max_position_error <= 0.001,
            "max position error {} > 0.001",
            std_stats.max_position_error
        );
        assert!(
            std_stats.max_rotation_error_deg <= 0.1,
            "max rotation error {} deg > 0.1 deg",
            std_stats.max_rotation_error_deg
        );
        assert!(std_stats.max_scale_error <= 0.001);
        assert!(std_clip.ram_bytes() * 6 <= std_stats.uncompressed_bytes);

        let (lossless_clip, lossless_stats) =
            compress_clip(&clip, CompressionTier::Lossless, Some(&rig)).unwrap();
        assert!(
            lossless_stats.max_position_error <= 1e-4,
            "lossless pos error {}",
            lossless_stats.max_position_error
        );
        assert!(
            lossless_stats.max_rotation_error_deg <= 1e-4,
            "lossless rot error {}",
            lossless_stats.max_rotation_error_deg
        );
        assert!(
            lossless_stats.max_scale_error <= 1e-4,
            "lossless scale error {}",
            lossless_stats.max_scale_error
        );
        assert!(lossless_clip.times_u16.is_empty());
        assert!(std_stats.compressed_bytes < lossless_stats.compressed_bytes);
    }

    #[test]
    fn v2_encode_decode_roundtrip_and_corruption_rejection() {
        let (rig, clip) = build_humanoid_rig_and_clip(8, 30, 1.5);
        let (compressed, _) =
            compress_clip(&clip, CompressionTier::Standard, Some(&rig)).unwrap();
        let bytes = compressed.encode().unwrap();
        assert_eq!(&bytes[..8], ANIMATION_V2_MAGIC);
        assert_eq!(&bytes[8..12], &ANIMATION_V2_VERSION.to_le_bytes());

        let decoded = CompressedClip::decode(&bytes).unwrap();
        assert_eq!(decoded, compressed);

        let uncompressed = decoded.to_uncompressed();
        uncompressed.validate().unwrap();
        assert_eq!(uncompressed.tracks.len(), decoded.track_count());
        for (idx, track) in uncompressed.tracks.iter().enumerate() {
            for step in 0..=10 {
                let t = clip.duration * step as f32 / 10.0;
                let err = value_error(track.property, decoded.sample_track(idx, t), track.sample(t));
                assert!(err <= 1e-4, "track {idx} t={t}: err={err}");
            }
        }

        // Bad magic and unsupported version.
        let mut bad_magic = bytes.clone();
        bad_magic[0] = b'X';
        assert!(CompressedClip::decode(&bad_magic).is_err());

        let mut bad_ver = bytes.clone();
        bad_ver[8..12].copy_from_slice(&99u32.to_le_bytes());
        assert!(CompressedClip::decode(&bad_ver).is_err());

        // Truncation and trailing garbage.
        for len in [0, 4, 8, 12, bytes.len() / 2, bytes.len() - 1] {
            assert!(CompressedClip::decode(&bytes[..len]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(CompressedClip::decode(&trailing).is_err());

        // Corrupt out-of-bounds offsets rejected by validate().
        let mut bad_offset = compressed.clone();
        if let Some(first) = bad_offset.tracks.iter_mut().find(|t| {
            matches!(
                t.encoding,
                TrackEncoding::QuantizedRot48 { .. } | TrackEncoding::QuantizedVec3_16 { .. }
            )
        }) {
            match &mut first.encoding {
                TrackEncoding::QuantizedRot48 { data_offset, .. }
                | TrackEncoding::QuantizedVec3_16 { data_offset, .. } => {
                    *data_offset = u32::MAX - 1;
                }
                _ => {}
            }
            assert!(bad_offset.validate().is_err());
        }
    }

    #[test]
    fn sample_cursor_matches_sample_track_sequential_and_random() {
        let clip = AnimationClipAsset {
            name: "Mixed".into(),
            duration: 2.0,
            looping: true,
            tracks: vec![
                TransformTrack {
                    node_index: Some(0),
                    interpolation: Interpolation::Linear,
                    target_node: "Root".into(),
                    property: TrackProperty::Translation,
                    times: (0..=40).map(|i| i as f32 * 0.05).collect(),
                    values: (0..=40)
                        .map(|i| {
                            let t = i as f32 * 0.05;
                            [(t * PI).sin(), (t * 0.5 * PI).cos(), t * 0.4, 0.0]
                        })
                        .collect(),
                },
                TransformTrack {
                    node_index: Some(1),
                    interpolation: Interpolation::Linear,
                    target_node: "Spine".into(),
                    property: TrackProperty::RotationQuat,
                    times: (0..=40).map(|i| i as f32 * 0.05).collect(),
                    values: (0..=40)
                        .map(|i| {
                            let t = i as f32 * 0.05;
                            Quat::from_rotation_y(t * 1.2).to_array()
                        })
                        .collect(),
                },
                TransformTrack {
                    node_index: Some(2),
                    interpolation: Interpolation::Step,
                    target_node: "Weapon".into(),
                    property: TrackProperty::Scale,
                    times: vec![0.0, 0.75, 1.5, 2.0],
                    values: vec![
                        [1.0, 1.0, 1.0, 0.0],
                        [0.0, 0.0, 0.0, 0.0],
                        [1.0, 1.0, 1.0, 0.0],
                        [1.5, 1.5, 1.5, 0.0],
                    ],
                },
                TransformTrack {
                    node_index: Some(3),
                    interpolation: Interpolation::Cubic,
                    target_node: "Camera".into(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 1.0, 2.0],
                    values: vec![
                        [0.0; 4],
                        [0.0, 1.0, 0.0, 0.0],
                        [0.5, 0.0, 0.0, 0.0],
                        [0.5, 0.0, 0.0, 0.0],
                        [1.0, 2.0, 0.5, 0.0],
                        [-0.5, 0.0, 0.0, 0.0],
                        [0.0; 4],
                        [2.0, 1.0, 1.0, 0.0],
                        [0.0; 4],
                    ],
                },
                TransformTrack {
                    node_index: None,
                    interpolation: Interpolation::Linear,
                    target_node: "LegacyDup".into(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 0.5, 0.5, 2.0],
                    values: vec![
                        [0.0, 0.0, 0.0, 0.0],
                        [1.0, 0.0, 0.0, 0.0],
                        [2.0, 0.0, 0.0, 0.0],
                        [3.0, 0.0, 0.0, 0.0],
                    ],
                },
                TransformTrack {
                    node_index: Some(4),
                    interpolation: Interpolation::Linear,
                    target_node: "ConstNode".into(),
                    property: TrackProperty::Scale,
                    times: vec![0.0, 1.0, 2.0],
                    values: vec![[2.0, 2.0, 2.0, 0.0]; 3],
                },
            ],
            compressed: None,
        };

        let (compressed, _) = compress_clip(&clip, CompressionTier::Standard, None).unwrap();
        let mut comp_cursor = SampleCursor::new(compressed.track_count());
        let mut raw_cursor = SampleCursor::default();

        // Forward sequential sweep including out-of-range edges.
        for step in -5..=105 {
            let t = step as f32 * 0.02;
            for idx in 0..compressed.track_count() {
                assert_eq!(
                    comp_cursor.sample_compressed(&compressed, idx, t),
                    compressed.sample_track(idx, t)
                );
            }
            for (idx, track) in clip.tracks.iter().enumerate() {
                assert_eq!(raw_cursor.sample_track(track, idx, t), track.sample(t));
            }
        }

        // Backward sweep and random seeks.
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        for _ in 0..300 {
            let t = lcg_next(&mut seed) * 2.4 - 0.2;
            for idx in 0..compressed.track_count() {
                assert_eq!(
                    comp_cursor.sample_compressed(&compressed, idx, t),
                    compressed.sample_track(idx, t)
                );
            }
            for (idx, track) in clip.tracks.iter().enumerate() {
                assert_eq!(raw_cursor.sample_track(track, idx, t), track.sample(t));
            }
        }

        comp_cursor.reset();
        raw_cursor.reset();
        for idx in 0..compressed.track_count() {
            assert_eq!(
                comp_cursor.sample_compressed(&compressed, idx, 0.5),
                compressed.sample_track(idx, 0.5)
            );
        }
        for (idx, track) in clip.tracks.iter().enumerate() {
            assert_eq!(raw_cursor.sample_track(track, idx, 0.5), track.sample(0.5));
        }
    }

    #[test]
    fn long_clip_over_60s_falls_back_to_f32_timestamps() {
        let duration = 90.0;
        let key_count = 91usize;
        let times: Vec<f32> = (0..key_count).map(|k| k as f32).collect();
        let clip = AnimationClipAsset {
            name: "LongCutscene".into(),
            duration,
            looping: false,
            tracks: vec![
                TransformTrack {
                    node_index: Some(0),
                    interpolation: Interpolation::Linear,
                    target_node: "Root".into(),
                    property: TrackProperty::Translation,
                    times: times.clone(),
                    values: times
                        .iter()
                        .map(|&t| [0.5 * (t * 0.1).sin(), 1.0, 0.2 * t, 0.0])
                        .collect(),
                },
                TransformTrack {
                    node_index: Some(0),
                    interpolation: Interpolation::Linear,
                    target_node: "Root".into(),
                    property: TrackProperty::RotationQuat,
                    times,
                    values: (0..key_count)
                        .map(|k| Quat::from_rotation_y(k as f32 * 0.08).to_array())
                        .collect(),
                },
            ],
            compressed: None,
        };

        let (compressed, stats) = compress_clip(&clip, CompressionTier::Standard, None).unwrap();
        assert!(compressed.times_u16.is_empty());
        assert!(!compressed.times_f32.is_empty());
        for track in &compressed.tracks {
            match track.encoding {
                TrackEncoding::QuantizedRot48 { time_fmt, .. }
                | TrackEncoding::QuantizedVec3_16 { time_fmt, .. }
                | TrackEncoding::RawVec4 { time_fmt, .. } => {
                    assert_eq!(time_fmt, TimeEncoding::F32);
                }
                TrackEncoding::Constant(_) => {}
            }
        }
        assert!(stats.max_position_error <= 0.001);
        assert!(stats.max_rotation_error_deg <= 0.1);
        let decoded = CompressedClip::decode(&compressed.encode().unwrap()).unwrap();
        assert_eq!(decoded, compressed);
    }

    #[test]
    fn spinning_bone_over_180_deg_retains_direction() {
        let key_count = 37usize;
        let duration = 1.2;
        let times: Vec<f32> = (0..key_count)
            .map(|k| duration * k as f32 / (key_count - 1) as f32)
            .collect();
        let values: Vec<[f32; 4]> = (0..key_count)
            .map(|k| Quat::from_rotation_y(TAU * k as f32 / (key_count - 1) as f32).to_array())
            .collect();
        let clip = AnimationClipAsset {
            name: "FullSpin".into(),
            duration,
            looping: true,
            tracks: vec![TransformTrack {
                node_index: Some(0),
                interpolation: Interpolation::Linear,
                target_node: "Wheel".into(),
                property: TrackProperty::RotationQuat,
                times,
                values,
            }],
            compressed: None,
        };
        let (_, stats) = compress_clip(&clip, CompressionTier::Standard, None).unwrap();
        assert!(
            stats.max_rotation_error_deg <= 0.1,
            "spin error {} deg",
            stats.max_rotation_error_deg
        );
    }
}
