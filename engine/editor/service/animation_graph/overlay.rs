//! Screen-space projection and 3D viewport overlay metadata for the animation workbench.
//! Emits camera matrices, bone transforms + mask weights, sockets, IK constraints,
//! SpringBone colliders, and morph target states for interactive 3D Gizmos.
use falx_runtime::{
    animation::{IkConstraint, Player, PoseNodeKind},
    fileloader::cooked::MorphTargets,
    foundation::{
        CameraPose,
        math::{Mat3, Mat4, Quat, Vec3},
    },
};
use serde::Serialize;
use serde_json::Value as Json;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlayJoint {
    pub index: usize,
    pub name: String,
    pub parent: Option<usize>,
    pub world: [f32; 3],
    pub screen: Option<[f32; 2]>,
    pub mask_weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlaySocket {
    pub name: String,
    pub bone: String,
    pub world_pos: [f32; 3],
    pub world_rot: [f32; 4],
    pub screen: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlayIk {
    pub kind: &'static str,
    pub name: String,
    pub bone: String,
    pub origin_world: [f32; 3],
    pub target_world: [f32; 3],
    pub pole_world: Option<[f32; 3]>,
    pub screen: Option<[f32; 2]>,
    pub pole_screen: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlayCollider {
    pub node_id: String,
    pub index: usize,
    pub kind: &'static str,
    pub bone: String,
    pub world_pos: [f32; 3],
    pub world_end: Option<[f32; 3]>,
    pub radius: f32,
    pub screen: Option<[f32; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OverlayMorphTarget {
    pub name: String,
    pub default_weight: f32,
    pub active_weight: f32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ViewportOverlayState {
    pub view_proj: [f32; 16],
    pub inv_view_proj: [f32; 16],
    pub camera_eye: [f32; 3],
    pub joints: Vec<OverlayJoint>,
    pub sockets: Vec<OverlaySocket>,
    pub ik: Vec<OverlayIk>,
    pub colliders: Vec<OverlayCollider>,
    pub morph_targets: Vec<OverlayMorphTarget>,
}

/// Projects a world-space point into normalized `[0..1]` UV viewport coordinates.
/// Returns `None` for points behind or on the camera plane (`clip.w <= 1e-5`).
pub fn project_point(vp: Mat4, p: Vec3) -> Option<[f32; 2]> {
    if !p.is_finite() {
        return None;
    }
    let clip = vp * p.extend(1.0);
    if !clip.is_finite() || clip.w <= 1e-5 {
        return None;
    }
    let u = 0.5 + (clip.x / clip.w) * 0.5;
    let v = 0.5 - (clip.y / clip.w) * 0.5;
    (u.is_finite() && v.is_finite()).then_some([u, v])
}

fn extract_unit_quat(m: Mat4) -> Quat {
    let mut x = m.x_axis.truncate();
    let mut y = m.y_axis.truncate();
    let z = m.z_axis.truncate();
    if Mat3::from_cols(x, y, z).determinant() < 0.0 {
        x = -x;
    }
    let Some(x) = x.try_normalize() else {
        return Quat::IDENTITY;
    };
    y -= x * y.dot(x);
    let Some(y) = y.try_normalize() else {
        return Quat::IDENTITY;
    };
    let z = x.cross(y);
    let q = Quat::from_mat3(&Mat3::from_cols(x, y, z));
    if q.is_finite() && q.length_squared() > 1e-12 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

pub fn build_overlay_state(
    player: &Player,
    camera: &CameraPose,
    aspect: f32,
    mask_name: Option<&str>,
    morph_targets: Option<&MorphTargets>,
) -> ViewportOverlayState {
    let safe_aspect = if aspect.is_finite() {
        aspect.max(0.05)
    } else {
        1.0
    };
    let proj = camera.projection(safe_aspect);
    let vp = proj.view_projection();
    let inv_vp = vp.try_inverse().unwrap_or(Mat4::IDENTITY);

    let source = &player.program().source;
    let skeleton = player.skeleton();
    let globals = player.globals();

    let mask_weights: Option<Vec<f32>> = mask_name.and_then(|name| {
        let mask = source.masks.iter().find(|m| m.name == name)?;
        skeleton.mask(mask).ok()
    });

    let joints = skeleton
        .rig
        .nodes
        .iter()
        .zip(globals)
        .enumerate()
        .map(|(index, (node, transform))| {
            let world_pos = transform.w_axis.truncate();
            let mask_weight = mask_weights
                .as_deref()
                .and_then(|weights| weights.get(index).copied())
                .filter(|w| w.is_finite())
                .unwrap_or(0.0)
                .clamp(0.0, 1.0);
            OverlayJoint {
                index,
                name: node.name.clone(),
                parent: node.parent,
                world: world_pos.to_array(),
                screen: project_point(vp, world_pos),
                mask_weight,
            }
        })
        .collect();

    let sockets = source
        .sockets
        .iter()
        .filter_map(|socket| {
            let mat = player.socket(&socket.name)?;
            let world_pos = mat.w_axis.truncate();
            let world_rot = extract_unit_quat(mat);
            Some(OverlaySocket {
                name: socket.name.clone(),
                bone: socket.bone.clone(),
                world_pos: world_pos.to_array(),
                world_rot: world_rot.to_array(),
                screen: project_point(vp, world_pos),
            })
        })
        .collect();

    let mut ik = Vec::with_capacity(source.ik.len());
    let mut aim_idx = 0usize;
    let mut limb_idx = 0usize;
    for constraint in &source.ik {
        match constraint {
            IkConstraint::Aim {
                name,
                bone,
                direction,
                ..
            } => {
                let live = player.ik.aim.get(aim_idx);
                aim_idx += 1;
                let bone_idx = live.map(|a| a.bone).or_else(|| skeleton.resolve(bone).ok());
                let origin_world = bone_idx
                    .and_then(|i| globals.get(i))
                    .map(|m| m.w_axis.truncate())
                    .unwrap_or(Vec3::ZERO);
                let dir = live
                    .map(|a| a.direction)
                    .unwrap_or_else(|| Vec3::from_array(*direction));
                let target_world = origin_world + dir.try_normalize().unwrap_or(Vec3::Z);
                ik.push(OverlayIk {
                    kind: "aim",
                    name: name.clone(),
                    bone: bone.clone(),
                    origin_world: origin_world.to_array(),
                    target_world: target_world.to_array(),
                    pole_world: None,
                    screen: project_point(vp, target_world),
                    pole_screen: None,
                });
            }
            IkConstraint::Limb {
                name,
                tip,
                target,
                pole,
                ..
            } => {
                let live = player.ik.limbs.get(limb_idx);
                limb_idx += 1;
                let tip_idx = live.map(|l| l.tip).or_else(|| skeleton.resolve(tip).ok());
                let origin_world = tip_idx
                    .and_then(|i| globals.get(i))
                    .map(|m| m.w_axis.truncate())
                    .unwrap_or(Vec3::ZERO);
                let target_world = live
                    .map(|l| l.target)
                    .unwrap_or_else(|| Vec3::from_array(*target));
                let pole_world = live
                    .map(|l| l.pole)
                    .unwrap_or_else(|| Vec3::from_array(*pole));
                ik.push(OverlayIk {
                    kind: "limb",
                    name: name.clone(),
                    bone: tip.clone(),
                    origin_world: origin_world.to_array(),
                    target_world: target_world.to_array(),
                    pole_world: Some(pole_world.to_array()),
                    screen: project_point(vp, target_world),
                    pole_screen: project_point(vp, pole_world),
                });
            }
        }
    }

    let mut colliders = Vec::new();
    if let Some(pose_graph) = &source.pose_graph {
        for node in &pose_graph.nodes {
            let PoseNodeKind::SpringBone {
                colliders: defs, ..
            } = &node.kind
            else {
                continue;
            };
            for (index, def) in defs.iter().enumerate() {
                let bone_mat = skeleton
                    .resolve(&def.bone)
                    .ok()
                    .and_then(|i| globals.get(i).copied())
                    .unwrap_or(Mat4::IDENTITY);
                let world_pos = bone_mat.transform_point3(Vec3::from_array(def.offset));
                let world_end = def
                    .end_offset
                    .map(|end| bone_mat.transform_point3(Vec3::from_array(end)));
                let scale = bone_mat
                    .x_axis
                    .truncate()
                    .length()
                    .max(bone_mat.y_axis.truncate().length())
                    .max(bone_mat.z_axis.truncate().length());
                let radius = if scale.is_finite() && scale > 0.0 {
                    def.radius * scale
                } else {
                    def.radius
                };
                colliders.push(OverlayCollider {
                    node_id: node.id.clone(),
                    index,
                    kind: if world_end.is_some() {
                        "capsule"
                    } else {
                        "sphere"
                    },
                    bone: def.bone.clone(),
                    world_pos: world_pos.to_array(),
                    world_end: world_end.map(|v| v.to_array()),
                    radius,
                    screen: project_point(vp, world_pos),
                });
            }
        }
    }

    let morph_entries = if let Some(targets) = morph_targets {
        targets
            .names
            .iter()
            .enumerate()
            .map(|(i, name)| {
                let default_weight = targets
                    .default_weights
                    .get(i)
                    .copied()
                    .filter(|w| w.is_finite())
                    .unwrap_or(0.0);
                let active_weight = player.morph_state().effective_weight(name, default_weight);
                OverlayMorphTarget {
                    name: name.clone(),
                    default_weight,
                    active_weight,
                }
            })
            .collect()
    } else {
        Vec::new()
    };

    ViewportOverlayState {
        view_proj: vp.to_cols_array(),
        inv_view_proj: inv_vp.to_cols_array(),
        camera_eye: camera.eye,
        joints,
        sockets,
        ik,
        colliders,
        morph_targets: morph_entries,
    }
}

pub fn build_overlay_json(
    player: &Player,
    camera: &CameraPose,
    aspect: f32,
    mask_name: Option<&str>,
    morph_targets: Option<&MorphTargets>,
) -> Json {
    serde_json::to_value(build_overlay_state(
        player,
        camera,
        aspect,
        mask_name,
        morph_targets,
    ))
    .unwrap_or_else(|_| serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use falx_runtime::{
        animation::{GraphSource, Program},
        fileloader::{
            cooked::{AnimationClipAsset, MorphDelta, TrackProperty, TransformTrack},
            uid::AssetUid,
        },
        rig::{Node, Rig},
    };
    use serde_json::json;
    use std::sync::Arc;

    fn test_camera() -> CameraPose {
        CameraPose {
            eye: [0.0, 1.0, 4.0],
            look_at: [0.0, 1.0, 0.0],
            fov_y: std::f32::consts::FRAC_PI_3,
            near: 0.1,
            far: 100.0,
        }
    }

    fn make_node(name: &str, parent: Option<usize>, translation: [f32; 3]) -> Node {
        Node {
            name: name.into(),
            parent,
            mesh: None,
            skin: None,
            translation,
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }

    fn overlay_fixture() -> (Player, MorphTargets) {
        let rig = Rig {
            nodes: vec![
                make_node("hips", None, [0.0, 1.0, 0.0]),
                make_node("spine", Some(0), [0.0, 0.4, 0.0]),
                make_node("head", Some(1), [0.0, 0.35, 0.0]),
                make_node("arm", Some(1), [0.3, 0.0, 0.0]),
                make_node("elbow", Some(3), [0.3, 0.0, 0.0]),
                make_node("hand", Some(4), [0.3, 0.0, 0.0]),
                make_node("leg", Some(0), [-0.2, -0.5, 0.0]),
            ],
            roots: vec![0],
            ..Default::default()
        };

        let clip_uid = AssetUid::deterministic("overlay-test", "idle");
        let clip = Arc::new(AnimationClipAsset {
            name: "idle".into(),
            duration: 1.0,
            looping: true,
            tracks: vec![
                TransformTrack {
                    target_node: "hips".into(),
                    node_index: Some(0),
                    interpolation: Default::default(),
                    property: TrackProperty::Translation,
                    times: vec![0.0, 1.0],
                    values: vec![[0.0, 1.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0]],
                },
                TransformTrack {
                    target_node: "Smile".into(),
                    node_index: None,
                    interpolation: Default::default(),
                    property: TrackProperty::MorphWeight,
                    times: vec![0.0, 1.0],
                    values: vec![[0.6, 0.0, 0.0, 0.0], [0.6, 0.0, 0.0, 0.0]],
                },
            ],
            compressed: None,
        });

        let rot_90_y = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array();
        let source: GraphSource = serde_json::from_value(json!({
            "uid": AssetUid::deterministic("overlay-test", "graph"),
            "clips": [{"name": "idle", "asset": clip_uid, "end": 1.0}],
            "states": [{"name": "idle", "pose": {"kind": "clip", "clip": "idle"}}],
            "initial": "idle",
            "masks": [
                {
                    "name": "upper",
                    "branches": [
                        {"bone": "spine", "weight": 0.75},
                        {"bone": "head", "weight": 0.0}
                    ]
                }
            ],
            "sockets": [
                {
                    "name": "weapon",
                    "bone": "hand",
                    "translation": [0.1, 0.0, 0.0],
                    "rotation": rot_90_y
                }
            ],
            "ik": [
                {
                    "kind": "aim",
                    "name": "look",
                    "bone": "head",
                    "axis": [0.0, 0.0, 1.0],
                    "direction": [0.0, 0.0, 2.0],
                    "weight": 1.0
                },
                {
                    "kind": "limb",
                    "name": "reach",
                    "root": "arm",
                    "mid": "elbow",
                    "tip": "hand",
                    "target": [0.8, 1.5, 0.2],
                    "pole": [0.4, 1.4, -0.5],
                    "weight": 1.0
                }
            ],
            "pose_graph": {
                "nodes": [
                    {"id": "base", "position": [0.0, 0.0], "kind": "machine"},
                    {"id": "ik_node", "position": [1.0, 0.0], "kind": "ik", "input": "base"},
                    {
                        "id": "hair_sim",
                        "position": [2.0, 0.0],
                        "kind": "spring_bone",
                        "input": "ik_node",
                        "chains": [{"name": "neck_chain", "bones": ["spine", "head"]}],
                        "colliders": [
                            {"bone": "spine", "offset": [0.0, 0.1, 0.0], "radius": 0.2},
                            {
                                "bone": "hips",
                                "offset": [0.0, 0.0, 0.0],
                                "end_offset": [0.0, 0.4, 0.0],
                                "radius": 0.18
                            }
                        ]
                    },
                    {"id": "out", "position": [3.0, 0.0], "kind": "output", "input": "hair_sim"}
                ]
            }
        }))
        .unwrap();

        let program = Arc::new(Program::compile(source).unwrap());
        let mut player = Player::new(program, &rig, vec![clip]).unwrap();
        player.set_morph("Blink", 0.85);
        player.advance(0.0).unwrap();
        player.solve().unwrap();

        let morphs = MorphTargets::build_sparse(
            vec!["Smile".into(), "Blink".into(), "Neutral".into()],
            vec![0.0, 0.1, 0.25],
            vec![
                vec![MorphDelta {
                    vertex_index: 0,
                    dp: [0.0, 0.1, 0.0],
                    dn: [0.0; 3],
                    dt: [0.0; 3],
                }],
                vec![MorphDelta {
                    vertex_index: 0,
                    dp: [0.0, -0.1, 0.0],
                    dn: [0.0; 3],
                    dt: [0.0; 3],
                }],
                vec![],
            ],
            1e-6,
        )
        .unwrap();

        (player, morphs)
    }

    #[test]
    fn project_point_maps_center_offset_and_rejects_behind_camera() {
        let camera = test_camera();
        let vp = camera.projection(16.0 / 9.0).view_projection();

        // Look-at point projects to exact screen center [0.5, 0.5].
        let center = project_point(vp, Vec3::from_array(camera.look_at)).unwrap();
        assert!((center[0] - 0.5).abs() < 1e-5);
        assert!((center[1] - 0.5).abs() < 1e-5);

        // +X moves right (u > 0.5), +Y moves up (v < 0.5).
        let upper_right = project_point(vp, Vec3::new(0.5, 1.5, 0.0)).unwrap();
        assert!(upper_right[0] > 0.5 && upper_right[0] < 1.0);
        assert!(upper_right[1] < 0.5 && upper_right[1] > 0.0);

        // Points behind or on the eye plane are rejected.
        assert!(project_point(vp, Vec3::from_array(camera.eye)).is_none());
        assert!(project_point(vp, Vec3::new(0.0, 1.0, 6.0)).is_none());
        assert!(project_point(vp, Vec3::new(f32::NAN, 0.0, 0.0)).is_none());
    }

    #[test]
    fn mask_weights_propagate_across_subtrees_and_default_to_zero() {
        let (player, morphs) = overlay_fixture();
        let camera = test_camera();

        // Without mask selected, all mask_weight values default to 0.0.
        let no_mask = build_overlay_json(&player, &camera, 1.5, None, Some(&morphs));
        for joint in no_mask["joints"].as_array().unwrap() {
            assert!(joint["mask_weight"].as_f64().unwrap().abs() < 1e-6);
        }

        // Unknown mask name also cleanly defaults to 0.0.
        let unknown = build_overlay_json(&player, &camera, 1.5, Some("missing"), None);
        for joint in unknown["joints"].as_array().unwrap() {
            assert!(joint["mask_weight"].as_f64().unwrap().abs() < 1e-6);
        }

        // Selecting "upper" sets spine=0.75, propagates to arm/elbow/hand=0.75,
        // cuts out head=0.0, and keeps hips/leg=0.0.
        let masked = build_overlay_json(&player, &camera, 1.5, Some("upper"), Some(&morphs));
        let weights: std::collections::BTreeMap<&str, f32> = masked["joints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|j| {
                (
                    j["name"].as_str().unwrap(),
                    j["mask_weight"].as_f64().unwrap() as f32,
                )
            })
            .collect();
        assert!(weights["hips"].abs() < 1e-6);
        assert!(weights["leg"].abs() < 1e-6);
        assert!((weights["spine"] - 0.75).abs() < 1e-6);
        assert!((weights["arm"] - 0.75).abs() < 1e-6);
        assert!((weights["elbow"] - 0.75).abs() < 1e-6);
        assert!((weights["hand"] - 0.75).abs() < 1e-6);
        assert!(weights["head"].abs() < 1e-6);
    }

    #[test]
    fn overlay_json_emits_camera_sockets_ik_colliders_and_morph_targets() {
        let (player, morphs) = overlay_fixture();
        let camera = test_camera();
        let json = build_overlay_json(&player, &camera, 16.0 / 9.0, Some("upper"), Some(&morphs));

        // Verify top-level camera matrices and eye.
        let vp_arr: [f32; 16] = serde_json::from_value(json["view_proj"].clone()).unwrap();
        let inv_arr: [f32; 16] = serde_json::from_value(json["inv_view_proj"].clone()).unwrap();
        let eye: [f32; 3] = serde_json::from_value(json["camera_eye"].clone()).unwrap();
        assert_eq!(eye, camera.eye);
        let prod = Mat4::from_cols_array(&vp_arr) * Mat4::from_cols_array(&inv_arr);
        assert!(prod.abs_diff_eq(Mat4::IDENTITY, 1e-4));

        // Verify joints payload.
        let joints = json["joints"].as_array().unwrap();
        assert_eq!(joints.len(), 7);
        assert_eq!(joints[0]["index"], 0);
        assert_eq!(joints[0]["name"], "hips");
        assert!(joints[0]["parent"].is_null());
        assert_eq!(joints[1]["parent"], 0);
        assert!(joints[0]["screen"].is_array());

        // Verify sockets payload.
        let sockets = json["sockets"].as_array().unwrap();
        assert_eq!(sockets.len(), 1);
        assert_eq!(sockets[0]["name"], "weapon");
        assert_eq!(sockets[0]["bone"], "hand");
        let sock_rot: [f32; 4] = serde_json::from_value(sockets[0]["world_rot"].clone()).unwrap();
        assert!((Quat::from_array(sock_rot).length() - 1.0).abs() < 1e-5);
        assert!(sockets[0]["screen"].is_array());

        // Verify IK payload (both Aim and Limb).
        let ik = json["ik"].as_array().unwrap();
        assert_eq!(ik.len(), 2);
        assert_eq!(ik[0]["kind"], "aim");
        assert_eq!(ik[0]["name"], "look");
        assert_eq!(ik[0]["bone"], "head");
        assert!(ik[0]["pole_world"].is_null());
        assert!(ik[0]["pole_screen"].is_null());
        let aim_origin: [f32; 3] = serde_json::from_value(ik[0]["origin_world"].clone()).unwrap();
        let aim_target: [f32; 3] = serde_json::from_value(ik[0]["target_world"].clone()).unwrap();
        assert!(
            (Vec3::from_array(aim_target) - Vec3::from_array(aim_origin)).abs_diff_eq(Vec3::Z, 1e-5)
        );

        assert_eq!(ik[1]["kind"], "limb");
        assert_eq!(ik[1]["name"], "reach");
        assert_eq!(ik[1]["bone"], "hand");
        let limb_target: [f32; 3] = serde_json::from_value(ik[1]["target_world"].clone()).unwrap();
        let limb_pole: [f32; 3] = serde_json::from_value(ik[1]["pole_world"].clone()).unwrap();
        assert!(Vec3::from_array(limb_target).abs_diff_eq(Vec3::new(0.8, 1.5, 0.2), 1e-5));
        assert!(Vec3::from_array(limb_pole).abs_diff_eq(Vec3::new(0.4, 1.4, -0.5), 1e-5));
        assert!(ik[1]["screen"].is_array());
        assert!(ik[1]["pole_screen"].is_array());

        // Verify SpringBone colliders payload (sphere + capsule).
        let colliders = json["colliders"].as_array().unwrap();
        assert_eq!(colliders.len(), 2);
        assert_eq!(colliders[0]["node_id"], "hair_sim");
        assert_eq!(colliders[0]["index"], 0);
        assert_eq!(colliders[0]["kind"], "sphere");
        assert_eq!(colliders[0]["bone"], "spine");
        let c0_pos: [f32; 3] = serde_json::from_value(colliders[0]["world_pos"].clone()).unwrap();
        assert!(Vec3::from_array(c0_pos).abs_diff_eq(Vec3::new(0.0, 1.5, 0.0), 1e-5));
        assert!(colliders[0]["world_end"].is_null());
        assert!((colliders[0]["radius"].as_f64().unwrap() - 0.2).abs() < 1e-5);

        assert_eq!(colliders[1]["node_id"], "hair_sim");
        assert_eq!(colliders[1]["index"], 1);
        assert_eq!(colliders[1]["kind"], "capsule");
        assert_eq!(colliders[1]["bone"], "hips");
        let c1_pos: [f32; 3] = serde_json::from_value(colliders[1]["world_pos"].clone()).unwrap();
        let c1_end: [f32; 3] = serde_json::from_value(colliders[1]["world_end"].clone()).unwrap();
        assert!(Vec3::from_array(c1_pos).abs_diff_eq(Vec3::new(0.0, 1.0, 0.0), 1e-5));
        assert!(Vec3::from_array(c1_end).abs_diff_eq(Vec3::new(0.0, 1.4, 0.0), 1e-5));
        assert!((colliders[1]["radius"].as_f64().unwrap() - 0.18).abs() < 1e-5);

        // Verify morph targets payload (clip + override + mesh default).
        let morph_arr = json["morph_targets"].as_array().unwrap();
        assert_eq!(morph_arr.len(), 3);
        assert_eq!(morph_arr[0]["name"], "Smile");
        assert!(morph_arr[0]["default_weight"].as_f64().unwrap().abs() < 1e-5);
        assert!((morph_arr[0]["active_weight"].as_f64().unwrap() - 0.6).abs() < 1e-5);
        assert_eq!(morph_arr[1]["name"], "Blink");
        assert!((morph_arr[1]["default_weight"].as_f64().unwrap() - 0.1).abs() < 1e-5);
        assert!((morph_arr[1]["active_weight"].as_f64().unwrap() - 0.85).abs() < 1e-5);
        assert_eq!(morph_arr[2]["name"], "Neutral");
        assert!((morph_arr[2]["default_weight"].as_f64().unwrap() - 0.25).abs() < 1e-5);
        assert!((morph_arr[2]["active_weight"].as_f64().unwrap() - 0.25).abs() < 1e-5);
    }
}
