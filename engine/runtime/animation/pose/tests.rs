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
            },
            Limb {
                root: 1,
                mid: 6,
                tip: 4,
                target: Vec3::new(1., 2., -1.),
                pole: Vec3::new(0., 1., -2.),
                normal: Some(normal),
                weight: 1.,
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
