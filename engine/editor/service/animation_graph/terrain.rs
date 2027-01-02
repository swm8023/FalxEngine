//! Procedural preview terrain presets for 3D animation workbench testing.
//! Each preset produces both a valid renderable `MeshAsset` and an exact
//! analytic `sample_ground` query whose surface height and normal match the mesh.
use falx_runtime::{
    animation::GroundHit,
    fileloader::{
        cooked::{MeshAsset, MeshVertex, SubMesh},
        uid::builtin_uids,
    },
    foundation::{Result, ensure, math::Vec3},
};
use serde::{Deserialize, Serialize};

const TERRAIN_HALF_EXTENT: f32 = 4.0;
const SLOPE_MIN_DEG: f32 = -45.0;
const SLOPE_MAX_DEG: f32 = 45.0;
const DEFAULT_SLOPE_DEG: f32 = 20.0;
const STEP_HEIGHT_MIN: f32 = 0.02;
const STEP_HEIGHT_MAX: f32 = 0.5;
const DEFAULT_STEP_HEIGHT: f32 = 0.12;
const STEP_DEPTH_MIN: f32 = 0.1;
const STEP_DEPTH_MAX: f32 = 1.0;
const DEFAULT_STEP_DEPTH: f32 = 0.30;
const WALL_DISTANCE_MIN: f32 = 0.3;
const WALL_DISTANCE_MAX: f32 = 6.0;
const DEFAULT_WALL_DISTANCE: f32 = 1.5;
const WALL_HEIGHT: f32 = 2.4;
const WALL_THICKNESS: f32 = 0.30;
const WALL_HALF_WIDTH: f32 = 2.5;

const FLOOR_COLOR: [f32; 4] = [0.74, 0.77, 0.82, 1.0];
const OBSTACLE_COLOR: [f32; 4] = [0.50, 0.54, 0.60, 1.0];

fn default_slope_deg() -> f32 {
    DEFAULT_SLOPE_DEG
}

fn default_step_height() -> f32 {
    DEFAULT_STEP_HEIGHT
}

fn default_step_depth() -> f32 {
    DEFAULT_STEP_DEPTH
}

fn default_wall_distance() -> f32 {
    DEFAULT_WALL_DISTANCE
}

fn clamp_finite(value: f32, default: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

/// Test environment presets mounted into `WORLD_MODEL_PREVIEW` for tuning
/// `Ground` foot locking, pelvis adaptation, slope limits, and motion warping.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PreviewTerrainPreset {
    #[default]
    Flat,
    Slope {
        #[serde(default = "default_slope_deg")]
        angle_deg: f32,
    },
    Stairs {
        #[serde(default = "default_step_height")]
        step_height: f32,
        #[serde(default = "default_step_depth")]
        step_depth: f32,
    },
    Wall {
        #[serde(default = "default_wall_distance")]
        distance: f32,
    },
}

impl PreviewTerrainPreset {
    fn sanitized(self) -> Self {
        match self {
            Self::Flat => Self::Flat,
            Self::Slope { angle_deg } => Self::Slope {
                angle_deg: clamp_finite(angle_deg, DEFAULT_SLOPE_DEG, SLOPE_MIN_DEG, SLOPE_MAX_DEG),
            },
            Self::Stairs {
                step_height,
                step_depth,
            } => Self::Stairs {
                step_height: clamp_finite(
                    step_height,
                    DEFAULT_STEP_HEIGHT,
                    STEP_HEIGHT_MIN,
                    STEP_HEIGHT_MAX,
                ),
                step_depth: clamp_finite(
                    step_depth,
                    DEFAULT_STEP_DEPTH,
                    STEP_DEPTH_MIN,
                    STEP_DEPTH_MAX,
                ),
            },
            Self::Wall { distance } => Self::Wall {
                distance: clamp_finite(
                    distance,
                    DEFAULT_WALL_DISTANCE,
                    WALL_DISTANCE_MIN,
                    WALL_DISTANCE_MAX,
                ),
            },
        }
    }

    pub fn validate(&self) -> Result<()> {
        match *self {
            Self::Flat => Ok(()),
            Self::Slope { angle_deg } => ensure(
                angle_deg.is_finite() && (SLOPE_MIN_DEG..=SLOPE_MAX_DEG).contains(&angle_deg),
                "slope angle_deg must be finite and within -45.0..=45.0",
            ),
            Self::Stairs {
                step_height,
                step_depth,
            } => {
                ensure(
                    step_height.is_finite()
                        && (STEP_HEIGHT_MIN..=STEP_HEIGHT_MAX).contains(&step_height),
                    "stairs step_height must be finite and within 0.02..=0.5",
                )?;
                ensure(
                    step_depth.is_finite()
                        && (STEP_DEPTH_MIN..=STEP_DEPTH_MAX).contains(&step_depth),
                    "stairs step_depth must be finite and within 0.1..=1.0",
                )
            }
            Self::Wall { distance } => ensure(
                distance.is_finite() && (WALL_DISTANCE_MIN..=WALL_DISTANCE_MAX).contains(&distance),
                "wall distance must be finite and within 0.3..=6.0",
            ),
        }
    }

    /// Analytic ground height and outward surface normal matching `build_terrain_mesh`.
    pub fn sample_ground(&self, pos: Vec3) -> GroundHit {
        let x = if pos.x.is_finite() { pos.x } else { 0.0 };
        let z = if pos.z.is_finite() { pos.z } else { 0.0 };
        match self.sanitized() {
            Self::Flat | Self::Wall { .. } => GroundHit {
                position: Vec3::new(x, 0.0, z),
                normal: Vec3::Y,
            },
            Self::Slope { angle_deg } => {
                let rad = angle_deg.to_radians();
                let (sin_a, cos_a) = rad.sin_cos();
                let y = z * rad.tan();
                GroundHit {
                    position: Vec3::new(x, y, z),
                    normal: Vec3::new(0.0, cos_a, -sin_a).normalize(),
                }
            }
            Self::Stairs {
                step_height,
                step_depth,
            } => {
                let y = if z <= 0.0 {
                    0.0
                } else {
                    let step = (z / step_depth).floor() + 1.0;
                    step * step_height
                };
                GroundHit {
                    position: Vec3::new(x, y, z),
                    normal: Vec3::Y,
                }
            }
        }
    }

    /// Builds a valid static `MeshAsset` matching the analytic surface of this preset.
    pub fn build_terrain_mesh(&self) -> MeshAsset {
        let mut builder = MeshBuilder::new();
        let half = TERRAIN_HALF_EXTENT;
        match self.sanitized() {
            Self::Flat => {
                builder.push_quad(
                    [
                        Vec3::new(-half, 0.0, half),
                        Vec3::new(half, 0.0, half),
                        Vec3::new(half, 0.0, -half),
                        Vec3::new(-half, 0.0, -half),
                    ],
                    Vec3::Y,
                    FLOOR_COLOR,
                );
                builder.finish("terrain_flat")
            }
            Self::Slope { angle_deg } => {
                let rad = angle_deg.to_radians();
                let (sin_a, cos_a) = rad.sin_cos();
                let tan_a = rad.tan();
                let y_pos = half * tan_a;
                let y_neg = -half * tan_a;
                let normal = Vec3::new(0.0, cos_a, -sin_a).normalize();
                builder.push_quad(
                    [
                        Vec3::new(-half, y_pos, half),
                        Vec3::new(half, y_pos, half),
                        Vec3::new(half, y_neg, -half),
                        Vec3::new(-half, y_neg, -half),
                    ],
                    normal,
                    FLOOR_COLOR,
                );
                builder.finish("terrain_slope")
            }
            Self::Stairs {
                step_height,
                step_depth,
            } => {
                // Flat approach platform covering z in [-half, 0].
                builder.push_quad(
                    [
                        Vec3::new(-half, 0.0, 0.0),
                        Vec3::new(half, 0.0, 0.0),
                        Vec3::new(half, 0.0, -half),
                        Vec3::new(-half, 0.0, -half),
                    ],
                    Vec3::Y,
                    FLOOR_COLOR,
                );

                let step_count = (half / step_depth).ceil().max(1.0) as usize;
                for k in 1..=step_count {
                    let z0 = (k - 1) as f32 * step_depth;
                    let z1 = k as f32 * step_depth;
                    let y0 = (k - 1) as f32 * step_height;
                    let y1 = k as f32 * step_height;

                    // Vertical riser facing -Z toward the approaching character.
                    builder.push_quad(
                        [
                            Vec3::new(half, y0, z0),
                            Vec3::new(-half, y0, z0),
                            Vec3::new(-half, y1, z0),
                            Vec3::new(half, y1, z0),
                        ],
                        -Vec3::Z,
                        OBSTACLE_COLOR,
                    );

                    // Horizontal tread facing +Y matching sample_ground height.
                    builder.push_quad(
                        [
                            Vec3::new(-half, y1, z1),
                            Vec3::new(half, y1, z1),
                            Vec3::new(half, y1, z0),
                            Vec3::new(-half, y1, z0),
                        ],
                        Vec3::Y,
                        FLOOR_COLOR,
                    );

                    // Right (+X) and left (-X) side cheeks closing the step volume.
                    builder.push_quad(
                        [
                            Vec3::new(half, 0.0, z1),
                            Vec3::new(half, 0.0, z0),
                            Vec3::new(half, y1, z0),
                            Vec3::new(half, y1, z1),
                        ],
                        Vec3::X,
                        OBSTACLE_COLOR,
                    );
                    builder.push_quad(
                        [
                            Vec3::new(-half, 0.0, z0),
                            Vec3::new(-half, 0.0, z1),
                            Vec3::new(-half, y1, z1),
                            Vec3::new(-half, y1, z0),
                        ],
                        -Vec3::X,
                        OBSTACLE_COLOR,
                    );
                }

                // Back face closing the staircase at z_end.
                let z_end = step_count as f32 * step_depth;
                let y_top = step_count as f32 * step_height;
                builder.push_quad(
                    [
                        Vec3::new(-half, 0.0, z_end),
                        Vec3::new(half, 0.0, z_end),
                        Vec3::new(half, y_top, z_end),
                        Vec3::new(-half, y_top, z_end),
                    ],
                    Vec3::Z,
                    OBSTACLE_COLOR,
                );
                builder.finish("terrain_stairs")
            }
            Self::Wall { distance } => {
                let z0 = distance;
                let z1 = distance + WALL_THICKNESS;
                let floor_z_max = half.max(z1 + 0.5);
                let hw = WALL_HALF_WIDTH;
                let h = WALL_HEIGHT;

                // Flat ground floor at y = 0.
                builder.push_quad(
                    [
                        Vec3::new(-half, 0.0, floor_z_max),
                        Vec3::new(half, 0.0, floor_z_max),
                        Vec3::new(half, 0.0, -half),
                        Vec3::new(-half, 0.0, -half),
                    ],
                    Vec3::Y,
                    FLOOR_COLOR,
                );

                // Vertical obstacle wall box whose front face lies exactly at z = distance.
                // Front (-Z)
                builder.push_quad(
                    [
                        Vec3::new(hw, 0.0, z0),
                        Vec3::new(-hw, 0.0, z0),
                        Vec3::new(-hw, h, z0),
                        Vec3::new(hw, h, z0),
                    ],
                    -Vec3::Z,
                    OBSTACLE_COLOR,
                );
                // Back (+Z)
                builder.push_quad(
                    [
                        Vec3::new(-hw, 0.0, z1),
                        Vec3::new(hw, 0.0, z1),
                        Vec3::new(hw, h, z1),
                        Vec3::new(-hw, h, z1),
                    ],
                    Vec3::Z,
                    OBSTACLE_COLOR,
                );
                // Right (+X)
                builder.push_quad(
                    [
                        Vec3::new(hw, 0.0, z1),
                        Vec3::new(hw, 0.0, z0),
                        Vec3::new(hw, h, z0),
                        Vec3::new(hw, h, z1),
                    ],
                    Vec3::X,
                    OBSTACLE_COLOR,
                );
                // Left (-X)
                builder.push_quad(
                    [
                        Vec3::new(-hw, 0.0, z0),
                        Vec3::new(-hw, 0.0, z1),
                        Vec3::new(-hw, h, z1),
                        Vec3::new(-hw, h, z0),
                    ],
                    -Vec3::X,
                    OBSTACLE_COLOR,
                );
                // Top (+Y)
                builder.push_quad(
                    [
                        Vec3::new(-hw, h, z1),
                        Vec3::new(hw, h, z1),
                        Vec3::new(hw, h, z0),
                        Vec3::new(-hw, h, z0),
                    ],
                    Vec3::Y,
                    OBSTACLE_COLOR,
                );
                builder.finish("terrain_wall")
            }
        }
    }
}

struct MeshBuilder {
    vertices: Vec<MeshVertex>,
    indices: Vec<u32>,
    aabb_min: Vec3,
    aabb_max: Vec3,
}

impl MeshBuilder {
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            indices: Vec::new(),
            aabb_min: Vec3::splat(f32::INFINITY),
            aabb_max: Vec3::splat(f32::NEG_INFINITY),
        }
    }

    fn push_quad(&mut self, corners: [Vec3; 4], normal: Vec3, color: [f32; 4]) {
        let n = normal.normalize_or(Vec3::Y);
        let edge_u = corners[1] - corners[0];
        let edge_v = corners[3] - corners[0];
        let u_len = edge_u.length();
        let v_len = edge_v.length();
        let raw_t = edge_u.normalize_or(n.any_orthonormal_vector());
        let tan = (raw_t - n * raw_t.dot(n))
            .try_normalize()
            .unwrap_or_else(|| n.any_orthonormal_vector());
        let tangent = [tan.x, tan.y, tan.z, 1.0];
        let uvs = [[0.0, v_len], [u_len, v_len], [u_len, 0.0], [0.0, 0.0]];

        let base = self.vertices.len() as u32;
        for (corner, uv) in corners.into_iter().zip(uvs) {
            self.aabb_min = self.aabb_min.min(corner);
            self.aabb_max = self.aabb_max.max(corner);
            self.vertices.push(MeshVertex {
                position: corner.to_array(),
                normal: n.to_array(),
                tangent,
                uv,
                lightmap_uv: [0.0, 0.0],
                color,
                extra_uv: [0.0; 4],
            });
        }
        self.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    fn finish(self, name: &str) -> MeshAsset {
        let (aabb_min, aabb_max) = if self.vertices.is_empty() {
            ([0.0; 3], [0.0; 3])
        } else {
            (self.aabb_min.to_array(), self.aabb_max.to_array())
        };
        let index_count = self.indices.len() as u32;
        MeshAsset {
            hybrid: None,
            binding: None,
            morph_targets: None,
            vertices: self.vertices,
            indices: self.indices,
            submeshes: vec![SubMesh {
                slot_id: "terrain".into(),
                name: name.into(),
                first_index: 0,
                index_count,
                base_vertex: 0,
                default_material: Some(builtin_uids::default_material()),
                aabb_min,
                aabb_max,
            }],
            aabb_min,
            aabb_max,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn assert_valid_terrain_mesh(mesh: &MeshAsset) {
        assert!(mesh.validate().is_ok());
        assert!(mesh.binding.is_none());
        assert!(mesh.morph_targets.is_none());
        assert_eq!(mesh.submeshes.len(), 1);
        let sub = &mesh.submeshes[0];
        assert_eq!(sub.slot_id, "terrain");
        assert_eq!(sub.default_material, Some(builtin_uids::default_material()));
        assert_eq!(sub.first_index, 0);
        assert_eq!(sub.index_count as usize, mesh.indices.len());
        assert_eq!(sub.base_vertex, 0);
        assert_eq!(sub.aabb_min, mesh.aabb_min);
        assert_eq!(sub.aabb_max, mesh.aabb_max);

        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for v in &mesh.vertices {
            let p = Vec3::from_array(v.position);
            let n = Vec3::from_array(v.normal);
            let t = Vec3::new(v.tangent[0], v.tangent[1], v.tangent[2]);
            assert!(p.is_finite() && n.is_finite() && t.is_finite());
            assert!(v.tangent[3].is_finite() && v.uv.iter().all(|c| c.is_finite()));
            assert!((n.length() - 1.0).abs() < 1e-5, "non-unit normal: {n:?}");
            assert!((t.length() - 1.0).abs() < 1e-5, "non-unit tangent: {t:?}");
            assert!(n.dot(t).abs() < 1e-5, "tangent not orthogonal to normal");
            min = min.min(p);
            max = max.max(p);
        }
        assert!(Vec3::from_array(mesh.aabb_min).abs_diff_eq(min, 1e-6));
        assert!(Vec3::from_array(mesh.aabb_max).abs_diff_eq(max, 1e-6));

        for tri in mesh.indices.chunks_exact(3) {
            let a = Vec3::from_array(mesh.vertices[tri[0] as usize].position);
            let b = Vec3::from_array(mesh.vertices[tri[1] as usize].position);
            let c = Vec3::from_array(mesh.vertices[tri[2] as usize].position);
            let n = Vec3::from_array(mesh.vertices[tri[0] as usize].normal);
            let cross = (b - a).cross(c - a);
            assert!(
                cross.dot(n) > 0.0,
                "triangle winding disagrees with outward normal: cross={cross:?}, n={n:?}"
            );
        }
    }

    #[test]
    fn serde_defaults_roundtrip_and_rejects_unknown_fields() {
        let flat: PreviewTerrainPreset = serde_json::from_value(json!({"kind": "flat"})).unwrap();
        assert_eq!(flat, PreviewTerrainPreset::Flat);
        assert_eq!(PreviewTerrainPreset::default(), PreviewTerrainPreset::Flat);

        let slope: PreviewTerrainPreset = serde_json::from_value(json!({"kind": "slope"})).unwrap();
        assert_eq!(slope, PreviewTerrainPreset::Slope { angle_deg: 20.0 });

        let stairs: PreviewTerrainPreset =
            serde_json::from_value(json!({"kind": "stairs"})).unwrap();
        assert_eq!(
            stairs,
            PreviewTerrainPreset::Stairs {
                step_height: 0.12,
                step_depth: 0.30,
            }
        );

        let wall: PreviewTerrainPreset = serde_json::from_value(json!({"kind": "wall"})).unwrap();
        assert_eq!(wall, PreviewTerrainPreset::Wall { distance: 1.5 });

        for preset in [flat, slope, stairs, wall] {
            let encoded = serde_json::to_value(preset).unwrap();
            let decoded: PreviewTerrainPreset = serde_json::from_value(encoded).unwrap();
            assert_eq!(decoded, preset);
        }

        assert!(
            serde_json::from_value::<PreviewTerrainPreset>(json!({
                "kind": "wall",
                "distance": 1.5,
                "extra": true
            }))
            .is_err()
        );
    }

    #[test]
    fn validate_checks_ranges_and_finiteness() {
        assert!(PreviewTerrainPreset::Flat.validate().is_ok());
        assert!(PreviewTerrainPreset::Slope { angle_deg: -45.0 }.validate().is_ok());
        assert!(PreviewTerrainPreset::Slope { angle_deg: 45.0 }.validate().is_ok());
        assert!(PreviewTerrainPreset::Slope { angle_deg: 45.1 }.validate().is_err());
        assert!(PreviewTerrainPreset::Slope { angle_deg: f32::NAN }.validate().is_err());

        assert!(
            PreviewTerrainPreset::Stairs {
                step_height: 0.02,
                step_depth: 0.1,
            }
            .validate()
            .is_ok()
        );
        assert!(
            PreviewTerrainPreset::Stairs {
                step_height: 0.5,
                step_depth: 1.0,
            }
            .validate()
            .is_ok()
        );
        assert!(
            PreviewTerrainPreset::Stairs {
                step_height: 0.01,
                step_depth: 0.3,
            }
            .validate()
            .is_err()
        );
        assert!(
            PreviewTerrainPreset::Stairs {
                step_height: 0.12,
                step_depth: 1.5,
            }
            .validate()
            .is_err()
        );

        assert!(PreviewTerrainPreset::Wall { distance: 0.3 }.validate().is_ok());
        assert!(PreviewTerrainPreset::Wall { distance: 6.0 }.validate().is_ok());
        assert!(PreviewTerrainPreset::Wall { distance: 0.29 }.validate().is_err());
        assert!(PreviewTerrainPreset::Wall { distance: f32::INFINITY }.validate().is_err());
    }

    #[test]
    fn flat_mesh_and_ground_match_exactly() {
        let preset = PreviewTerrainPreset::Flat;
        let mesh = preset.build_terrain_mesh();
        assert_valid_terrain_mesh(&mesh);
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.aabb_min, [-4.0, 0.0, -4.0]);
        assert_eq!(mesh.aabb_max, [4.0, 0.0, 4.0]);

        for v in &mesh.vertices {
            let p = Vec3::from_array(v.position);
            let hit = preset.sample_ground(p);
            assert!((hit.position.y - p.y).abs() < 1e-6);
            assert!(hit.normal.abs_diff_eq(Vec3::from_array(v.normal), 1e-6));
        }
    }

    #[test]
    fn slope_mesh_and_ground_match_across_angles() {
        for angle_deg in [-45.0, -20.0, 0.0, 20.0, 45.0] {
            let preset = PreviewTerrainPreset::Slope { angle_deg };
            assert!(preset.validate().is_ok());
            let mesh = preset.build_terrain_mesh();
            assert_valid_terrain_mesh(&mesh);

            // Origin always lies on the ramp.
            let origin_hit = preset.sample_ground(Vec3::ZERO);
            assert!(origin_hit.position.y.abs() < 1e-6);
            if angle_deg > 0.0 {
                assert!(preset.sample_ground(Vec3::Z).position.y > 0.0);
            } else if angle_deg < 0.0 {
                assert!(preset.sample_ground(Vec3::Z).position.y < 0.0);
            }

            for v in &mesh.vertices {
                let p = Vec3::from_array(v.position);
                let hit = preset.sample_ground(p);
                assert!(
                    (hit.position.y - p.y).abs() < 1e-5,
                    "angle={angle_deg}: vertex y={} != sample y={}",
                    p.y,
                    hit.position.y
                );
                assert!(
                    hit.normal.abs_diff_eq(Vec3::from_array(v.normal), 1e-5),
                    "angle={angle_deg}: vertex normal={:?} != sample normal={:?}",
                    v.normal,
                    hit.normal
                );
            }
        }
    }

    #[test]
    fn stairs_mesh_and_ground_match_for_landing_treads_and_risers() {
        let preset = PreviewTerrainPreset::Stairs {
            step_height: 0.15,
            step_depth: 0.40,
        };
        assert!(preset.validate().is_ok());
        let mesh = preset.build_terrain_mesh();
        assert_valid_terrain_mesh(&mesh);

        // Landing platform for z <= 0 stays at y = 0.
        for z in [-3.5, -1.0, 0.0] {
            let hit = preset.sample_ground(Vec3::new(0.5, 2.0, z));
            assert!(hit.position.y.abs() < 1e-6);
            assert!(hit.normal.abs_diff_eq(Vec3::Y, 1e-6));
        }

        // Every upward-facing quad (landing + treads) must match sample_ground at its center
        // and share uniform vertex height and +Y normal.
        let mut upward_quads = 0usize;
        let mut riser_quads = 0usize;
        for quad in mesh.vertices.chunks_exact(4) {
            let n = Vec3::from_array(quad[0].normal);
            if n.y > 0.5 {
                upward_quads += 1;
                let center = quad
                    .iter()
                    .map(|v| Vec3::from_array(v.position))
                    .sum::<Vec3>()
                    * 0.25;
                let hit = preset.sample_ground(center);
                assert!(hit.normal.abs_diff_eq(n, 1e-6));
                for v in quad {
                    assert!(
                        (v.position[1] - hit.position.y).abs() < 1e-5,
                        "tread vertex y={} != sample_ground({center:?}) y={}",
                        v.position[1],
                        hit.position.y
                    );
                }
            } else if n.z < -0.5 {
                riser_quads += 1;
                assert!(n.abs_diff_eq(-Vec3::Z, 1e-6));
            }
        }
        let expected_steps = (TERRAIN_HALF_EXTENT / 0.40_f32).ceil() as usize;
        assert_eq!(upward_quads, 1 + expected_steps);
        assert_eq!(riser_quads, expected_steps);
    }

    #[test]
    fn wall_mesh_and_ground_match_floor_and_wall_plane() {
        for distance in [0.3, 1.5, 6.0] {
            let preset = PreviewTerrainPreset::Wall { distance };
            assert!(preset.validate().is_ok());
            let mesh = preset.build_terrain_mesh();
            assert_valid_terrain_mesh(&mesh);

            // First quad is the ground floor at y = 0.
            for v in &mesh.vertices[..4] {
                let p = Vec3::from_array(v.position);
                let hit = preset.sample_ground(p);
                assert!((hit.position.y - p.y).abs() < 1e-6);
                assert!(hit.normal.abs_diff_eq(Vec3::from_array(v.normal), 1e-6));
            }

            // Second quad is the vertical front wall face positioned at z = distance facing -Z.
            for v in &mesh.vertices[4..8] {
                assert!(
                    (v.position[2] - distance).abs() < 1e-6,
                    "wall front face z={} != distance={distance}",
                    v.position[2]
                );
                assert!(Vec3::from_array(v.normal).abs_diff_eq(-Vec3::Z, 1e-6));
            }
        }
    }
}
