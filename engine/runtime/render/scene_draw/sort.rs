//! Platform-adaptive 64-bit `SortKey` encoder for opaque, pre-pass, shadow, and transparent draws.

use super::filter::SortMode;
use crate::fileloader::cooked::AlphaMode;

/// Parameters used to encode a single draw's 64-bit ascending `SortKey`.
#[derive(Clone, Copy, Debug)]
pub struct SortKeyInput {
    pub alpha_mode: AlphaMode,
    pub view_depth: f32,
    pub near: f32,
    pub far: f32,
    pub pipeline_id: u32,
    pub material_id: u32,
    pub mesh_id: u32,
    pub object_group_id: u32,
    pub queue_priority: u8,
    pub stable_tie_breaker: u32,
}

/// Platform and pass sorting context.
#[derive(Clone, Copy, Debug)]
pub struct SortContext {
    pub is_tile_based: bool,
    pub reuse_depth: bool,
    pub mode: SortMode,
}

/// Maps signed `MaterialRenderState::queue_offset` (`i16`, clamped to `[-128, 127]`) to an
/// ascending 8-bit `SortKey` `queue_priority` (`0` = earliest / `-128`, `128` = default `0`,
/// `255` = latest / `+127`).
#[inline]
pub const fn queue_offset_to_priority(queue_offset: i16) -> u8 {
    let clamped = if queue_offset < -128 {
        -128
    } else if queue_offset > 127 {
        127
    } else {
        queue_offset
    };
    (clamped + 128) as u8
}

/// 64-bit ascending draw sort key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SortKey(pub u64);

impl SortKey {
    /// Encodes a 64-bit ascending sort key according to `ctx` and `input`.
    pub fn encode(ctx: SortContext, input: SortKeyInput) -> Self {
        let alpha_test_bit = u64::from(input.alpha_mode == AlphaMode::Mask) & 1;

        let raw = match ctx.mode {
            SortMode::PlatformOpaque => {
                if !ctx.is_tile_based && !ctx.reuse_depth {
                    // IMR without pre-pass: PSO batching strictly precedes 6-bit logarithmic depth:
                    // [AlphaTest(1b) | Pipeline(15b) | CoarseLogDepth(6b) | MaterialGroup(18b) | Mesh(16b) | ObjGroup(8b)]
                    encode_imr_pso_then_log_depth(
                        alpha_test_bit,
                        input.pipeline_id,
                        quantize_near_to_far_log6(input.view_depth, input.near, input.far),
                        input.material_id,
                        input.mesh_id,
                        input.object_group_id,
                    )
                } else {
                    // TBDR or reuse_depth == true: state-minimization first
                    // [AlphaTest(1b) | Pipeline(16b) | Material(18b) | Mesh(18b) | ObjGroup(11b)]
                    encode_state_first(
                        alpha_test_bit,
                        input.pipeline_id,
                        input.material_id,
                        input.mesh_id,
                        input.object_group_id,
                    )
                }
            }
            SortMode::DepthPrePass | SortMode::Shadow => {
                if !ctx.is_tile_based {
                    // IMR depth/shadow: PSO first, 6-bit logarithmic near-to-far depth inside each PSO batch.
                    encode_imr_pso_then_log_depth(
                        alpha_test_bit,
                        input.pipeline_id,
                        quantize_near_to_far_log6(input.view_depth, input.near, input.far),
                        input.material_id,
                        input.mesh_id,
                        input.object_group_id,
                    )
                } else {
                    encode_state_first(
                        alpha_test_bit,
                        input.pipeline_id,
                        input.material_id,
                        input.mesh_id,
                        input.object_group_id,
                    )
                }
            }
            SortMode::BackToFront => {
                // Transparent (all platforms):
                // [QueuePriority(8b) | FarToNearDepth(24b) | Pipeline(15b) | StableTieBreaker(17b)]
                let far_to_near = quantize_far_to_near_u24(input.view_depth);
                (u64::from(input.queue_priority) << 56)
                    | ((far_to_near & 0xFF_FFFF) << 32)
                    | ((u64::from(input.pipeline_id) & 0x7FFF) << 17)
                    | (u64::from(input.stable_tie_breaker) & 0x1_FFFF)
            }
            SortMode::FrontToBack => {
                // Explicit fine-grained front-to-back override:
                // [AlphaTest(1b) | NearToFarDepth(22b) | Pipeline(15b) | Material(13b) | Mesh(13b)]
                let near_to_far = quantize_near_to_far_u22(input.view_depth);
                (alpha_test_bit << 63)
                    | ((near_to_far & 0x3F_FFFF) << 41)
                    | ((u64::from(input.pipeline_id) & 0x7FFF) << 26)
                    | ((u64::from(input.material_id) & 0x1FFF) << 13)
                    | (u64::from(input.mesh_id) & 0x1FFF)
            }
            SortMode::OptimizeState => encode_state_first(
                alpha_test_bit,
                input.pipeline_id,
                input.material_id,
                input.mesh_id,
                input.object_group_id,
            ),
            SortMode::None => u64::from(input.stable_tie_breaker),
        };

        Self(raw)
    }
}

#[inline]
fn encode_imr_pso_then_log_depth(
    alpha_test_bit: u64,
    pipeline_id: u32,
    coarse_log_depth: u64,
    material_id: u32,
    mesh_id: u32,
    object_group_id: u32,
) -> u64 {
    (alpha_test_bit << 63)
        | ((u64::from(pipeline_id) & 0x7FFF) << 48)
        | ((coarse_log_depth & 0x3F) << 42)
        | ((u64::from(material_id) & 0x3_FFFF) << 24)
        | ((u64::from(mesh_id) & 0xFFFF) << 8)
        | (u64::from(object_group_id) & 0xFF)
}

#[inline]
fn encode_state_first(
    alpha_test_bit: u64,
    pipeline_id: u32,
    material_id: u32,
    mesh_id: u32,
    object_group_id: u32,
) -> u64 {
    (alpha_test_bit << 63)
        | ((u64::from(pipeline_id) & 0xFFFF) << 47)
        | ((u64::from(material_id) & 0x3_FFFF) << 29)
        | ((u64::from(mesh_id) & 0x3_FFFF) << 11)
        | (u64::from(object_group_id) & 0x7FF)
}

#[inline]
fn quantize_near_to_far_log6(depth: f32, near: f32, far: f32) -> u64 {
    let near = near.max(1e-4);
    let far = far.max(near + 1e-3);
    let clamped = depth.clamp(near, far);
    let ratio = (clamped / near).max(1.0);
    let max_ratio = (far / near).max(1.0 + 1e-4);
    let normalized = (ratio.ln() / max_ratio.ln()).clamp(0.0, 1.0);
    (normalized * 63.0).round() as u64
}

/// Order-preserving IEEE-754 f32 -> u32 bijection: `a < b` iff `ordered(a) < ordered(b)`.
#[inline]
fn float_to_ordered_u32(v: f32) -> u32 {
    let f = if v.is_finite() { v } else { 0.0 };
    let bits = f.to_bits();
    if (bits & 0x8000_0000) != 0 {
        !bits
    } else {
        bits ^ 0x8000_0000
    }
}

#[inline]
fn quantize_near_to_far_u22(depth: f32) -> u64 {
    u64::from(float_to_ordered_u32(depth) >> 10)
}

#[inline]
fn quantize_far_to_near_u24(depth: f32) -> u64 {
    u64::from((!float_to_ordered_u32(depth)) >> 8)
}
