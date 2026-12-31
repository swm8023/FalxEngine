//! Compact pure-Rust binary codec (`FLXRIG01`) for [`Rig`] hierarchies and skins.
//!
//! Replaces `serde_json` encoding inside cooked `MeshAsset` payloads for smaller size
//! and faster, allocation-bounded loading across all platforms.

use super::cooked::MAX_COOKED_ENTRY;
use crate::{
    foundation::{
        Error, Result,
        binary::{Reader, Writer},
        ensure,
    },
    rig::{Node, Rig, Skin},
};

pub const RIG_BINARY_MAGIC: &[u8; 8] = b"FLXRIG01";
pub const RIG_BINARY_VERSION: u32 = 1;

const MAX_RIG_NODES: usize = 65_536;
const MAX_RIG_SKINS: usize = 1024;
const MAX_SKIN_JOINTS: usize = 65_536;
const MAX_NODE_NAME_LEN: usize = 512;
const MAX_DIAGNOSTIC_LEN: usize = 4096;
const NONE_U32: u32 = u32::MAX;

fn encode_opt_index(value: Option<usize>) -> Result<u32> {
    match value {
        None => Ok(NONE_U32),
        Some(idx) => {
            let n = u32::try_from(idx).map_err(|_| Error("rig index exceeds u32".into()))?;
            ensure(n != NONE_U32, "rig index collides with sentinel")?;
            Ok(n)
        }
    }
}

fn decode_opt_index(raw: u32) -> Option<usize> {
    (raw != NONE_U32).then_some(raw as usize)
}

/// Validates `rig` and encodes it into the compact `FLXRIG01` binary format.
pub fn encode_rig_binary(rig: &Rig) -> Result<Vec<u8>> {
    rig.order()?;
    ensure(rig.nodes.len() <= MAX_RIG_NODES, "too many rig nodes")?;
    ensure(rig.skins.len() <= MAX_RIG_SKINS, "too many rig skins")?;
    ensure(rig.roots.len() <= MAX_RIG_NODES, "too many rig roots")?;

    let mut w = Writer::default();
    w.bytes(RIG_BINARY_MAGIC);
    w.u32(RIG_BINARY_VERSION);

    w.u32(rig.nodes.len() as u32);
    for node in &rig.nodes {
        ensure(
            node.name.len() <= MAX_NODE_NAME_LEN,
            "rig node name exceeds limit",
        )?;
        ensure(
            node.translation
                .iter()
                .chain(&node.rotation)
                .chain(&node.scale)
                .all(|x| x.is_finite()),
            "non-finite rig node transform",
        )?;
        w.string(&node.name);
        w.u32(encode_opt_index(node.parent)?);
        w.u32(encode_opt_index(node.mesh)?);
        w.u32(encode_opt_index(node.skin)?);
        for f in node.translation {
            w.f32(f);
        }
        for f in node.rotation {
            w.f32(f);
        }
        for f in node.scale {
            w.f32(f);
        }
    }

    w.u32(rig.skins.len() as u32);
    for skin in &rig.skins {
        ensure(
            skin.joints.len() <= MAX_SKIN_JOINTS,
            "too many skin joints in rig",
        )?;
        w.u32(encode_opt_index(skin.skeleton)?);
        w.u32(skin.joints.len() as u32);
        for &joint in &skin.joints {
            w.u32(
                u32::try_from(joint).map_err(|_| Error("skin joint index exceeds u32".into()))?,
            );
        }
        for matrix in &skin.inverse {
            for &f in matrix {
                w.f32(f);
            }
        }
    }

    w.u32(rig.roots.len() as u32);
    for &root in &rig.roots {
        w.u32(u32::try_from(root).map_err(|_| Error("rig root index exceeds u32".into()))?);
    }

    if let Some(diag) = &rig.diagnostic {
        ensure(
            diag.len() <= MAX_DIAGNOSTIC_LEN,
            "rig diagnostic exceeds limit",
        )?;
        w.bool(true);
        w.string(diag);
    } else {
        w.bool(false);
    }

    ensure(
        w.0.len() as u64 <= MAX_COOKED_ENTRY,
        "encoded rig exceeds size limit",
    )?;
    Ok(w.0)
}

/// Decodes and strictly validates a `FLXRIG01` binary payload into a [`Rig`].
pub fn decode_rig_binary(bytes: &[u8]) -> Result<Rig> {
    ensure(
        bytes.len() as u64 <= MAX_COOKED_ENTRY,
        "rig payload exceeds size limit",
    )?;
    let mut r = Reader::new(bytes);
    ensure(r.bytes(8)? == RIG_BINARY_MAGIC, "invalid rig signature")?;
    ensure(r.u32()? == RIG_BINARY_VERSION, "unsupported rig version")?;

    let node_count = r.u32()? as usize;
    // Minimum encoded size per node: u32 name_len (4) + 3*u32 indices (12) + 10*f32 TRS (40) = 56 bytes.
    ensure(
        node_count <= MAX_RIG_NODES
            && node_count
                .checked_mul(56)
                .is_some_and(|min_b| min_b <= r.remaining()),
        "invalid rig node count",
    )?;
    let mut nodes = Vec::with_capacity(node_count);
    for _ in 0..node_count {
        let name = r.string(MAX_NODE_NAME_LEN)?;
        let parent = decode_opt_index(r.u32()?);
        let mesh = decode_opt_index(r.u32()?);
        let skin = decode_opt_index(r.u32()?);
        let translation = [r.f32()?, r.f32()?, r.f32()?];
        let rotation = [r.f32()?, r.f32()?, r.f32()?, r.f32()?];
        let scale = [r.f32()?, r.f32()?, r.f32()?];
        nodes.push(Node {
            name,
            parent,
            mesh,
            skin,
            translation,
            rotation,
            scale,
        });
    }

    let skin_count = r.u32()? as usize;
    ensure(
        skin_count <= MAX_RIG_SKINS
            && skin_count
                .checked_mul(8)
                .is_some_and(|min_b| min_b <= r.remaining()),
        "invalid rig skin count",
    )?;
    let mut skins = Vec::with_capacity(skin_count);
    for _ in 0..skin_count {
        let skeleton = decode_opt_index(r.u32()?);
        let joint_count = r.u32()? as usize;
        // Each joint contributes u32 index (4) + 16*f32 inverse bind matrix (64) = 68 bytes.
        ensure(
            (1..=MAX_SKIN_JOINTS).contains(&joint_count)
                && joint_count
                    .checked_mul(68)
                    .is_some_and(|min_b| min_b <= r.remaining()),
            "invalid rig skin joint count",
        )?;
        let mut joints = Vec::with_capacity(joint_count);
        for _ in 0..joint_count {
            joints.push(r.u32()? as usize);
        }
        let mut inverse = Vec::with_capacity(joint_count);
        for _ in 0..joint_count {
            inverse.push([
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
                r.f32()?,
            ]);
        }
        skins.push(Skin {
            joints,
            skeleton,
            inverse,
        });
    }

    let root_count = r.u32()? as usize;
    ensure(
        root_count <= MAX_RIG_NODES
            && root_count
                .checked_mul(4)
                .is_some_and(|min_b| min_b <= r.remaining()),
        "invalid rig root count",
    )?;
    let mut roots = Vec::with_capacity(root_count);
    for _ in 0..root_count {
        roots.push(r.u32()? as usize);
    }

    let diagnostic = if r.bool()? {
        Some(r.string(MAX_DIAGNOSTIC_LEN)?)
    } else {
        None
    };

    r.done()?;
    let rig = Rig {
        nodes,
        skins,
        roots,
        diagnostic,
    };
    rig.order()?;
    Ok(rig)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::{Mat4, Quat, Vec3};

    fn build_rig(bone_count: usize, with_diagnostic: bool) -> Rig {
        let mut nodes = Vec::with_capacity(bone_count);
        for i in 0..bone_count {
            let parent = if i == 0 { None } else { Some((i - 1) / 2) };
            let rot = Quat::from_rotation_y((i as f32) * 0.05).normalize();
            nodes.push(Node {
                name: format!("Joint_{i:02}"),
                parent,
                mesh: (i == 0).then_some(0),
                skin: (i == 0).then_some(0),
                translation: [0.0, if i == 0 { 0.0 } else { 0.12 }, (i as f32) * 0.01],
                rotation: rot.to_array(),
                scale: [1.0, 1.0, 1.0],
            });
        }
        let joints_a: Vec<usize> = (0..bone_count).collect();
        let inverse_a: Vec<[f32; 16]> = joints_a
            .iter()
            .map(|&j| {
                Mat4::from_translation(Vec3::new(0.0, -(j as f32) * 0.12, 0.0)).to_cols_array()
            })
            .collect();
        let mut skins = vec![Skin {
            joints: joints_a,
            skeleton: Some(0),
            inverse: inverse_a,
        }];
        if bone_count >= 4 {
            let joints_b: Vec<usize> = (0..4).collect();
            let inverse_b: Vec<[f32; 16]> = joints_b
                .iter()
                .map(|&j| {
                    Mat4::from_rotation_translation(
                        Quat::from_rotation_x(j as f32 * 0.1),
                        Vec3::new(0.1 * j as f32, 0.0, 0.0),
                    )
                    .to_cols_array()
                })
                .collect();
            skins.push(Skin {
                joints: joints_b,
                skeleton: None,
                inverse: inverse_b,
            });
            nodes[1].skin = Some(1);
        }
        Rig {
            nodes,
            skins,
            roots: vec![0],
            diagnostic: with_diagnostic.then(|| "normalized bind pose".into()),
        }
    }

    #[test]
    fn rig_binary_roundtrip_multi_skin_and_diagnostic() {
        for diag in [false, true] {
            let rig = build_rig(12, diag);
            let encoded = encode_rig_binary(&rig).unwrap();
            assert_eq!(&encoded[..8], RIG_BINARY_MAGIC);
            assert_eq!(&encoded[8..12], &RIG_BINARY_VERSION.to_le_bytes());
            let decoded = decode_rig_binary(&encoded).unwrap();
            assert_eq!(decoded, rig);
        }

        let empty = Rig::default();
        let empty_bytes = encode_rig_binary(&empty).unwrap();
        assert_eq!(decode_rig_binary(&empty_bytes).unwrap(), empty);
    }

    #[test]
    fn rig_binary_smaller_than_json_and_faster_on_64_bones() {
        let rig = build_rig(64, false);
        let bin = encode_rig_binary(&rig).unwrap();
        let json = serde_json::to_vec(&rig).unwrap();
        assert!(
            bin.len() < json.len(),
            "expected binary rig ({}) to be smaller than json ({})",
            bin.len(),
            json.len()
        );
        assert_eq!(decode_rig_binary(&bin).unwrap(), rig);

        #[cfg(not(target_arch = "wasm32"))]
        {
            use std::hint::black_box;
            use std::time::Instant;

            for _ in 0..10 {
                black_box(decode_rig_binary(black_box(&bin)).unwrap());
                black_box(serde_json::from_slice::<Rig>(black_box(&json)).unwrap());
            }

            let iters = 200usize;
            let t_bin = Instant::now();
            for _ in 0..iters {
                let decoded = decode_rig_binary(black_box(&bin)).unwrap();
                black_box(decoded);
            }
            let bin_elapsed = t_bin.elapsed();

            let t_json = Instant::now();
            for _ in 0..iters {
                let decoded: Rig = serde_json::from_slice(black_box(&json)).unwrap();
                decoded.order().unwrap();
                black_box(decoded);
            }
            let json_elapsed = t_json.elapsed();

            assert!(
                bin_elapsed < json_elapsed,
                "expected binary rig decode ({bin_elapsed:?}) faster than JSON ({json_elapsed:?})"
            );
        }
    }

    #[test]
    fn rig_binary_rejects_corrupt_truncated_and_invalid_parent() {
        let rig = build_rig(6, true);
        let bytes = encode_rig_binary(&rig).unwrap();

        // Invalid magic.
        let mut bad_magic = bytes.clone();
        bad_magic[7] = b'9';
        assert!(decode_rig_binary(&bad_magic).is_err());

        // Unsupported version.
        let mut bad_ver = bytes.clone();
        bad_ver[8..12].copy_from_slice(&2u32.to_le_bytes());
        assert!(decode_rig_binary(&bad_ver).is_err());

        // Truncations and trailing data.
        for len in [0, 4, 8, 12, 20, bytes.len() / 2, bytes.len() - 1] {
            assert!(decode_rig_binary(&bytes[..len]).is_err());
        }
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(decode_rig_binary(&trailing).is_err());

        // Out-of-range parent index on node 0.
        // Header: magic (8) + version (4) + node_count (4) = 16;
        // Node 0 name: u32 len (4) + "Joint_00" (8) = 12 -> parent u32 at offset 28.
        let mut bad_parent = bytes.clone();
        bad_parent[28..32].copy_from_slice(&999u32.to_le_bytes());
        assert!(decode_rig_binary(&bad_parent).is_err());

        // Cyclic parent (node 0 -> 1, while node 1 -> 0).
        let mut cyclic = bytes.clone();
        cyclic[28..32].copy_from_slice(&1u32.to_le_bytes());
        assert!(decode_rig_binary(&cyclic).is_err());

        // Malicious huge node count must fail cleanly without OOM.
        let mut huge = bytes.clone();
        huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_rig_binary(&huge).is_err());
    }
}
