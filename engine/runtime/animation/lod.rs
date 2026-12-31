//! Adaptive screen-size Update Rate Optimization (URO), CPU bone LOD decisions,
//! and distant crowd `Arc<[Mat4]>` skin-palette sharing.
use crate::{ecs::Resource, fileloader::uid::AssetUid, foundation::collections::HashMap};
use glam::{Mat4, Vec3};
use std::{f32::consts::PI, sync::Arc};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationLodTier {
    pub min_screen_height: f32,
    pub stride: u32,
    pub max_bone_lod: u8,
    pub allow_crowd_share: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AnimationCameraView {
    pub position: Vec3,
    pub forward: Vec3,
    pub view_proj: Mat4,
    pub proj_scale_y: f32,
    pub valid: bool,
}

impl AnimationCameraView {
    pub fn from_projection(position: Vec3, forward: Vec3, view_proj: Mat4, fov_y_rad: f32) -> Self {
        let forward_norm = forward.try_normalize();
        let valid = position.is_finite()
            && forward_norm.is_some()
            && view_proj.is_finite()
            && fov_y_rad.is_finite()
            && fov_y_rad > 0.0
            && fov_y_rad < PI;
        let proj_scale_y = if valid {
            0.5 / (fov_y_rad * 0.5).tan().max(1e-4)
        } else {
            0.0
        };
        Self {
            position,
            forward: forward_norm.unwrap_or(Vec3::NEG_Z),
            view_proj,
            proj_scale_y,
            valid,
        }
    }

    /// Evaluate the projected screen-height fraction in `[0.0, 1.0]` and frustum
    /// visibility for a bounding sphere `(center, radius)`. Uses Gribb-Hartmann
    /// frustum planes with sphere-radius margin so actors near viewport edges
    /// are not falsely culled.
    pub fn screen_height_ratio(&self, center: Vec3, radius: f32) -> (f32, bool) {
        if !self.valid {
            return (1.0, true);
        }
        if !center.is_finite() || !radius.is_finite() {
            return (0.0, false);
        }
        let r = radius.max(0.0);
        let r0 = self.view_proj.row(0);
        let r1 = self.view_proj.row(1);
        let r2 = self.view_proj.row(2);
        let r3 = self.view_proj.row(3);
        let planes = [
            r3 + r0, // left:   x + w >= 0
            r3 - r0, // right:  w - x >= 0
            r3 + r1, // bottom: y + w >= 0
            r3 - r1, // top:    w - y >= 0
            r2,      // near:   z >= 0 (DX/WebGPU/Vulkan [0, w] clip depth)
            r3 - r2, // far:    w - z >= 0
        ];
        let mut in_frustum = true;
        for plane in planes {
            let normal = plane.truncate();
            let len = normal.length();
            let signed = normal.dot(center) + plane.w;
            let outside = if len > 1e-6 {
                signed < -r * len
            } else {
                signed < 0.0
            };
            if outside {
                in_frustum = false;
                break;
            }
        }
        let dist = (center - self.position).length();
        let ratio = if r <= 0.0 {
            0.0
        } else if dist <= 1e-4 {
            1.0
        } else {
            ((2.0 * r * self.proj_scale_y) / dist).clamp(0.0, 1.0)
        };
        (ratio, in_frustum)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnimationLodDecision {
    pub stride: u32,
    pub max_bone_lod: u8,
    pub allow_crowd_share: bool,
    pub screen_height: f32,
    pub in_frustum: bool,
}

#[derive(Resource, Clone, Debug)]
pub struct AnimationLodPolicy {
    pub enabled: bool,
    pub tiers: Vec<AnimationLodTier>,
    pub offscreen_stride: u32,
    pub offscreen_bone_lod: u8,
    pub crowd_phase_buckets: u16,
    pub camera: AnimationCameraView,
}

impl Default for AnimationLodPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            tiers: vec![
                AnimationLodTier {
                    min_screen_height: 0.25,
                    stride: 1,
                    max_bone_lod: u8::MAX,
                    allow_crowd_share: false,
                },
                AnimationLodTier {
                    min_screen_height: 0.10,
                    stride: 2,
                    max_bone_lod: 1,
                    allow_crowd_share: false,
                },
                AnimationLodTier {
                    min_screen_height: 0.04,
                    stride: 4,
                    max_bone_lod: 0,
                    allow_crowd_share: true,
                },
                AnimationLodTier {
                    min_screen_height: 0.0,
                    stride: 6,
                    max_bone_lod: 0,
                    allow_crowd_share: true,
                },
            ],
            offscreen_stride: 6,
            offscreen_bone_lod: 0,
            crowd_phase_buckets: 16,
            camera: AnimationCameraView::default(),
        }
    }
}

impl AnimationLodPolicy {
    pub fn evaluate(
        &self,
        center: Vec3,
        radius: f32,
        hidden: bool,
        critical: bool,
        has_socket_event: bool,
    ) -> AnimationLodDecision {
        // REDLINE: critical actors and socket-event ticks always run at full precision.
        if critical || has_socket_event {
            return AnimationLodDecision {
                stride: 1,
                max_bone_lod: u8::MAX,
                allow_crowd_share: false,
                screen_height: 1.0,
                in_frustum: true,
            };
        }
        if hidden {
            return AnimationLodDecision {
                stride: self.offscreen_stride.max(1),
                max_bone_lod: self.offscreen_bone_lod,
                allow_crowd_share: false,
                screen_height: 0.0,
                in_frustum: false,
            };
        }
        if !self.enabled || !self.camera.valid {
            return AnimationLodDecision {
                stride: 1,
                max_bone_lod: u8::MAX,
                allow_crowd_share: false,
                screen_height: 1.0,
                in_frustum: true,
            };
        }
        let (screen_height, in_frustum) = self.camera.screen_height_ratio(center, radius);
        if !in_frustum {
            return AnimationLodDecision {
                stride: self.offscreen_stride.max(1),
                max_bone_lod: self.offscreen_bone_lod,
                allow_crowd_share: false,
                screen_height: 0.0,
                in_frustum: false,
            };
        }
        for tier in &self.tiers {
            if screen_height >= tier.min_screen_height {
                return AnimationLodDecision {
                    stride: tier.stride.max(1),
                    max_bone_lod: tier.max_bone_lod,
                    allow_crowd_share: tier.allow_crowd_share,
                    screen_height,
                    in_frustum: true,
                };
            }
        }
        if let Some(last) = self.tiers.last() {
            AnimationLodDecision {
                stride: last.stride.max(1),
                max_bone_lod: last.max_bone_lod,
                allow_crowd_share: last.allow_crowd_share,
                screen_height,
                in_frustum: true,
            }
        } else {
            AnimationLodDecision {
                stride: 1,
                max_bone_lod: u8::MAX,
                allow_crowd_share: false,
                screen_height,
                in_frustum: true,
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CrowdPoseKey {
    pub graph: AssetUid,
    pub mesh: AssetUid,
    pub skin: usize,
    pub state_hash: u64,
    pub phase_bucket: u16,
    pub max_bone_lod: u8,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CrowdPoolStats {
    pub entries: usize,
    pub hits: usize,
    pub misses: usize,
}

#[derive(Resource, Default)]
pub struct CrowdPosePool {
    entries: HashMap<CrowdPoseKey, Arc<[Mat4]>>,
    hits: usize,
    misses: usize,
    frame_generation: u64,
}

impl CrowdPosePool {
    pub fn begin_frame(&mut self) {
        self.entries.clear();
        self.hits = 0;
        self.misses = 0;
        self.frame_generation = self.frame_generation.wrapping_add(1);
    }

    pub fn get_or_insert(
        &mut self,
        key: CrowdPoseKey,
        build: impl FnOnce() -> Arc<[Mat4]>,
    ) -> Arc<[Mat4]> {
        if let Some(existing) = self.entries.get(&key) {
            self.hits += 1;
            return Arc::clone(existing);
        }
        self.misses += 1;
        let palette = build();
        self.entries.insert(key, Arc::clone(&palette));
        palette
    }

    pub fn quantize_phase(phase: f32, buckets: u16) -> u16 {
        if buckets <= 1 || !phase.is_finite() {
            return 0;
        }
        let wrapped = phase.rem_euclid(1.0);
        let norm = if wrapped >= 1.0 { 0.0 } else { wrapped };
        let bucket = (norm * f32::from(buckets)).floor() as u32;
        bucket.min(u32::from(buckets - 1)) as u16
    }

    pub fn stats(&self) -> CrowdPoolStats {
        CrowdPoolStats {
            entries: self.entries.len(),
            hits: self.hits,
            misses: self.misses,
        }
    }

    pub fn frame_generation(&self) -> u64 {
        self.frame_generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foundation::{CameraPose, collections::HashSet};
    use std::f32::consts::FRAC_PI_3;

    fn test_camera() -> AnimationCameraView {
        let pose = CameraPose {
            eye: [0.0, 1.0, 0.0],
            look_at: [0.0, 1.0, -10.0],
            fov_y: FRAC_PI_3,
            near: 0.1,
            far: 200.0,
        };
        let aspect = 16.0 / 9.0;
        let view_proj = pose.projection(aspect).view_projection();
        AnimationCameraView::from_projection(Vec3::new(0.0, 1.0, 0.0), Vec3::NEG_Z, view_proj, pose.fov_y)
    }

    #[test]
    fn screen_height_tier_transitions_across_distances_and_frustum() {
        let mut policy = AnimationLodPolicy::default();

        // Without a valid camera (headless default), evaluate stays full precision.
        let headless = policy.evaluate(Vec3::new(0.0, 1.0, -80.0), 1.0, false, false, false);
        assert_eq!(headless.stride, 1);
        assert_eq!(headless.max_bone_lod, u8::MAX);
        assert!(!headless.allow_crowd_share);
        assert!(headless.in_frustum);

        policy.camera = test_camera();
        assert!(policy.camera.valid);

        // Near (d = 4m, r = 1m => ~0.433 >= 0.25): full precision.
        let near = policy.evaluate(Vec3::new(0.0, 1.0, -4.0), 1.0, false, false, false);
        assert!(near.in_frustum);
        assert!(near.screen_height >= 0.25);
        assert_eq!(near.stride, 1);
        assert_eq!(near.max_bone_lod, u8::MAX);
        assert!(!near.allow_crowd_share);

        // Mid (d = 12m, r = 1m => ~0.144 in [0.10, 0.25)): stride 2, bone LOD 1.
        let mid = policy.evaluate(Vec3::new(0.0, 1.0, -12.0), 1.0, false, false, false);
        assert!(mid.in_frustum);
        assert!((0.10..0.25).contains(&mid.screen_height));
        assert_eq!(mid.stride, 2);
        assert_eq!(mid.max_bone_lod, 1);
        assert!(!mid.allow_crowd_share);

        // Far (d = 30m, r = 1m => ~0.058 in [0.04, 0.10)): stride 4, bone LOD 0, crowd share.
        let far = policy.evaluate(Vec3::new(0.0, 1.0, -30.0), 1.0, false, false, false);
        assert!(far.in_frustum);
        assert!((0.04..0.10).contains(&far.screen_height));
        assert_eq!(far.stride, 4);
        assert_eq!(far.max_bone_lod, 0);
        assert!(far.allow_crowd_share);

        // Very far (d = 80m, r = 1m => ~0.022 < 0.04): stride 6, bone LOD 0, crowd share.
        let very_far = policy.evaluate(Vec3::new(0.0, 1.0, -80.0), 1.0, false, false, false);
        assert!(very_far.in_frustum);
        assert!(very_far.screen_height < 0.04);
        assert_eq!(very_far.stride, 6);
        assert_eq!(very_far.max_bone_lod, 0);
        assert!(very_far.allow_crowd_share);

        // Behind camera -> offscreen tier.
        let behind = policy.evaluate(Vec3::new(0.0, 1.0, 10.0), 1.0, false, false, false);
        assert!(!behind.in_frustum);
        assert_eq!(behind.stride, policy.offscreen_stride);
        assert_eq!(behind.max_bone_lod, policy.offscreen_bone_lod);
        assert!(!behind.allow_crowd_share);

        // Far outside horizontal frustum -> offscreen.
        let outside = policy.evaluate(Vec3::new(50.0, 1.0, -10.0), 1.0, false, false, false);
        assert!(!outside.in_frustum);

        // Sphere overlapping viewport edge (half-width at d=10 is ~10.26) stays in frustum.
        let edge = policy.evaluate(Vec3::new(10.7, 1.0, -10.0), 1.0, false, false, false);
        assert!(edge.in_frustum);

        // Hidden actor even right in front of camera -> offscreen tier.
        let hidden = policy.evaluate(Vec3::new(0.0, 1.0, -4.0), 1.0, true, false, false);
        assert!(!hidden.in_frustum);
        assert_eq!(hidden.stride, policy.offscreen_stride);
        assert_eq!(hidden.max_bone_lod, policy.offscreen_bone_lod);
        assert!(!hidden.allow_crowd_share);

        // Disabled policy restores full precision for visible actors.
        policy.enabled = false;
        let disabled = policy.evaluate(Vec3::new(0.0, 1.0, -80.0), 1.0, false, false, false);
        assert_eq!(disabled.stride, 1);
        assert_eq!(disabled.max_bone_lod, u8::MAX);
        assert!(!disabled.allow_crowd_share);
    }

    #[test]
    fn critical_and_socket_event_actors_preserve_full_precision_redline() {
        let policy = AnimationLodPolicy {
            camera: test_camera(),
            ..AnimationLodPolicy::default()
        };

        for (center, hidden) in [
            (Vec3::new(0.0, 1.0, -80.0), false), // very far
            (Vec3::new(0.0, 1.0, 20.0), false),  // behind camera
            (Vec3::new(0.0, 1.0, -4.0), true),   // hidden
        ] {
            let crit = policy.evaluate(center, 1.0, hidden, true, false);
            assert_eq!(crit.stride, 1);
            assert_eq!(crit.max_bone_lod, u8::MAX);
            assert!(!crit.allow_crowd_share);
            assert!(crit.in_frustum);

            let sock = policy.evaluate(center, 1.0, hidden, false, true);
            assert_eq!(sock.stride, 1);
            assert_eq!(sock.max_bone_lod, u8::MAX);
            assert!(!sock.allow_crowd_share);
            assert!(sock.in_frustum);
        }
    }

    #[test]
    fn crowd_pose_pool_collapses_500_actors_into_at_most_16_shared_palettes() {
        let mut pool = CrowdPosePool::default();
        let graph = AssetUid::deterministic("crowd-test", "graph");
        let mesh = AssetUid::deterministic("crowd-test", "mesh");
        let buckets = 16_u16;

        let mut builds = 0usize;
        let mut unique_ptrs = HashSet::new();

        for actor in 0..500usize {
            let phase = (actor as f32) / 500.0;
            let phase_bucket = CrowdPosePool::quantize_phase(phase, buckets);
            assert!(phase_bucket < buckets);
            let key = CrowdPoseKey {
                graph,
                mesh,
                skin: 0,
                state_hash: 0x1234_5678,
                phase_bucket,
                max_bone_lod: 0,
            };
            let palette = pool.get_or_insert(key, || {
                builds += 1;
                Arc::from(vec![Mat4::from_translation(Vec3::X * f32::from(phase_bucket)); 4])
            });
            unique_ptrs.insert(Arc::as_ptr(&palette) as *const Mat4 as usize);
        }

        assert!(unique_ptrs.len() <= 16);
        assert_eq!(unique_ptrs.len(), 16);
        assert_eq!(builds, 16);
        assert_eq!(
            pool.stats(),
            CrowdPoolStats {
                entries: 16,
                hits: 484,
                misses: 16,
            }
        );

        pool.begin_frame();
        assert_eq!(pool.frame_generation(), 1);
        assert_eq!(pool.stats(), CrowdPoolStats::default());

        // Phase quantization edge cases stay strictly in bounds.
        assert_eq!(CrowdPosePool::quantize_phase(0.0, 16), 0);
        assert_eq!(CrowdPosePool::quantize_phase(1.0, 16), 0);
        assert_eq!(CrowdPosePool::quantize_phase(1.25, 16), 4);
        assert_eq!(CrowdPosePool::quantize_phase(-0.25, 16), 12);
        assert_eq!(CrowdPosePool::quantize_phase(-1e-9, 16), 0);
        assert_eq!(CrowdPosePool::quantize_phase(f32::NAN, 16), 0);
        assert_eq!(CrowdPosePool::quantize_phase(0.5, 0), 0);
        assert_eq!(CrowdPosePool::quantize_phase(0.5, 1), 0);
    }
}
