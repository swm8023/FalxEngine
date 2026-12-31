//! Offline Cook-time animation compression configuration and entry point for `falx-build`.

pub use falx_runtime::fileloader::clip_codec::{CompressedClip, CompressionStats, CompressionTier};
use falx_runtime::{
    fileloader::{clip_codec::compress_clip, cooked::AnimationClipAsset},
    foundation::Result,
    rig::Rig,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Per-model `.meta` animation compression settings with optional per-clip tier overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnimationCompressionConfig {
    #[serde(default)]
    pub tier: CompressionTier,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub clip_overrides: BTreeMap<String, CompressionTier>,
}

impl AnimationCompressionConfig {
    pub fn tier_for(&self, clip_name: &str) -> CompressionTier {
        self.clip_overrides
            .get(clip_name)
            .copied()
            .unwrap_or(self.tier)
    }

    pub fn is_default(&self) -> bool {
        self.tier == CompressionTier::default() && self.clip_overrides.is_empty()
    }
}

/// Compresses and validates an animation clip during Cook, returning both the quantized
/// `FLXANM02` payload and exact size/error statistics.
pub fn compress_for_cook(
    clip: &AnimationClipAsset,
    rest_rig: Option<&Rig>,
    tier: CompressionTier,
) -> Result<(CompressedClip, CompressionStats)> {
    let (compressed, stats) = compress_clip(clip, tier, rest_rig)?;
    compressed.validate()?;
    Ok((compressed, stats))
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::{
        fileloader::cooked::{TrackProperty, TransformTrack},
        rig::{Interpolation, Node},
    };
    use glam::Quat;
    use std::f32::consts::TAU;

    fn sample_rig_and_clip(bone_count: usize, key_count: usize) -> (Rig, AnimationClipAsset) {
        let duration = 3.0_f32;
        let nodes: Vec<Node> = (0..bone_count)
            .map(|b| Node {
                name: format!("Bone_{b:02}"),
                parent: (b > 0).then_some(b - 1),
                mesh: None,
                skin: None,
                translation: [0.0, 0.2, 0.0],
                rotation: Quat::IDENTITY.to_array(),
                scale: [1.0, 1.0, 1.0],
            })
            .collect();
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
            let phase = b as f32 * 0.41;
            let trans: Vec<[f32; 4]> = times
                .iter()
                .map(|&t| {
                    let u = t / duration;
                    if b == 0 {
                        [0.1 * (TAU * u).sin(), 0.2 + 0.05 * (TAU * u).cos(), 1.2 * u, 0.0]
                    } else {
                        [0.0, 0.2, 0.0, 0.0]
                    }
                })
                .collect();
            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::Translation,
                times: times.clone(),
                values: trans,
            });

            let rots: Vec<[f32; 4]> = times
                .iter()
                .map(|&t| {
                    let u = t / duration;
                    let ax = 0.45 * (TAU * u + phase).sin();
                    let ay = 0.25 * (2.0 * TAU * u + phase).cos();
                    Quat::from_euler(glam::EulerRot::XYZ, ax, ay, 0.0).to_array()
                })
                .collect();
            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::RotationQuat,
                times: times.clone(),
                values: rots,
            });

            tracks.push(TransformTrack {
                node_index: Some(b as u32),
                interpolation: Interpolation::Linear,
                target_node: format!("Bone_{b:02}"),
                property: TrackProperty::Scale,
                times: times.clone(),
                values: vec![[1.0, 1.0, 1.0, 0.0]; key_count],
            });
        }

        let clip = AnimationClipAsset {
            name: "RunCycle".into(),
            duration,
            looping: true,
            tracks,
            compressed: None,
        };
        (rig, clip)
    }

    #[test]
    fn config_override_lookup_and_serialization() {
        let default_cfg = AnimationCompressionConfig::default();
        assert!(default_cfg.is_default());
        assert_eq!(default_cfg.tier, CompressionTier::Standard);
        assert_eq!(default_cfg.tier_for("Walk"), CompressionTier::Standard);

        let mut overrides = BTreeMap::new();
        overrides.insert("CutsceneIntro".into(), CompressionTier::Lossless);
        overrides.insert("CrowdIdle".into(), CompressionTier::Compact);
        let cfg = AnimationCompressionConfig {
            tier: CompressionTier::High,
            clip_overrides: overrides,
        };
        assert!(!cfg.is_default());
        assert_eq!(cfg.tier_for("CutsceneIntro"), CompressionTier::Lossless);
        assert_eq!(cfg.tier_for("CrowdIdle"), CompressionTier::Compact);
        assert_eq!(cfg.tier_for("Walk"), CompressionTier::High);

        let toml_text = toml::to_string(&cfg).unwrap();
        let parsed: AnimationCompressionConfig = toml::from_str(&toml_text).unwrap();
        assert_eq!(parsed, cfg);

        let empty_parsed: AnimationCompressionConfig = toml::from_str("").unwrap();
        assert_eq!(empty_parsed, AnimationCompressionConfig::default());
    }

    #[test]
    fn cook_compression_report_and_tier_size_ordering() {
        let (rig, clip) = sample_rig_and_clip(16, 120);

        let (compact, compact_stats) =
            compress_for_cook(&clip, Some(&rig), CompressionTier::Compact).unwrap();
        let (standard, standard_stats) =
            compress_for_cook(&clip, Some(&rig), CompressionTier::Standard).unwrap();
        let (high, high_stats) =
            compress_for_cook(&clip, Some(&rig), CompressionTier::High).unwrap();
        let (lossless, lossless_stats) =
            compress_for_cook(&clip, Some(&rig), CompressionTier::Lossless).unwrap();

        for (compressed, stats) in [
            (&compact, &compact_stats),
            (&standard, &standard_stats),
            (&high, &high_stats),
            (&lossless, &lossless_stats),
        ] {
            assert_eq!(stats.tracks_original, clip.tracks.len());
            assert_eq!(stats.tracks_kept + stats.tracks_stripped, stats.tracks_original);
            assert_eq!(compressed.track_count(), stats.tracks_kept);
            assert_eq!(stats.compressed_bytes, compressed.encode().unwrap().len());
            assert!(stats.uncompressed_bytes > 0);
            assert!(stats.ratio > 1.0);
        }

        assert!(
            compact_stats.compressed_bytes <= standard_stats.compressed_bytes,
            "compact {} > standard {}",
            compact_stats.compressed_bytes,
            standard_stats.compressed_bytes
        );
        assert!(
            standard_stats.compressed_bytes <= high_stats.compressed_bytes,
            "standard {} > high {}",
            standard_stats.compressed_bytes,
            high_stats.compressed_bytes
        );
        assert!(
            high_stats.compressed_bytes <= lossless_stats.compressed_bytes,
            "high {} > lossless {}",
            high_stats.compressed_bytes,
            lossless_stats.compressed_bytes
        );

        assert!(lossless_stats.max_position_error <= 1e-4);
        assert!(lossless_stats.max_rotation_error_deg <= 1e-4);
        assert!(lossless_stats.max_scale_error <= 1e-4);
        assert!(standard_stats.max_position_error <= 0.001);
        assert!(standard_stats.max_rotation_error_deg <= 0.1);
    }
}
