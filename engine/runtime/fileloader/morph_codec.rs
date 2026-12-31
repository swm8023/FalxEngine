//! Pure-Rust sparse Morph Target (BlendShape) binary codec (`FLXMRP01`) and
//! vertex-major GPU CSR packer.
//!
//! Produces identical byte output and GPU buffers across Windows, WebGPU/Wasm,
//! and Android without any platform-specific or C/C++ dependencies.

use super::cooked::MAX_COOKED_ENTRY;
use crate::foundation::{
    Error, Result,
    binary::{Reader, Writer},
    ensure,
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

pub const MORPH_BINARY_MAGIC: &[u8; 8] = b"FLXMRP01";
pub const MORPH_BINARY_VERSION: u32 = 1;
pub const MAX_MORPH_TARGETS: usize = 512;
pub const MAX_MORPH_DELTAS: usize = 16_000_000;

const MAX_MORPH_NAME_LEN: usize = 256;
/// Encoded byte size of one [`MorphDelta`]: `u32` vertex_index + 9 × `f32` deltas.
const MORPH_DELTA_ENCODED_BYTES: usize = 40;

#[inline]
fn delta_is_finite(d: &MorphDelta) -> bool {
    d.dp.iter().chain(&d.dn).chain(&d.dt).all(|v| v.is_finite())
}

#[inline]
fn delta_is_significant(d: &MorphDelta, eps: f32) -> bool {
    d.dp.iter()
        .chain(&d.dn)
        .chain(&d.dt)
        .any(|&v| v != 0.0 && v.abs() >= eps)
}

/// Sparse per-vertex morph displacement for position, normal, and tangent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MorphDelta {
    pub vertex_index: u32,
    pub dp: [f32; 3],
    pub dn: [f32; 3],
    pub dt: [f32; 3],
}

/// Target-major sparse CSR storage of mesh morph targets (BlendShapes).
///
/// Target `k` owns `deltas[target_offsets[k]..target_offsets[k + 1]]`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MorphTargets {
    pub names: Vec<String>,
    pub default_weights: Vec<f32>,
    pub target_offsets: Vec<u32>,
    pub deltas: Vec<MorphDelta>,
}

/// Vertex-major sparse CSR layout uploaded directly to Compute `skinning.wesl`.
///
/// - `vertex_offsets.len() == vertex_count + 1`
/// - Vertex `v` reads entry indices `m` in `vertex_offsets[v]..vertex_offsets[v + 1]`
/// - Each entry `m` occupies 3 consecutive `[f32; 4]` (48 bytes) in `deltas_packed`:
///   - `deltas_packed[m * 3]     = [dp.x, dp.y, dp.z, f32::from_bits(target_index)]`
///   - `deltas_packed[m * 3 + 1] = [dn.x, dn.y, dn.z, 0.0]`
///   - `deltas_packed[m * 3 + 2] = [dt.x, dt.y, dt.z, 0.0]`
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuMorphVertexCsr {
    pub vertex_offsets: Vec<u32>,
    pub deltas_packed: Vec<[f32; 4]>,
}

impl MorphTargets {
    /// Filters out zero/sub-`eps` deltas, sorts and deduplicates by `vertex_index`
    /// per target, builds target-major CSR `target_offsets`, and validates the result.
    pub fn build_sparse(
        names: Vec<String>,
        default_weights: Vec<f32>,
        per_target: Vec<Vec<MorphDelta>>,
        eps: f32,
    ) -> Result<Self> {
        ensure(
            names.len() == default_weights.len(),
            "morph target names and default_weights length mismatch",
        )?;
        ensure(
            names.len() == per_target.len(),
            "morph target names and per_target deltas length mismatch",
        )?;
        ensure(names.len() <= MAX_MORPH_TARGETS, "too many morph targets")?;
        ensure(eps.is_finite() && eps >= 0.0, "invalid morph epsilon")?;
        for name in &names {
            ensure(
                name.len() <= MAX_MORPH_NAME_LEN,
                "morph target name exceeds 256 bytes",
            )?;
        }
        ensure(
            default_weights.iter().all(|w| w.is_finite()),
            "non-finite morph default weight",
        )?;

        let mut target_offsets = Vec::with_capacity(names.len() + 1);
        target_offsets.push(0);
        let mut deltas = Vec::new();

        for mut entries in per_target {
            for delta in &entries {
                ensure(delta_is_finite(delta), "non-finite morph delta")?;
            }
            entries.retain(|d| delta_is_significant(d, eps));
            entries.sort_by_key(|d| d.vertex_index);
            entries.dedup_by_key(|d| d.vertex_index);

            let new_len = deltas
                .len()
                .checked_add(entries.len())
                .ok_or_else(|| Error("morph delta count overflow".into()))?;
            ensure(new_len <= MAX_MORPH_DELTAS, "too many morph deltas")?;
            deltas.extend(entries);

            let end = u32::try_from(deltas.len())
                .map_err(|_| Error("morph delta count exceeds u32".into()))?;
            target_offsets.push(end);
        }

        let morphs = Self {
            names,
            default_weights,
            target_offsets,
            deltas,
        };
        morphs.validate_inner(None)?;
        Ok(morphs)
    }

    pub fn target_count(&self) -> usize {
        self.names.len()
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    fn validate_inner(&self, vertex_count: Option<usize>) -> Result<()> {
        ensure(
            self.names.len() == self.default_weights.len(),
            "morph target names and default_weights length mismatch",
        )?;
        ensure(
            self.names.len() <= MAX_MORPH_TARGETS,
            "too many morph targets",
        )?;
        ensure(
            self.deltas.len() <= MAX_MORPH_DELTAS,
            "too many morph deltas",
        )?;
        for name in &self.names {
            ensure(
                name.len() <= MAX_MORPH_NAME_LEN,
                "morph target name exceeds 256 bytes",
            )?;
        }
        ensure(
            self.default_weights.iter().all(|w| w.is_finite()),
            "non-finite morph default weight",
        )?;

        if self.names.is_empty() && self.target_offsets.is_empty() && self.deltas.is_empty() {
            return Ok(());
        }

        ensure(
            self.target_offsets.len() == self.names.len() + 1,
            "morph target_offsets length mismatch",
        )?;
        ensure(
            self.target_offsets[0] == 0,
            "morph target_offsets must start at 0",
        )?;

        let delta_len = self.deltas.len();
        for window in self.target_offsets.windows(2) {
            let start = window[0] as usize;
            let end = window[1] as usize;
            ensure(
                start <= end && end <= delta_len,
                "morph target_offsets not monotonic or out of bounds",
            )?;
            let slice = &self.deltas[start..end];
            let mut prev_vertex: Option<u32> = None;
            let mut strictly_sorted = true;
            for delta in slice {
                if let Some(v_count) = vertex_count {
                    ensure(
                        (delta.vertex_index as usize) < v_count,
                        "morph delta vertex_index out of bounds",
                    )?;
                }
                ensure(delta_is_finite(delta), "non-finite morph delta")?;
                if let Some(prev) = prev_vertex {
                    if delta.vertex_index == prev {
                        return Err(Error("duplicate vertex_index within morph target".into()));
                    }
                    if delta.vertex_index < prev {
                        strictly_sorted = false;
                    }
                }
                prev_vertex = Some(delta.vertex_index);
            }
            if !strictly_sorted {
                let mut seen = HashSet::with_capacity(slice.len());
                for delta in slice {
                    ensure(
                        seen.insert(delta.vertex_index),
                        "duplicate vertex_index within morph target",
                    )?;
                }
            }
        }

        ensure(
            self.target_offsets[self.names.len()] as usize == delta_len,
            "morph target_offsets must end at deltas.len()",
        )?;
        Ok(())
    }

    /// Validates all CSR invariants, float finiteness, per-target vertex uniqueness,
    /// and checks that every delta's `vertex_index < vertex_count`.
    pub fn validate(&self, vertex_count: usize) -> Result<()> {
        self.validate_inner(Some(vertex_count))
    }

    /// Returns the sparse delta slice owned by `target_index` (empty if out of range).
    pub fn target_deltas(&self, target_index: usize) -> &[MorphDelta] {
        if target_index >= self.names.len() || target_index + 1 >= self.target_offsets.len() {
            return &[];
        }
        let start = self.target_offsets[target_index] as usize;
        let end = self.target_offsets[target_index + 1] as usize;
        if start <= end && end <= self.deltas.len() {
            &self.deltas[start..end]
        } else {
            &[]
        }
    }

    /// For each target `k`, returns `[max |dp.x|, max |dp.y|, max |dp.z|]` across
    /// `target_deltas(k)`, used by `SkinBounds` to conservatively expand dynamic AABBs.
    pub fn per_target_max_abs_delta(&self) -> Vec<[f32; 3]> {
        let mut out = Vec::with_capacity(self.target_count());
        for target_index in 0..self.target_count() {
            let mut max_abs = [0.0_f32; 3];
            for delta in self.target_deltas(target_index) {
                for (slot, v) in max_abs.iter_mut().zip(delta.dp) {
                    let abs_v = v.abs();
                    if abs_v.is_finite() && abs_v > *slot {
                        *slot = abs_v;
                    }
                }
            }
            out.push(max_abs);
        }
        out
    }

    /// For each vertex `v` in `0..vertex_count`, returns `[max |dp.x|, max |dp.y|, max |dp.z|]`
    /// across all morph targets touching vertex `v`.
    pub fn per_vertex_max_abs_delta(&self, vertex_count: usize) -> Vec<[f32; 3]> {
        let mut out = vec![[0.0_f32; 3]; vertex_count];
        for delta in &self.deltas {
            let vi = delta.vertex_index as usize;
            if let Some(vertex_max) = out.get_mut(vi) {
                for (slot, v) in vertex_max.iter_mut().zip(delta.dp) {
                    let abs_v = v.abs();
                    if abs_v.is_finite() && abs_v > *slot {
                        *slot = abs_v;
                    }
                }
            }
        }
        out
    }

    /// Transposes target-major sparse CSR into vertex-major sparse CSR packed into
    /// 3 × `[f32; 4]` per delta entry matching `skinning.wesl`.
    pub fn pack_vertex_csr_gpu(&self, vertex_count: usize) -> Result<GpuMorphVertexCsr> {
        self.validate(vertex_count)?;

        let offsets_len = vertex_count
            .checked_add(1)
            .ok_or_else(|| Error("morph vertex_count overflow".into()))?;
        let mut counts = vec![0u32; vertex_count];
        for delta in &self.deltas {
            counts[delta.vertex_index as usize] += 1;
        }

        let mut vertex_offsets = Vec::with_capacity(offsets_len);
        let mut acc = 0u32;
        vertex_offsets.push(0);
        for c in counts {
            acc = acc
                .checked_add(c)
                .ok_or_else(|| Error("morph CSR vertex_offsets overflow".into()))?;
            vertex_offsets.push(acc);
        }

        let packed_vec4_len = self
            .deltas
            .len()
            .checked_mul(3)
            .ok_or_else(|| Error("morph CSR packed delta buffer size overflow".into()))?;
        let mut deltas_packed = vec![[0.0_f32; 4]; packed_vec4_len];
        let mut cursors = vertex_offsets[..vertex_count].to_vec();

        for (target_index, window) in self.target_offsets.windows(2).enumerate() {
            let target_bits = f32::from_bits(
                u32::try_from(target_index)
                    .map_err(|_| Error("morph target index exceeds u32".into()))?,
            );
            let start = window[0] as usize;
            let end = window[1] as usize;
            for delta in &self.deltas[start..end] {
                let vi = delta.vertex_index as usize;
                let slot = cursors[vi] as usize;
                cursors[vi] += 1;
                let base = slot * 3;
                deltas_packed[base] = [delta.dp[0], delta.dp[1], delta.dp[2], target_bits];
                deltas_packed[base + 1] = [delta.dn[0], delta.dn[1], delta.dn[2], 0.0];
                deltas_packed[base + 2] = [delta.dt[0], delta.dt[1], delta.dt[2], 0.0];
            }
        }

        Ok(GpuMorphVertexCsr {
            vertex_offsets,
            deltas_packed,
        })
    }
}

/// Validates `morphs` and encodes them into the compact `FLXMRP01` binary format.
pub fn encode_morph_binary(morphs: &MorphTargets) -> Result<Vec<u8>> {
    morphs.validate_inner(None)?;

    let mut w = Writer::default();
    w.bytes(MORPH_BINARY_MAGIC);
    w.u32(MORPH_BINARY_VERSION);

    let target_count = morphs.names.len();
    w.u32(
        u32::try_from(target_count).map_err(|_| Error("morph target count exceeds u32".into()))?,
    );
    for name in &morphs.names {
        w.string(name);
    }
    for &weight in &morphs.default_weights {
        w.f32(weight);
    }
    if target_count == 0 && morphs.target_offsets.is_empty() {
        w.u32(0);
    } else {
        for &offset in &morphs.target_offsets {
            w.u32(offset);
        }
    }

    w.u32(
        u32::try_from(morphs.deltas.len())
            .map_err(|_| Error("morph delta count exceeds u32".into()))?,
    );
    for delta in &morphs.deltas {
        w.u32(delta.vertex_index);
        for f in delta.dp {
            w.f32(f);
        }
        for f in delta.dn {
            w.f32(f);
        }
        for f in delta.dt {
            w.f32(f);
        }
    }

    ensure(
        w.0.len() as u64 <= MAX_COOKED_ENTRY,
        "encoded morph targets exceed size limit",
    )?;
    Ok(w.0)
}

/// Decodes and strictly validates a `FLXMRP01` binary payload against `vertex_count`.
pub fn decode_morph_binary(bytes: &[u8], vertex_count: usize) -> Result<MorphTargets> {
    ensure(
        bytes.len() as u64 <= MAX_COOKED_ENTRY,
        "morph payload exceeds size limit",
    )?;
    let mut r = Reader::new(bytes);
    ensure(r.bytes(8)? == MORPH_BINARY_MAGIC, "invalid morph signature")?;
    ensure(
        r.u32()? == MORPH_BINARY_VERSION,
        "unsupported morph version",
    )?;

    let target_count = r.u32()? as usize;
    // Per target minimum: u32 name_len (4) + f32 default_weight (4) + u32 target_offset (4) = 12 bytes,
    // plus 1 sentinel target_offset (4) + u32 delta_count (4) = 8 bytes.
    let min_target_bytes = target_count.checked_mul(12).and_then(|b| b.checked_add(8));
    ensure(
        target_count <= MAX_MORPH_TARGETS
            && min_target_bytes.is_some_and(|min_b| min_b <= r.remaining()),
        "invalid morph target count",
    )?;

    let mut names = Vec::with_capacity(target_count);
    for _ in 0..target_count {
        names.push(r.string(MAX_MORPH_NAME_LEN)?);
    }

    // Remaining tables minimum: target_count * f32 weights + (target_count + 1) * u32 offsets + u32 delta_count.
    let min_table_bytes = target_count.checked_mul(8).and_then(|b| b.checked_add(8));
    ensure(
        min_table_bytes.is_some_and(|min_b| min_b <= r.remaining()),
        "truncated morph weight/offset tables",
    )?;

    let mut default_weights = Vec::with_capacity(target_count);
    for _ in 0..target_count {
        default_weights.push(r.f32()?);
    }

    let offset_count = target_count + 1;
    let mut target_offsets = Vec::with_capacity(offset_count);
    for _ in 0..offset_count {
        target_offsets.push(r.u32()?);
    }

    let delta_count = r.u32()? as usize;
    ensure(
        delta_count <= MAX_MORPH_DELTAS
            && delta_count
                .checked_mul(MORPH_DELTA_ENCODED_BYTES)
                .is_some_and(|min_b| min_b <= r.remaining()),
        "invalid morph delta count",
    )?;

    let mut deltas = Vec::with_capacity(delta_count);
    for _ in 0..delta_count {
        let vertex_index = r.u32()?;
        let dp = [r.f32()?, r.f32()?, r.f32()?];
        let dn = [r.f32()?, r.f32()?, r.f32()?];
        let dt = [r.f32()?, r.f32()?, r.f32()?];
        deltas.push(MorphDelta {
            vertex_index,
            dp,
            dn,
            dt,
        });
    }

    r.done()?;
    let morphs = MorphTargets {
        names,
        default_weights,
        target_offsets,
        deltas,
    };
    morphs.validate(vertex_count)?;
    Ok(morphs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(v: u32, dp: [f32; 3], dn: [f32; 3], dt: [f32; 3]) -> MorphDelta {
        MorphDelta {
            vertex_index: v,
            dp,
            dn,
            dt,
        }
    }

    fn sample_morphs() -> MorphTargets {
        MorphTargets::build_sparse(
            vec!["BlinkL".into(), "Smile".into(), "JawOpen".into()],
            vec![0.0, 0.25, 0.0],
            vec![
                // Target 0 touches vertices 1, 2, 5
                vec![
                    delta(5, [0.0, -0.2, 0.05], [0.0, 0.1, 0.0], [0.02, 0.0, 0.0]),
                    delta(1, [0.1, -0.4, 0.0], [0.0, 0.0, 0.2], [0.0, 0.03, 0.0]),
                    delta(2, [-0.15, 0.05, 0.1], [0.05, 0.0, 0.0], [0.0, 0.0, 0.04]),
                ],
                // Target 1 touches vertices 3, 5
                vec![
                    delta(3, [0.3, 0.15, -0.05], [0.0, 0.2, 0.0], [0.1, 0.0, 0.0]),
                    delta(5, [-0.25, 0.45, 0.0], [0.1, 0.0, 0.0], [0.0, -0.05, 0.0]),
                ],
                // Target 2 touches vertices 2, 3, 5
                vec![
                    delta(2, [0.0, -0.5, 0.2], [0.0, -0.1, 0.0], [0.0, 0.0, -0.02]),
                    delta(3, [0.05, -0.35, 0.1], [0.0, 0.0, -0.15], [0.0, 0.06, 0.0]),
                    delta(5, [0.0, -0.6, 0.15], [0.0, -0.2, 0.1], [-0.04, 0.0, 0.0]),
                ],
            ],
            1e-6,
        )
        .unwrap()
    }

    #[test]
    fn build_sparse_drops_zero_and_sub_eps_sorts_and_deduplicates() {
        let morphs = MorphTargets::build_sparse(
            vec!["Active".into(), "AllZero".into()],
            vec![0.1, 0.0],
            vec![
                vec![
                    delta(4, [0.0, 0.0, 0.0], [0.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
                    delta(2, [5e-7, -4e-7, 1e-7], [0.0; 3], [0.0; 3]),
                    delta(5, [0.0, 0.0, 0.0], [0.0, 1e-4, 0.0], [0.0; 3]),
                    delta(1, [0.2, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                    // Duplicate vertex_index 1 must be deduplicated cleanly.
                    delta(1, [0.9, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                    delta(3, [0.0; 3], [0.0; 3], [0.0, 0.0, -2e-4]),
                ],
                vec![delta(0, [0.0; 3], [0.0; 3], [0.0; 3])],
            ],
            1e-6,
        )
        .unwrap();

        assert_eq!(morphs.target_count(), 2);
        assert!(!morphs.is_empty());
        assert_eq!(morphs.target_offsets, vec![0, 3, 3]);
        assert!(morphs.target_deltas(1).is_empty());
        assert!(morphs.target_deltas(99).is_empty());

        let active = morphs.target_deltas(0);
        let indices: Vec<u32> = active.iter().map(|d| d.vertex_index).collect();
        assert_eq!(indices, vec![1, 3, 5]);
        assert_eq!(active[0].dp, [0.2, 0.0, 0.0]);
        assert!(morphs.validate(6).is_ok());

        // eps == 0.0 still drops exact zero deltas while keeping tiny non-zero deltas.
        let exact = MorphTargets::build_sparse(
            vec!["Tiny".into()],
            vec![0.0],
            vec![vec![
                delta(0, [0.0; 3], [0.0; 3], [0.0; 3]),
                delta(1, [1e-9, 0.0, 0.0], [0.0; 3], [0.0; 3]),
            ]],
            0.0,
        )
        .unwrap();
        assert_eq!(exact.deltas.len(), 1);
        assert_eq!(exact.deltas[0].vertex_index, 1);
    }

    #[test]
    fn pack_vertex_csr_gpu_matches_cpu_reference_evaluation() {
        let morphs = sample_morphs();
        let vertex_count = 6usize;
        let csr = morphs.pack_vertex_csr_gpu(vertex_count).unwrap();

        assert_eq!(csr.vertex_offsets.len(), vertex_count + 1);
        assert_eq!(csr.deltas_packed.len(), morphs.deltas.len() * 3);
        // Untouched vertices 0 and 4 must have empty ranges (start == end).
        assert_eq!(csr.vertex_offsets[0], csr.vertex_offsets[1]);
        assert_eq!(csr.vertex_offsets[4], csr.vertex_offsets[5]);
        assert_eq!(
            *csr.vertex_offsets.last().unwrap() as usize,
            morphs.deltas.len()
        );

        let weights = [0.75_f32, -0.35_f32, 1.25_f32];
        let rest_pos: Vec<[f32; 3]> = (0..vertex_count)
            .map(|i| [i as f32 * 0.5, i as f32 * -0.25, 1.0])
            .collect();
        let rest_nrm: Vec<[f32; 3]> = vec![[0.0, 1.0, 0.0]; vertex_count];
        let rest_tan: Vec<[f32; 3]> = vec![[1.0, 0.0, 0.0]; vertex_count];

        // CPU target-major reference evaluation.
        let mut ref_pos = rest_pos.clone();
        let mut ref_nrm = rest_nrm.clone();
        let mut ref_tan = rest_tan.clone();
        for (target_idx, &w) in weights.iter().enumerate() {
            for d in morphs.target_deltas(target_idx) {
                let v = d.vertex_index as usize;
                for axis in 0..3 {
                    ref_pos[v][axis] += d.dp[axis] * w;
                    ref_nrm[v][axis] += d.dn[axis] * w;
                    ref_tan[v][axis] += d.dt[axis] * w;
                }
            }
        }

        // Simulated skinning.wesl vertex-major CSR evaluation.
        for v in 0..vertex_count {
            let mut pos = rest_pos[v];
            let mut nrm = rest_nrm[v];
            let mut tan = rest_tan[v];
            let start = csr.vertex_offsets[v] as usize;
            let end = csr.vertex_offsets[v + 1] as usize;
            for m in start..end {
                let d0 = csr.deltas_packed[m * 3];
                let d1 = csr.deltas_packed[m * 3 + 1];
                let d2 = csr.deltas_packed[m * 3 + 2];
                let target_idx = d0[3].to_bits() as usize;
                assert_eq!(d1[3], 0.0);
                assert_eq!(d2[3], 0.0);
                let w = weights[target_idx];
                for axis in 0..3 {
                    pos[axis] += d0[axis] * w;
                    nrm[axis] += d1[axis] * w;
                    tan[axis] += d2[axis] * w;
                }
            }
            for axis in 0..3 {
                assert!(
                    (pos[axis] - ref_pos[v][axis]).abs() < 1e-6,
                    "pos mismatch at vertex {v} axis {axis}"
                );
                assert!(
                    (nrm[axis] - ref_nrm[v][axis]).abs() < 1e-6,
                    "normal mismatch at vertex {v} axis {axis}"
                );
                assert!(
                    (tan[axis] - ref_tan[v][axis]).abs() < 1e-6,
                    "tangent mismatch at vertex {v} axis {axis}"
                );
            }
        }
        // Untouched vertices must remain identical to rest pose.
        assert_eq!(ref_pos[0], rest_pos[0]);
        assert_eq!(ref_pos[4], rest_pos[4]);
    }

    #[test]
    fn morph_binary_roundtrip_and_empty_targets() {
        let morphs = MorphTargets::build_sparse(
            vec!["Blink_左".into(), "EmptyMid".into(), "Smile".into()],
            vec![0.0, 0.5, -0.25],
            vec![
                vec![delta(2, [0.1, -0.2, 0.3], [0.0, 0.1, 0.0], [0.05, 0.0, 0.0])],
                vec![],
                vec![
                    delta(0, [-0.4, 0.25, 0.0], [0.1, 0.0, 0.0], [0.0, 0.02, 0.0]),
                    delta(7, [0.0, 0.0, 0.8], [0.0, 0.0, -0.1], [0.0, 0.0, 0.03]),
                ],
            ],
            1e-6,
        )
        .unwrap();

        let encoded = encode_morph_binary(&morphs).unwrap();
        assert_eq!(&encoded[..8], MORPH_BINARY_MAGIC);
        assert_eq!(&encoded[8..12], &MORPH_BINARY_VERSION.to_le_bytes());
        let decoded = decode_morph_binary(&encoded, 8).unwrap();
        assert_eq!(decoded, morphs);

        // Empty sparse build round-trips verbatim.
        let empty = MorphTargets::build_sparse(vec![], vec![], vec![], 1e-6).unwrap();
        let empty_bytes = encode_morph_binary(&empty).unwrap();
        assert_eq!(decode_morph_binary(&empty_bytes, 0).unwrap(), empty);

        // Default::default() also validates and encodes cleanly.
        let default_empty = MorphTargets::default();
        assert!(default_empty.validate(0).is_ok());
        let default_bytes = encode_morph_binary(&default_empty).unwrap();
        let decoded_default = decode_morph_binary(&default_bytes, 0).unwrap();
        assert!(decoded_default.is_empty());
        assert_eq!(decoded_default.target_offsets, vec![0]);
    }

    #[test]
    fn per_target_and_per_vertex_max_abs_delta_accuracy() {
        let morphs = MorphTargets::build_sparse(
            vec!["A".into(), "Empty".into(), "B".into()],
            vec![0.0, 0.0, 0.0],
            vec![
                vec![
                    delta(1, [-0.5, 0.2, -0.1], [0.0; 3], [0.0; 3]),
                    delta(3, [0.3, -0.8, 0.4], [0.0; 3], [0.0; 3]),
                ],
                vec![],
                vec![delta(1, [0.2, -0.9, 0.7], [0.0; 3], [0.0; 3])],
            ],
            1e-6,
        )
        .unwrap();

        let target_env = morphs.per_target_max_abs_delta();
        assert_eq!(target_env.len(), 3);
        assert_eq!(target_env[0], [0.5, 0.8, 0.4]);
        assert_eq!(target_env[1], [0.0, 0.0, 0.0]);
        assert_eq!(target_env[2], [0.2, 0.9, 0.7]);

        let vertex_env = morphs.per_vertex_max_abs_delta(5);
        assert_eq!(vertex_env.len(), 5);
        assert_eq!(vertex_env[0], [0.0, 0.0, 0.0]);
        assert_eq!(vertex_env[1], [0.5, 0.9, 0.7]);
        assert_eq!(vertex_env[2], [0.0, 0.0, 0.0]);
        assert_eq!(vertex_env[3], [0.3, 0.8, 0.4]);
        assert_eq!(vertex_env[4], [0.0, 0.0, 0.0]);
    }

    #[test]
    fn morph_codec_and_validate_reject_corrupt_truncated_oob_and_duplicates() {
        let morphs = sample_morphs();
        let bytes = encode_morph_binary(&morphs).unwrap();

        // Out-of-bounds vertex_index (max vertex_index is 5, so vertex_count = 5 must fail).
        assert!(decode_morph_binary(&bytes, 5).is_err());
        assert!(morphs.validate(5).is_err());
        assert!(morphs.pack_vertex_csr_gpu(5).is_err());

        // Corrupted magic.
        let mut bad_magic = bytes.clone();
        bad_magic[7] = b'9';
        assert!(decode_morph_binary(&bad_magic, 6).is_err());

        // Unsupported version.
        let mut bad_ver = bytes.clone();
        bad_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert!(decode_morph_binary(&bad_ver, 6).is_err());

        // Truncations and trailing data.
        for len in [0, 4, 8, 12, 16, bytes.len() / 2, bytes.len() - 1] {
            assert!(decode_morph_binary(&bytes[..len], 6).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_morph_binary(&trailing, 6).is_err());

        // Malicious huge target_count must fail cleanly without OOM.
        let mut huge_targets = bytes.clone();
        huge_targets[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_morph_binary(&huge_targets, 6).is_err());

        // Malicious huge delta_count must fail cleanly without OOM.
        let mut huge_deltas = bytes.clone();
        let delta_count_pos = bytes.len() - morphs.deltas.len() * MORPH_DELTA_ENCODED_BYTES - 4;
        huge_deltas[delta_count_pos..delta_count_pos + 4]
            .copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_morph_binary(&huge_deltas, 6).is_err());

        // Duplicate vertex_index within one target (adjacent & non-adjacent).
        let dup_adj = MorphTargets {
            names: vec!["T".into()],
            default_weights: vec![0.0],
            target_offsets: vec![0, 2],
            deltas: vec![
                delta(2, [0.1, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                delta(2, [0.2, 0.0, 0.0], [0.0; 3], [0.0; 3]),
            ],
        };
        assert!(dup_adj.validate(6).is_err());

        let dup_non_adj = MorphTargets {
            names: vec!["T".into()],
            default_weights: vec![0.0],
            target_offsets: vec![0, 3],
            deltas: vec![
                delta(5, [0.1, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                delta(2, [0.2, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                delta(5, [0.3, 0.0, 0.0], [0.0; 3], [0.0; 3]),
            ],
        };
        assert!(dup_non_adj.validate(6).is_err());

        // Non-monotonic offsets & non-zero start.
        let bad_offsets = MorphTargets {
            names: vec!["A".into(), "B".into()],
            default_weights: vec![0.0, 0.0],
            target_offsets: vec![0, 2, 1],
            deltas: vec![
                delta(0, [0.1, 0.0, 0.0], [0.0; 3], [0.0; 3]),
                delta(1, [0.2, 0.0, 0.0], [0.0; 3], [0.0; 3]),
            ],
        };
        assert!(bad_offsets.validate(6).is_err());

        let nonzero_start = MorphTargets {
            names: vec!["A".into()],
            default_weights: vec![0.0],
            target_offsets: vec![1, 1],
            deltas: vec![delta(0, [0.1, 0.0, 0.0], [0.0; 3], [0.0; 3])],
        };
        assert!(nonzero_start.validate(6).is_err());

        // Non-finite floats rejected.
        let nan_delta = MorphTargets {
            names: vec!["A".into()],
            default_weights: vec![0.0],
            target_offsets: vec![0, 1],
            deltas: vec![delta(0, [f32::NAN, 0.0, 0.0], [0.0; 3], [0.0; 3])],
        };
        assert!(nan_delta.validate(4).is_err());

        let inf_weight = MorphTargets {
            names: vec!["A".into()],
            default_weights: vec![f32::INFINITY],
            target_offsets: vec![0, 0],
            deltas: vec![],
        };
        assert!(inf_weight.validate(4).is_err());

        // Oversized target name (> 256 bytes) rejected.
        let long_name = "a".repeat(MAX_MORPH_NAME_LEN + 1);
        assert!(
            MorphTargets::build_sparse(vec![long_name], vec![0.0], vec![vec![]], 1e-6).is_err()
        );
    }
}
