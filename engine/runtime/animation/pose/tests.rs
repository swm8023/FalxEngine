use super::*;
use crate::{
    animation::Branch,
    fileloader::cooked::TransformTrack,
    rig::{Interpolation, Node, Skin},
};

fn node(name: &str, parent: Option<usize>, offset: Vec3) -> Node {
    Node {
        name: name.into(),
        parent,
        mesh: None,
        skin: None,
        translation: offset.to_array(),
        rotation: Quat::IDENTITY.to_array(),
        scale: [1.; 3],
    }
}

// Deliberately non-topological, with a duplicate leaf name and a non-joint parent.
fn rig() -> Rig {
    Rig {
        nodes: vec![
            node("hand", Some(3), Vec3::X),
            node("right", Some(2), -Vec3::X),
            node("body", None, Vec3::Y),
            node("left", Some(2), Vec3::X),
            node("hand", Some(1), -Vec3::X),
        ],
        roots: vec![2],
        skins: vec![Skin {
            skeleton: Some(2),
            joints: vec![2, 0, 4],
            inverse: vec![Mat4::IDENTITY.to_cols_array(); 3],
        }],
        ..Rig::default()
    }
}

fn clip() -> AnimationClipAsset {
    let track = |name: &str, index, property, interpolation, values| TransformTrack {
        target_node: name.into(),
        node_index: Some(index),
        property,
        interpolation,
        times: vec![0., 2.],
        values,
    };
    AnimationClipAsset {
        name: "reach".into(),
        duration: 2.,
        looping: false,
        tracks: vec![
            track(
                "body",
                2,
                TrackProperty::RotationQuat,
                Interpolation::Linear,
                vec![
                    Quat::IDENTITY.to_array(),
                    (-Quat::from_rotation_y(1.6)).to_array(),
                ],
            ),
            track(
                "left",
                3,
                TrackProperty::Scale,
                Interpolation::Step,
                vec![[1.; 4], [1., 2., 3., 0.]],
            ),
            track(
                "body/left/hand",
                0,
                TrackProperty::Translation,
                Interpolation::Cubic,
                vec![
                    [0.; 4],
                    [1.; 4],
                    [0., 1., 0., 0.],
                    [0.; 4],
                    [2.; 4],
                    [0.; 4],
                ],
            ),
        ],
        compressed: None,
    }
}

#[test]
fn reused_buffers_match_rig_sampling_and_clear_unkeyed_bones() {
    let rig = rig();
    let skeleton = Skeleton::new(&rig).unwrap();
    let clip = clip();
    let targets = skeleton.bind(&clip).unwrap();
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::ZERO; local.len()];
    for time in [-1., 0., 0.2, 1., 1.9, 2., 5., 0.5] {
        local[4].translation = Vec3::splat(999.);
        let expected = rig.sample(Some(&clip), time).unwrap();
        skeleton.sample(&clip, &targets, time, &mut local).unwrap();
        skeleton.fk(&local, &mut global).unwrap();
        for (i, pose) in local.iter().enumerate() {
            assert!(
                pose.translation
                    .abs_diff_eq(expected.local[i].translation, 1e-5)
            );
            assert!(pose.rotation.abs_diff_eq(expected.local[i].rotation, 1e-5));
            assert!(pose.scale.abs_diff_eq(expected.local[i].scale, 1e-5));
            assert!(global[i].abs_diff_eq(expected.global[i], 1e-5));
        }
        assert!(global[0].abs_diff_eq(expected.palette(&rig.skins[0])[1], 1e-5));
    }
    assert!(skeleton.sample(&clip, &[0], 0., &mut local).is_err());
    assert!(skeleton.sample(&clip, &[2, 3, 99], 0., &mut local).is_err());
    assert!(skeleton.fk(&local, &mut global[..4]).is_err());
}

#[test]
fn binding_uses_stable_names_even_with_plausible_stale_indices() {
    let mut rig = rig();
    let skeleton = Skeleton::new(&rig).unwrap();
    let mut clip = clip();
    clip.tracks[0].node_index = None;
    clip.tracks[1].node_index = Some(1);
    clip.tracks[2].node_index = Some(4);
    assert_eq!(skeleton.bind(&clip).unwrap(), [2, 3, 0]);
    assert_eq!(skeleton.resolve("body/right/hand").unwrap(), 4);
    for invalid in ["hand", "left/hand", "/body/left/hand", "missing", ""] {
        clip.tracks[2].target_node = invalid.into();
        assert!(skeleton.bind(&clip).is_err(), "{invalid}");
    }
    rig.nodes[4].parent = Some(3);
    assert!(
        Skeleton::new(&rig)
            .unwrap()
            .resolve("body/left/hand")
            .is_err()
    );
    rig.nodes[2].parent = Some(0);
    assert!(Skeleton::new(&rig).is_err());
}

#[test]
fn binding_rejects_invalid_channels_before_sampling() {
    let skeleton = Skeleton::new(&rig()).unwrap();
    let mut asset = clip();
    asset.duration = 0.;
    assert!(skeleton.bind(&asset).is_err());
    asset = clip();
    asset.tracks[0].values[1] = [0.; 4];
    assert!(skeleton.bind(&asset).is_err());
    asset = clip();
    let mut duplicate = asset.tracks[1].clone();
    duplicate.target_node = "body/left".into();
    asset.tracks.push(duplicate);
    assert!(skeleton.bind(&asset).is_err());
}

#[test]
fn remap_follows_skin_order_and_checks_the_entire_joint_chain() {
    let skeleton = Skeleton::new(&rig()).unwrap();
    let mut mesh = rig();
    mesh.nodes.swap(0, 4);
    mesh.skins[0].joints = vec![0, 4, 2];
    mesh.nodes[0].rotation = (-Quat::IDENTITY).to_array();
    mesh.skins[0].inverse[0][12] = 3.;
    assert_eq!(skeleton.remap(&mesh, 0).unwrap(), [4, 0, 2]);
    assert!(skeleton.remap(&mesh, 1).is_err());
    for change in 0..5 {
        let mut wrong = mesh.clone();
        match change {
            0 => wrong.nodes[0].name = "unknown".into(),
            1 => wrong.nodes[0].parent = Some(2),
            2 => wrong.nodes[1].translation[1] += 1.,
            3 => wrong.nodes[1].rotation = Quat::from_rotation_z(0.2).to_array(),
            _ => wrong.skins[0].joints[1] = 0,
        }
        assert!(skeleton.remap(&wrong, 0).is_err(), "mismatch {change}");
    }
}

#[test]
fn mask_uses_nearest_branch_and_layer_weight() {
    let skeleton = Skeleton::new(&rig()).unwrap();
    let branch = |name: &str, weight| Branch {
        bone: name.into(),
        weight,
    };
    let mut mask = Mask {
        name: "upper".into(),
        branches: vec![branch("body/left/hand", 0.25), branch("left", 1.)],
    };
    let weights = skeleton.mask(&mask).unwrap();
    assert_eq!(weights, [0.25, 0., 0., 1., 0.]);
    let mut base = skeleton.rest.clone();
    let mut layer = base.clone();
    for bone in &mut layer {
        bone.translation += Vec3::Y * 2.;
        bone.rotation = -Quat::from_rotation_z(1.);
        bone.scale = Vec3::splat(3.);
    }
    blend(
        &mut base,
        &layer,
        &skeleton.rest,
        0.5,
        Some(&weights),
        false,
    );
    for (i, (joint, rest)) in base.iter().zip(&skeleton.rest).enumerate() {
        assert_eq!(joint.translation, rest.translation + Vec3::Y * weights[i]);
        assert_eq!(joint.scale, Vec3::splat(1. + weights[i]));
        assert!(joint.rotation.is_normalized());
        assert!(
            joint
                .rotation
                .abs_diff_eq(Quat::from_rotation_z(0.5 * weights[i]), 1e-5)
        );
    }
    mask.branches.push(branch("right", f32::NAN));
    assert!(skeleton.mask(&mask).is_err());
}

#[test]
fn additive_layer_applies_weighted_local_delta_from_reference() {
    let rest = Local {
        translation: Vec3::Y,
        scale: Vec3::new(2., 1., 0.),
        rotation: Quat::from_rotation_z(0.3),
    };
    let layer = Local {
        translation: Vec3::Y + Vec3::X,
        scale: Vec3::new(3., 1., 0.),
        rotation: -(rest.rotation * Quat::from_rotation_x(1.)),
    };
    let mut base = [Local {
        translation: Vec3::Z,
        scale: Vec3::splat(4.),
        rotation: Quat::from_rotation_y(0.7),
    }];
    let expected = base[0].rotation * Quat::from_rotation_x(0.5);
    blend(&mut base, &[layer], &[rest], 0.5, None, true);
    assert_eq!(base[0].translation, Vec3::Z + Vec3::X * 0.5);
    assert_eq!(base[0].scale, Vec3::new(5., 4., 4.));
    assert!(base[0].rotation.abs_diff_eq(expected, 1e-5));
}

#[test]
fn two_handed_grip_remains_on_both_targets_after_spine_aim() {
    let rig = Rig {
        nodes: vec![
            node("spine", None, Vec3::Y),
            node("shoulder_l", Some(0), Vec3::X * 0.3),
            node("elbow_l", Some(1), Vec3::X * 0.45),
            node("hand_l", Some(2), Vec3::X * 0.4),
            node("shoulder_r", Some(0), -Vec3::X * 0.3),
            node("elbow_r", Some(4), -Vec3::X * 0.45),
            node("hand_r", Some(5), -Vec3::X * 0.4),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();
    let grip = |root, target, pole| Limb {
        root,
        mid: root + 1,
        tip: root + 2,
        target,
        pole,
        weight: 1.,
        normal: None,
        soft_limit: 0.,
        max_stretch: 1.,
    };
    let mut ik = IkTargets {
        aim: vec![Aim {
            bone: 0,
            axis: Vec3::Z,
            direction: Vec3::Z,
            weight: 1.,
        }],
        limbs: vec![
            grip(1, Vec3::new(0.02, 1.1, 0.6), Vec3::X),
            grip(4, Vec3::new(-0.04, 1.1, 0.3), -Vec3::X),
        ],
    };
    for yaw in [-0.3_f32, 0., 0.3] {
        ik.aim[0].direction = Quat::from_rotation_y(yaw) * Vec3::Z;
        let matrices = solve(&skeleton, &ik);
        for arm in &ik.limbs {
            assert!(position(matrices[arm.tip]).abs_diff_eq(arm.target, 1e-5));
        }
    }
}

fn position(m: Mat4) -> Vec3 {
    m.w_axis.truncate()
}

fn solve(skeleton: &Skeleton, ik: &IkTargets) -> Vec<Mat4> {
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::IDENTITY; local.len()];
    skeleton.fk(&local, &mut global).unwrap();
    skeleton.solve_ik(&mut local, &mut global, ik).unwrap();
    let mut expected = vec![Mat4::ZERO; local.len()];
    skeleton.fk(&local, &mut expected).unwrap();
    for (i, matrix) in global.iter().enumerate() {
        assert!(matrix.is_finite() && matrix.abs_diff_eq(expected[i], 1e-5));
        assert!(local[i].rotation.is_normalized());
        assert_eq!(local[i].translation, skeleton.rest[i].translation);
        assert_eq!(local[i].scale, skeleton.rest[i].scale);
    }
    global
}

#[test]
fn aim_in_model_space_updates_its_subtree_only() {
    let mut rig = rig();
    rig.nodes[2].rotation = Quat::from_rotation_y(0.7).to_array();
    rig.nodes[2].scale = [1., 2., 3.];
    let skeleton = Skeleton::new(&rig).unwrap();
    let mut ik = IkTargets::default();
    let rest = solve(&skeleton, &ik);
    ik.aim.push(Aim {
        bone: 3,
        axis: Vec3::X,
        direction: Vec3::Y,
        weight: 1.,
    });
    let solved = solve(&skeleton, &ik);
    assert!((position(solved[0]) - position(solved[3])).abs_diff_eq(2. * Vec3::Y, 1e-5));
    assert_eq!(rest[4], solved[4]);
    ik.aim[0].weight = 0.5;
    let half = solve(&skeleton, &ik);
    assert!((position(half[0]).y - 1. - 2_f32.sqrt()).abs() < 1e-5);
    ik.aim[0].direction = Vec3::ZERO;
    assert_eq!(solve(&skeleton, &ik), rest);
}

#[test]
fn small_aim_offsets_survive_rounding_at_both_ends_of_the_arc() {
    let skeleton = Skeleton::new(&rig()).unwrap();
    let diagonal = Vec3::new(1., 2., 3.).normalize();
    for (axis, direction) in [
        (Vec3::X, Vec3::new(1., 0.0002, 0.)),
        (Vec3::X, Vec3::new(-1., 0.0002, 0.)),
        (diagonal, -diagonal + Vec3::X * 1e-5),
    ] {
        let ik = IkTargets {
            aim: vec![Aim {
                bone: 3,
                axis,
                direction,
                weight: 1.,
            }],
            limbs: vec![],
        };
        let pose = solve(&skeleton, &ik);
        let actual = pose[3].transform_vector3(axis);
        assert!(actual.abs_diff_eq(direction.normalize(), 1e-6));
    }
}

#[test]
fn ankle_meets_a_slope_with_collinear_pole_and_inherited_scale() {
    let mut rig = Rig {
        nodes: vec![
            node("body", None, Vec3::Y * 3.),
            node("thigh", Some(0), Vec3::ZERO),
            node("shin", Some(1), -Vec3::Y),
            node("ankle", Some(2), -Vec3::Y),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    rig.nodes[0].scale = [1., 1.5, 0.8];
    let skeleton = Skeleton::new(&rig).unwrap();
    let normal = Vec3::new(0., 1., -0.25).normalize();
    let target = Vec3::Y * 0.3;
    let ik = IkTargets {
        aim: vec![],
        limbs: vec![Limb {
            root: 1,
            mid: 2,
            tip: 3,
            target,
            pole: Vec3::ZERO,
            normal: Some(normal),
            weight: 1.,
            soft_limit: 0.,
            max_stretch: 1.,
        }],
    };
    let pose = solve(&skeleton, &ik);
    assert!(position(pose[3]).abs_diff_eq(target, 1e-5));
    assert!(
        pose[3]
            .y_axis
            .truncate()
            .normalize()
            .abs_diff_eq(normal, 1e-5)
    );
}

#[test]
fn two_grips_reach_independently_after_aim_and_align_tip_normal() {
    let mut rig = rig();
    rig.nodes.push(node("elbow_l", Some(3), Vec3::X));
    rig.nodes.push(node("elbow_r", Some(1), -Vec3::X));
    rig.nodes[0].parent = Some(5);
    rig.nodes[4].parent = Some(6);
    rig.nodes.push(node("socket", Some(4), Vec3::Y));
    let skeleton = Skeleton::new(&rig).unwrap();
    let normal = Vec3::new(0., 2., 1.).normalize();
    let ik = IkTargets {
        aim: vec![Aim {
            bone: 2,
            axis: Vec3::X,
            direction: Vec3::Z,
            weight: 1.,
        }],
        limbs: vec![
            Limb {
                root: 3,
                mid: 5,
                tip: 0,
                target: Vec3::new(1., 2., 1.),
                pole: Vec3::new(0., 1., 2.),
                normal: None,
                weight: 1.,
                soft_limit: 0.,
                max_stretch: 1.,
            },
            Limb {
                root: 1,
                mid: 6,
                tip: 4,
                target: Vec3::new(1., 2., -1.),
                pole: Vec3::new(0., 1., -2.),
                normal: Some(normal),
                weight: 1.,
                soft_limit: 0.,
                max_stretch: 1.,
            },
        ],
    };
    let global = solve(&skeleton, &ik);
    for limb in &ik.limbs {
        assert!(position(global[limb.tip]).abs_diff_eq(limb.target, 1e-4));
    }
    assert!(position(global[5]).z > 1.5);
    assert!(position(global[6]).z < -1.5);
    assert!((position(global[7]) - position(global[4])).abs_diff_eq(normal, 1e-4));
}

#[test]
fn degenerate_poles_folded_limbs_and_out_of_reach_goals_stay_finite() {
    let mut rig = rig();
    let mut ik = IkTargets {
        aim: vec![],
        limbs: vec![Limb {
            root: 2,
            mid: 3,
            tip: 0,
            target: Vec3::Y,
            pole: Vec3::Y,
            normal: Some(Vec3::ZERO),
            weight: 1.,
            soft_limit: 0.,
            max_stretch: 1.,
        }],
    };
    let skeleton = Skeleton::new(&rig).unwrap();
    let folded = solve(&skeleton, &ik);
    assert!(position(folded[0]).abs_diff_eq(Vec3::Y, 1e-5));
    ik.limbs[0].target = Vec3::Y - 10. * Vec3::X;
    ik.limbs[0].pole = ik.limbs[0].target;
    let far = solve(&skeleton, &ik);
    assert!(position(far[0]).abs_diff_eq(Vec3::Y - 2. * Vec3::X, 1e-5));
    ik.limbs[0].weight = 0.;
    assert_eq!(
        solve(&skeleton, &ik),
        solve(&skeleton, &IkTargets::default())
    );
    ik.limbs[0].weight = 1.;
    ik.limbs[0].target = Vec3::Y + 0.1 * Vec3::Z;
    rig.nodes[0].translation = [2., 0., 0.];
    let near = solve(&Skeleton::new(&rig).unwrap(), &ik);
    assert!(position(near[0]).abs_diff_eq(Vec3::Y + Vec3::Z, 1e-5));
    rig.nodes[0].translation = [0.; 3];
    solve(&Skeleton::new(&rig).unwrap(), &ik);
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::IDENTITY; local.len()];
    skeleton.fk(&local, &mut global).unwrap();
    ik.limbs[0].tip = 4;
    assert!(skeleton.solve_ik(&mut local, &mut global, &ik).is_err());
    ik.limbs[0].tip = usize::MAX;
    assert!(skeleton.solve_ik(&mut local, &mut global, &ik).is_err());
}

#[test]
fn mesh_space_additive_keeps_aim_offset_weapon_level_under_spine_lean_and_yaw() {
    use std::f32::consts::FRAC_PI_4;

    let rig = Rig {
        nodes: vec![
            node("pelvis", None, Vec3::Y),
            node("leg", Some(0), -Vec3::Y),
            node("spine", Some(0), Vec3::Y * 0.4),
            node("chest", Some(2), Vec3::Y * 0.4),
            node("weapon", Some(3), Vec3::Z * 0.5),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();

    // Base pose: pelvis yawed, spine leaning sideways, weapon counter-rolled so barrel is level in model space.
    let mut base = skeleton.rest.clone();
    let pelvis_rot = Quat::from_rotation_y(0.6);
    let spine_lean = Quat::from_rotation_z(0.45);
    base[0].rotation = pelvis_rot;
    base[2].rotation = spine_lean;
    // Counter-rotate weapon so its model-space rotation is identity (level along +Z, up along +Y).
    base[4].rotation = (pelvis_rot * spine_lean).conjugate();

    // AimOffset layer: pure model-space yaw +45 deg on upper body (spine + chest share yaw, weapon rides level).
    let aim_yaw = FRAC_PI_4;
    let mut layer = skeleton.rest.clone();
    layer[2].rotation = Quat::from_rotation_y(aim_yaw * 0.5);
    layer[3].rotation = Quat::from_rotation_y(aim_yaw * 0.5);
    layer[4].translation += Vec3::new(0., 0.1, 0.);
    layer[4].scale = Vec3::new(1.5, 1., 1.);

    let mask = skeleton
        .mask(&Mask {
            name: "upper".into(),
            branches: vec![Branch {
                bone: "spine".into(),
                weight: 1.,
            }],
        })
        .unwrap();

    let mut full = base.clone();
    blend_mesh_space_additive(
        &skeleton,
        &mut full,
        &layer,
        &skeleton.rest,
        1.,
        Some(&mask),
    );
    // Masked-out pelvis and leg remain bit-exact untouched.
    assert_eq!(full[0].rotation, base[0].rotation);
    assert_eq!(full[1].rotation, base[1].rotation);

    let mut global = vec![Mat4::IDENTITY; full.len()];
    skeleton.fk(&full, &mut global).unwrap();
    let expected_forward = Quat::from_rotation_y(aim_yaw) * Vec3::Z;
    let actual_forward = global[4].z_axis.truncate().normalize();
    let actual_up = global[4].y_axis.truncate().normalize();
    assert!(
        actual_forward.abs_diff_eq(expected_forward, 1e-5),
        "forward={actual_forward:?} expected={expected_forward:?}"
    );
    // Weapon stays strictly level (zero roll/pitch bleed from the 0.45 rad spine lean).
    assert!(actual_up.abs_diff_eq(Vec3::Y, 1e-5), "up={actual_up:?}");
    assert!(
        full[4]
            .translation
            .abs_diff_eq(base[4].translation + Vec3::new(0., 0.1, 0.), 1e-5)
    );
    assert!(full[4].scale.abs_diff_eq(Vec3::new(1.5, 1., 1.), 1e-5));

    // Half weight produces half the model-space aim yaw.
    let mut half = base.clone();
    blend_mesh_space_additive(
        &skeleton,
        &mut half,
        &layer,
        &skeleton.rest,
        0.5,
        Some(&mask),
    );
    skeleton.fk(&half, &mut global).unwrap();
    let half_forward = global[4].z_axis.truncate().normalize();
    assert!(
        half_forward.abs_diff_eq(Quat::from_rotation_y(aim_yaw * 0.5) * Vec3::Z, 1e-5),
        "half_forward={half_forward:?}"
    );
    assert!(
        global[4]
            .y_axis
            .truncate()
            .normalize()
            .abs_diff_eq(Vec3::Y, 1e-5)
    );
}

#[test]
fn soft_ik_provides_c1_reach_continuity_and_stretch_scales_segment_translations() {
    let rig = Rig {
        nodes: vec![
            node("hip", None, Vec3::ZERO),
            node("helper", Some(0), Vec3::X * 0.5),
            node("knee", Some(1), Vec3::X * 0.5),
            node("ankle", Some(2), Vec3::X * 1.0),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();
    let soft_limit = 0.15_f32;
    let max_len = 2.0_f32;
    let soft_start = max_len * (1. - soft_limit);

    let eval_reach = |dist: f32, soft: f32, stretch: f32| -> (Vec<Local>, Vec<Mat4>, f32, f32) {
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        skeleton.fk(&local, &mut global).unwrap();
        let ik = IkTargets {
            aim: vec![],
            limbs: vec![Limb {
                root: 0,
                mid: 2,
                tip: 3,
                target: Vec3::X * dist,
                pole: Vec3::new(1., 1., 0.),
                normal: None,
                weight: 1.,
                soft_limit: soft,
                max_stretch: stretch,
            }],
        };
        skeleton.solve_ik(&mut local, &mut global, &ik).unwrap();
        let reach = position(global[3]).length();
        let upper = (position(global[2]) - position(global[0])).normalize();
        let lower = (position(global[3]) - position(global[2])).normalize();
        let knee_bend = upper.dot(lower).clamp(-1., 1.).acos();
        (local, global, reach, knee_bend)
    };

    // Soft-IK matches exact reach below soft_start and compresses smoothly with C1 slope at soft_start.
    let mut prev_reach = 0_f32;
    let mut prev_bend = std::f32::consts::PI;
    for step in 0..=80 {
        let d = 1.5 + 0.01 * step as f32; // 1.50 ..= 2.30
        let (local, _, reach, bend) = eval_reach(d, soft_limit, 1.);
        assert_eq!(local[2].translation, skeleton.rest[2].translation);
        assert_eq!(local[3].translation, skeleton.rest[3].translation);
        assert!(reach > prev_reach, "non-monotonic reach at d={d}");
        assert!(bend < prev_bend, "non-monotonic knee bend at d={d}");
        if d <= soft_start {
            assert!((reach - d).abs() < 1e-5, "d={d}, reach={reach}");
        } else {
            let span = max_len - soft_start;
            let expected = soft_start + span * (1. - (-(d - soft_start) / span).exp());
            assert!((reach - expected).abs() < 1e-5, "d={d}, reach={reach}");
            assert!(
                reach < max_len,
                "soft-IK must approach max_len asymptotically"
            );
            assert!(bend > 0.01, "knee should not hard-lock at d={d}");
        }
        prev_reach = reach;
        prev_bend = bend;
    }

    // Verify C1 derivative continuity at d = soft_start.
    let eps = 1e-3_f32;
    let (_, _, r_left, _) = eval_reach(soft_start - eps, soft_limit, 1.);
    let (_, _, r_mid, _) = eval_reach(soft_start, soft_limit, 1.);
    let (_, _, r_right, _) = eval_reach(soft_start + eps, soft_limit, 1.);
    let slope_left = (r_mid - r_left) / eps;
    let slope_right = (r_right - r_mid) / eps;
    assert!(
        (slope_left - slope_right).abs() < 0.01,
        "slope_left={slope_left}, slope_right={slope_right}"
    );

    // Uniform stretch with helper bone reaches target accurately and clamps at max_stretch.
    let (stretched_local, stretched_global, reach_26, _) = eval_reach(2.6, 0., 1.5);
    assert!((reach_26 - 2.6).abs() < 1e-5);
    assert!(position(stretched_global[3]).abs_diff_eq(Vec3::X * 2.6, 1e-5));
    assert!((stretched_local[1].translation.length() - 0.65).abs() < 1e-5);
    assert!((stretched_local[2].translation.length() - 0.65).abs() < 1e-5);
    assert!((stretched_local[3].translation.length() - 1.30).abs() < 1e-5);
    for l in &stretched_local {
        assert_eq!(l.scale, Vec3::ONE);
    }

    let (_, _, reach_clamped, _) = eval_reach(4.5, 0., 1.5);
    assert!((reach_clamped - 3.0).abs() < 1e-5);

    // Invalid soft_limit / max_stretch values are rejected.
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::IDENTITY; local.len()];
    skeleton.fk(&local, &mut global).unwrap();
    for (soft, stretch) in [(-0.1, 1.), (0.6, 1.), (0., 0.9), (0., 2.1)] {
        let bad = IkTargets {
            aim: vec![],
            limbs: vec![Limb {
                root: 0,
                mid: 2,
                tip: 3,
                target: Vec3::X,
                pole: Vec3::Y,
                normal: None,
                weight: 1.,
                soft_limit: soft,
                max_stretch: stretch,
            }],
        };
        assert!(skeleton.solve_ik(&mut local, &mut global, &bad).is_err());
    }
}

#[test]
fn fabrik_4_bone_chain_converges_and_enforces_cone_and_hinge_limits() {
    use crate::animation::schema::{FabrikChainDef, JointLimitDef, JointLimitKind};

    let rig = Rig {
        nodes: vec![
            node("b0", None, Vec3::ZERO),
            node("b1", Some(0), Vec3::X),
            node("b2", Some(1), Vec3::X),
            node("b3", Some(2), Vec3::X),
            node("sibling", None, Vec3::Y * 5.),
        ],
        roots: vec![0, 4],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();

    // Unconstrained 4-bone convergence (both 3D target and collinear singularity).
    for target in [Vec3::new(1.5, 1.4, 0.7), Vec3::new(1.5, 0., 0.)] {
        let def = FabrikChainDef {
            name: "tail".into(),
            bones: vec!["b0".into(), "b1".into(), "b2".into(), "b3".into()],
            target: target.to_array(),
            max_iterations: 32,
            tolerance: 1e-3,
            limits: vec![],
            weight: 1.,
        };
        let chain = FabrikChain::bind(&skeleton, &def).unwrap();
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        skeleton.fk(&local, &mut global).unwrap();
        skeleton
            .solve_fabrik(&mut local, &mut global, &[chain])
            .unwrap();
        assert!(
            position(global[3]).distance(target) <= 1e-3,
            "target={target:?} got={:?}",
            position(global[3])
        );
        assert!(position(global[0]).abs_diff_eq(Vec3::ZERO, 1e-5));
        assert!(position(global[4]).abs_diff_eq(Vec3::Y * 5., 1e-5));
        for k in 0..3 {
            let seg_len = position(global[k]).distance(position(global[k + 1]));
            assert!((seg_len - 1.).abs() < 1e-4, "segment {k} len={seg_len}");
        }
    }

    // Cone limits: 0.45 rad per joint on a 4-bone chain.
    let cone_max = 0.45_f32;
    let cone_limits = ["b0", "b1", "b2"]
        .into_iter()
        .map(|bone| JointLimitDef {
            bone: bone.into(),
            kind: JointLimitKind::Cone {
                axis: [1., 0., 0.],
                max_angle: cone_max,
            },
        })
        .collect::<Vec<_>>();

    // Construct a guaranteed cone-feasible 3D target from valid joint angles (< 0.45 rad each).
    let cone_reachable = {
        let mut probe_local = skeleton.rest.clone();
        let mut probe_global = vec![Mat4::IDENTITY; probe_local.len()];
        probe_local[0].rotation = Quat::from_rotation_z(0.30);
        probe_local[1].rotation = Quat::from_rotation_z(0.35);
        probe_local[2].rotation =
            (Quat::from_rotation_y(0.20) * Quat::from_rotation_z(0.25)).normalize();
        skeleton.fk(&probe_local, &mut probe_global).unwrap();
        position(probe_global[3])
    };

    for (target, must_reach) in [(cone_reachable, true), (Vec3::new(0., 2.5, 0.), false)] {
        let def = FabrikChainDef {
            name: "cone_tail".into(),
            bones: vec!["b0".into(), "b1".into(), "b2".into(), "b3".into()],
            target: target.to_array(),
            max_iterations: 40,
            tolerance: 1e-3,
            limits: cone_limits.clone(),
            weight: 1.,
        };
        let chain = FabrikChain::bind(&skeleton, &def).unwrap();
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        skeleton.fk(&local, &mut global).unwrap();
        skeleton
            .solve_fabrik(&mut local, &mut global, &[chain])
            .unwrap();
        if must_reach {
            assert!(
                position(global[3]).distance(target) <= 2e-3,
                "got={:?} target={target:?}",
                position(global[3])
            );
        }
        // Verify every joint respects its parent-space cone limit.
        for k in 0..3 {
            let parent_x = if k == 0 {
                Vec3::X
            } else {
                global[k - 1].x_axis.truncate().normalize()
            };
            let dir = (position(global[k + 1]) - position(global[k])).normalize();
            let angle = parent_x.dot(dir).clamp(-1., 1.).acos();
            assert!(
                angle <= cone_max + 1e-3,
                "joint {k} cone angle {angle} > {cone_max}"
            );
        }
    }

    // Hinge limits around +Z in [0.0, 0.6]: planar motion, no negative bending.
    let hinge_limits = ["b0", "b1", "b2"]
        .into_iter()
        .map(|bone| JointLimitDef {
            bone: bone.into(),
            kind: JointLimitKind::Hinge {
                axis: [0., 0., 1.],
                min_angle: 0.,
                max_angle: 0.6,
            },
        })
        .collect::<Vec<_>>();
    // Guaranteed hinge-feasible planar target from valid angles (0.25, 0.40, 0.45) in [0.0, 0.6].
    let hinge_reachable = {
        let mut probe_local = skeleton.rest.clone();
        let mut probe_global = vec![Mat4::IDENTITY; probe_local.len()];
        probe_local[0].rotation = Quat::from_rotation_z(0.25);
        probe_local[1].rotation = Quat::from_rotation_z(0.40);
        probe_local[2].rotation = Quat::from_rotation_z(0.45);
        skeleton.fk(&probe_local, &mut probe_global).unwrap();
        position(probe_global[3])
    };
    for (target, must_reach) in [(hinge_reachable, true), (Vec3::new(1.6, -1.0, 0.8), false)] {
        let def = FabrikChainDef {
            name: "hinge_arm".into(),
            bones: vec!["b0".into(), "b1".into(), "b2".into(), "b3".into()],
            target: target.to_array(),
            max_iterations: 40,
            tolerance: 1e-3,
            limits: hinge_limits.clone(),
            weight: 1.,
        };
        let chain = FabrikChain::bind(&skeleton, &def).unwrap();
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        skeleton.fk(&local, &mut global).unwrap();
        skeleton
            .solve_fabrik(&mut local, &mut global, &[chain])
            .unwrap();
        if must_reach {
            assert!(position(global[3]).distance(target) <= 2e-3);
        }
        for k in 0..3 {
            assert!(
                position(global[k + 1]).z.abs() < 1e-4,
                "out-of-plane joint {k}"
            );
            let parent_x = if k == 0 {
                Vec3::X
            } else {
                global[k - 1].x_axis.truncate().normalize()
            };
            let dir = (position(global[k + 1]) - position(global[k])).normalize();
            let signed = Vec3::Z.dot(parent_x.cross(dir)).atan2(parent_x.dot(dir));
            assert!(
                (-1e-3..=0.6 + 1e-3).contains(&signed),
                "joint {k} hinge angle {signed}"
            );
        }
    }

    // Bind rejects non-descending chain and out-of-chain limit bone.
    let bad_order = FabrikChainDef {
        name: "bad".into(),
        bones: vec!["b0".into(), "b2".into(), "b1".into()],
        target: [1., 0., 0.],
        max_iterations: 10,
        tolerance: 1e-3,
        limits: vec![],
        weight: 1.,
    };
    assert!(FabrikChain::bind(&skeleton, &bad_order).is_err());

    let bad_limit = FabrikChainDef {
        name: "bad_limit".into(),
        bones: vec!["b0".into(), "b1".into()],
        target: [1., 0., 0.],
        max_iterations: 10,
        tolerance: 1e-3,
        limits: vec![JointLimitDef {
            bone: "sibling".into(),
            kind: JointLimitKind::Cone {
                axis: [1., 0., 0.],
                max_angle: 0.5,
            },
        }],
        weight: 1.,
    };
    assert!(FabrikChain::bind(&skeleton, &bad_limit).is_err());
}

#[test]
fn twist_rig_extracts_pure_axial_twist_and_distributes_across_forearm_bones() {
    use crate::animation::schema::{TwistRuleDef, TwistTargetDef};

    let rig = Rig {
        nodes: vec![
            node("elbow", None, Vec3::ZERO),
            node("forearm_twist_1", Some(0), Vec3::X * 0.1),
            node("forearm_twist_2", Some(0), Vec3::X * 0.2),
            node("wrist", Some(0), Vec3::X * 0.3),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();
    let twist_rig = TwistRig::bind(
        &skeleton,
        &[TwistRuleDef {
            source: "wrist".into(),
            axis: [1., 0., 0.],
            targets: vec![
                TwistTargetDef {
                    bone: "forearm_twist_1".into(),
                    weight: 0.35,
                },
                TwistTargetDef {
                    bone: "forearm_twist_2".into(),
                    weight: 0.70,
                },
            ],
        }],
    )
    .unwrap();

    for (swing_angle, twist_angle, negate) in [(0.6_f32, 1.2_f32, false), (-0.4, -0.9, true)] {
        let mut local = skeleton.rest.clone();
        let combined = Quat::from_rotation_z(swing_angle) * Quat::from_rotation_x(twist_angle);
        local[3].rotation = if negate { -combined } else { combined };
        twist_rig.apply(&skeleton, &mut local).unwrap();

        let expected_1 = Quat::from_rotation_x(twist_angle * 0.35);
        let expected_2 = Quat::from_rotation_x(twist_angle * 0.70);
        assert!(
            local[1].rotation.abs_diff_eq(expected_1, 1e-5)
                || local[1].rotation.abs_diff_eq(-expected_1, 1e-5)
        );
        assert!(
            local[2].rotation.abs_diff_eq(expected_2, 1e-5)
                || local[2].rotation.abs_diff_eq(-expected_2, 1e-5)
        );
    }

    // Invalid rule (target == source) fails at bind.
    assert!(
        TwistRig::bind(
            &skeleton,
            &[TwistRuleDef {
                source: "wrist".into(),
                axis: [1., 0., 0.],
                targets: vec![TwistTargetDef {
                    bone: "wrist".into(),
                    weight: 0.5,
                }],
            }],
        )
        .is_err()
    );
}

#[test]
fn modify_bone_overrides_work_in_local_and_model_space_for_replace_and_add() {
    use std::f32::consts::FRAC_PI_2;

    let mut rig = Rig {
        nodes: vec![
            node("root", None, Vec3::ZERO),
            node("parent", Some(0), Vec3::Y),
            node("child", Some(1), Vec3::X),
            node("tip", Some(2), Vec3::X),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    rig.nodes[1].rotation = Quat::from_rotation_y(FRAC_PI_2).to_array();
    let skeleton = Skeleton::new(&rig).unwrap();

    // Local Replace at weight 0.5.
    let op_local_replace = BoneOverride::bind(
        &skeleton,
        &BoneModifyDef {
            bone: "child".into(),
            space: BoneSpace::Local,
            mode: BoneModifyMode::Replace,
            translation: Some([3., 0., 0.]),
            rotation: Some(Quat::from_rotation_z(1.0).to_array()),
            scale: Some([3., 1., 1.]),
            weight: 0.5,
        },
    )
    .unwrap();
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::IDENTITY; local.len()];
    skeleton.fk(&local, &mut global).unwrap();
    skeleton
        .apply_bone_overrides(&mut local, &mut global, &[op_local_replace])
        .unwrap();
    assert!(
        local[2]
            .translation
            .abs_diff_eq(Vec3::new(2., 0., 0.), 1e-5)
    );
    assert!(
        local[2]
            .rotation
            .abs_diff_eq(Quat::from_rotation_z(0.5), 1e-5)
    );
    assert!(local[2].scale.abs_diff_eq(Vec3::new(2., 1., 1.), 1e-5));

    // Local Add.
    let op_local_add = BoneOverride::bind(
        &skeleton,
        &BoneModifyDef {
            bone: "child".into(),
            space: BoneSpace::Local,
            mode: BoneModifyMode::Add,
            translation: Some([0., 2., 0.]),
            rotation: Some(Quat::from_rotation_x(0.4).to_array()),
            scale: Some([0., 0.5, 0.]),
            weight: 1.,
        },
    )
    .unwrap();
    let mut local = skeleton.rest.clone();
    skeleton.fk(&local, &mut global).unwrap();
    skeleton
        .apply_bone_overrides(&mut local, &mut global, &[op_local_add])
        .unwrap();
    assert!(
        local[2]
            .translation
            .abs_diff_eq(Vec3::new(1., 2., 0.), 1e-5)
    );
    assert!(
        local[2]
            .rotation
            .abs_diff_eq(Quat::from_rotation_x(0.4), 1e-5)
    );
    assert!(local[2].scale.abs_diff_eq(Vec3::new(1., 1.5, 1.), 1e-5));

    // Model Replace on child under 90-deg rotated parent updates child and tip in model space.
    let desired_pos = Vec3::new(3., 2., -1.);
    let desired_rot = Quat::from_rotation_z(0.5);
    let op_model_replace = BoneOverride::bind(
        &skeleton,
        &BoneModifyDef {
            bone: "child".into(),
            space: BoneSpace::Model,
            mode: BoneModifyMode::Replace,
            translation: Some(desired_pos.to_array()),
            rotation: Some(desired_rot.to_array()),
            scale: Some([2., 2., 2.]),
            weight: 1.,
        },
    )
    .unwrap();
    let mut local = skeleton.rest.clone();
    skeleton.fk(&local, &mut global).unwrap();
    skeleton
        .apply_bone_overrides(&mut local, &mut global, &[op_model_replace])
        .unwrap();
    assert!(position(global[2]).abs_diff_eq(desired_pos, 1e-5));
    assert!(
        global[2]
            .x_axis
            .truncate()
            .abs_diff_eq(desired_rot * Vec3::X * 2., 1e-5)
    );
    // Tip must follow the updated child transform immediately.
    assert!(position(global[3]).abs_diff_eq(desired_pos + desired_rot * Vec3::X * 2., 1e-5));

    // Model Add shifts position and left-multiplies rotation in character model space.
    let op_model_add = BoneOverride::bind(
        &skeleton,
        &BoneModifyDef {
            bone: "child".into(),
            space: BoneSpace::Model,
            mode: BoneModifyMode::Add,
            translation: Some([0., 1., 0.]),
            rotation: Some(Quat::from_rotation_x(0.5).to_array()),
            scale: None,
            weight: 1.,
        },
    )
    .unwrap();
    let mut local = skeleton.rest.clone();
    skeleton.fk(&local, &mut global).unwrap();
    let before_pos = position(global[2]);
    let before_x = global[2].x_axis.truncate();
    skeleton
        .apply_bone_overrides(&mut local, &mut global, &[op_model_add])
        .unwrap();
    assert!(position(global[2]).abs_diff_eq(before_pos + Vec3::Y, 1e-5));
    assert!(
        global[2]
            .x_axis
            .truncate()
            .abs_diff_eq(Quat::from_rotation_x(0.5) * before_x, 1e-5)
    );

    // Validation rejects zero quaternion and out-of-range weight.
    assert!(
        BoneOverride::bind(
            &skeleton,
            &BoneModifyDef {
                bone: "child".into(),
                space: BoneSpace::Local,
                mode: BoneModifyMode::Replace,
                translation: None,
                rotation: Some([0.; 4]),
                scale: None,
                weight: 1.,
            },
        )
        .is_err()
    );
}

#[test]
fn spring_bone_sways_prevents_capsule_penetration_is_deterministic_at_zero_dt_and_resets() {
    use crate::animation::schema::{SpringChainDef, SpringColliderDef};

    const DT: f32 = 1. / 60.;
    let rig = Rig {
        nodes: vec![
            node("body", None, Vec3::ZERO),
            node("head", Some(0), Vec3::new(0., 1.4, 0.35)),
            node("hair_0", Some(1), Vec3::ZERO),
            node("hair_1", Some(2), -Vec3::Y * 0.4),
            node("hair_2", Some(3), -Vec3::Y * 0.4),
        ],
        roots: vec![0],
        ..Rig::default()
    };
    let skeleton = Skeleton::new(&rig).unwrap();

    // Part 1: Sway during motion & sudden stop, dt==0 determinism, reset(), and teleport guard.
    let sway_rig = SpringBoneRig::bind(
        &skeleton,
        &[SpringChainDef {
            name: "hair".into(),
            bones: vec!["hair_0".into(), "hair_1".into(), "hair_2".into()],
            stiffness: 0.4,
            damping: 0.2,
            gravity: [0., -9.8, 0.],
            wind: [0., 0., 0.],
            max_angle: 1.2,
            radius: 0.05,
            weight: 1.,
        }],
        &[],
    )
    .unwrap();
    let mut state = SpringBoneState::default();
    let mut local = skeleton.rest.clone();
    let mut global = vec![Mat4::IDENTITY; local.len()];

    // Initial solve snaps to animated pose.
    skeleton.fk(&local, &mut global).unwrap();
    sway_rig
        .solve(
            &skeleton,
            &mut state,
            &mut local,
            &mut global,
            Mat4::IDENTITY,
            DT,
        )
        .unwrap();
    assert!(position(global[4]).abs_diff_eq(Vec3::new(0., 0.6, 0.35), 1e-5));

    // Character moves rapidly along +Z; hair trails behind (negative model Z relative to head).
    let mut last_model = Mat4::IDENTITY;
    for tick in 1..=15 {
        last_model = Mat4::from_translation(Vec3::Z * (0.06 * tick as f32));
        local.copy_from_slice(&skeleton.rest);
        skeleton.fk(&local, &mut global).unwrap();
        sway_rig
            .solve(
                &skeleton,
                &mut state,
                &mut local,
                &mut global,
                last_model,
                DT,
            )
            .unwrap();
    }
    let trailing_z = position(global[4]).z;
    assert!(
        trailing_z < 0.30,
        "hair should trail behind head during forward motion: trailing_z={trailing_z}"
    );

    // dt == 0 is completely deterministic with zero state drift.
    let snapshot_local = local.clone();
    let snapshot_global = global.clone();
    for _ in 0..3 {
        local.copy_from_slice(&skeleton.rest);
        skeleton.fk(&local, &mut global).unwrap();
        sway_rig
            .solve(
                &skeleton,
                &mut state,
                &mut local,
                &mut global,
                last_model,
                0.,
            )
            .unwrap();
        assert_eq!(global, snapshot_global);
        for (a, b) in local.iter().zip(&snapshot_local) {
            assert_eq!(a.rotation, b.rotation);
        }
    }

    // Sudden stop: hair swings forward relative to trailing_z and damps toward rest.
    let mut peak_forward = trailing_z;
    for _ in 0..25 {
        local.copy_from_slice(&skeleton.rest);
        skeleton.fk(&local, &mut global).unwrap();
        sway_rig
            .solve(
                &skeleton,
                &mut state,
                &mut local,
                &mut global,
                last_model,
                DT,
            )
            .unwrap();
        peak_forward = peak_forward.max(position(global[4]).z);
    }
    assert!(
        peak_forward > trailing_z + 0.05,
        "hair should swing forward after sudden stop: trailing={trailing_z}, peak={peak_forward}"
    );

    // reset() immediately snaps back to exact animated rest pose.
    state.reset();
    local.copy_from_slice(&skeleton.rest);
    skeleton.fk(&local, &mut global).unwrap();
    sway_rig
        .solve(
            &skeleton,
            &mut state,
            &mut local,
            &mut global,
            Mat4::IDENTITY,
            DT,
        )
        .unwrap();
    assert!(position(global[4]).abs_diff_eq(Vec3::new(0., 0.6, 0.35), 1e-5));

    // Build sway again, then verify dt > 0.25 teleport guard snaps immediately.
    for tick in 1..=8 {
        let m = Mat4::from_translation(Vec3::Z * (0.08 * tick as f32));
        local.copy_from_slice(&skeleton.rest);
        skeleton.fk(&local, &mut global).unwrap();
        sway_rig
            .solve(&skeleton, &mut state, &mut local, &mut global, m, DT)
            .unwrap();
    }
    assert!((position(global[4]).z - 0.35).abs() > 0.02);
    local.copy_from_slice(&skeleton.rest);
    skeleton.fk(&local, &mut global).unwrap();
    sway_rig
        .solve(
            &skeleton,
            &mut state,
            &mut local,
            &mut global,
            Mat4::IDENTITY,
            0.5,
        )
        .unwrap();
    assert!(position(global[4]).abs_diff_eq(Vec3::new(0., 0.6, 0.35), 1e-5));

    // Part 2: Capsule collider anti-penetration under strong wind driving hair into the torso.
    let cap_a = Vec3::new(0., 0.5, 0.);
    let cap_b = Vec3::new(0., 1.3, 0.);
    let cap_radius = 0.25_f32;
    let hair_radius = 0.05_f32;
    let min_clearance = cap_radius + hair_radius;
    let collide_rig = SpringBoneRig::bind(
        &skeleton,
        &[SpringChainDef {
            name: "cape".into(),
            bones: vec!["hair_0".into(), "hair_1".into(), "hair_2".into()],
            stiffness: 0.2,
            damping: 0.3,
            gravity: [0., -9.8, 0.],
            wind: [0., 0., -20.],
            max_angle: 1.5,
            radius: hair_radius,
            weight: 1.,
        }],
        &[SpringColliderDef {
            bone: "body".into(),
            offset: cap_a.to_array(),
            end_offset: Some(cap_b.to_array()),
            radius: cap_radius,
        }],
    )
    .unwrap();

    let mut collide_state = SpringBoneState::default();
    let dist_to_capsule = |p: Vec3| -> f32 {
        let ab = cap_b - cap_a;
        let t = ((p - cap_a).dot(ab) / ab.length_squared()).clamp(0., 1.);
        p.distance(cap_a + ab * t)
    };
    for _ in 0..40 {
        local.copy_from_slice(&skeleton.rest);
        skeleton.fk(&local, &mut global).unwrap();
        collide_rig
            .solve(
                &skeleton,
                &mut collide_state,
                &mut local,
                &mut global,
                Mat4::IDENTITY,
                DT,
            )
            .unwrap();
        for bone in [3, 4] {
            let d = dist_to_capsule(position(global[bone]));
            assert!(
                d >= min_clearance - 1e-4,
                "bone {bone} penetrated capsule: dist={d} < {min_clearance}"
            );
        }
        assert!((position(global[2]).distance(position(global[3])) - 0.4).abs() < 1e-4);
        assert!((position(global[3]).distance(position(global[4])) - 0.4).abs() < 1e-4);
    }

    // Bind rejects invalid chain / collider parameters.
    assert!(
        SpringBoneRig::bind(
            &skeleton,
            &[SpringChainDef {
                name: "bad".into(),
                bones: vec!["hair_0".into()],
                stiffness: 0.5,
                damping: 0.3,
                gravity: [0.; 3],
                wind: [0.; 3],
                max_angle: 1.,
                radius: 0.,
                weight: 1.,
            }],
            &[],
        )
        .is_err()
    );
    assert!(
        SpringBoneRig::bind(
            &skeleton,
            &[],
            &[SpringColliderDef {
                bone: "body".into(),
                offset: [0.; 3],
                end_offset: None,
                radius: 0.,
            }],
        )
        .is_err()
    );
}
