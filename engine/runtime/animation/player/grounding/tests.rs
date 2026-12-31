use super::*;
use crate::{
    animation::LegChain,
    rig::{Node, Rig},
};
use glam::Quat;

const DT: f32 = 1. / 60.;
const SOLE: f32 = 0.05;
const PELVIS: usize = 1;
const LEFT: usize = 4;
const RIGHT: usize = 7;

fn skeleton() -> Skeleton {
    let node = |name: &str, parent, translation: Vec3| Node {
        name: name.into(),
        parent,
        translation: translation.to_array(),
        rotation: Quat::IDENTITY.to_array(),
        scale: [1.; 3],
        mesh: None,
        skin: None,
    };
    Skeleton::new(&Rig {
        nodes: vec![
            node("root", None, Vec3::ZERO),
            node("hips", Some(0), Vec3::Y * (1. + SOLE)),
            node("left", Some(1), -Vec3::X * 0.15),
            node("knee", Some(2), -Vec3::Y * 0.5),
            node("foot", Some(3), -Vec3::Y * 0.5),
            node("right", Some(1), Vec3::X * 0.15),
            node("knee", Some(5), -Vec3::Y * 0.5),
            node("foot", Some(6), -Vec3::Y * 0.5),
        ],
        roots: vec![0],
        ..Rig::default()
    })
    .unwrap()
}

fn node(max_pelvis: f32) -> PoseNodeKind {
    let leg = |side: &str, x| LegChain {
        thigh: side.into(),
        shin: format!("root/hips/{side}/knee"),
        ankle: format!("root/hips/{side}/knee/foot"),
        pole: [x, 0.5, 0.6],
        sole_height: SOLE,
    };
    PoseNodeKind::Ground {
        input: "motion".into(),
        pelvis: "hips".into(),
        legs: vec![leg("left", -0.15), leg("right", 0.15)],
        plant: 0.025,
        release: 0.08,
        max_distance: 0.35,
        max_pelvis,
    }
}

fn floor(p: Vec3) -> Option<GroundHit> {
    Some(GroundHit {
        position: p.with_y(0.),
        normal: Vec3::Y,
    })
}

struct Walker {
    skel: Skeleton,
    rig: GroundRig,
    state: Grounding,
    input: Vec<Local>,
    output: Vec<Local>,
    global: Vec<Mat4>,
}

impl Walker {
    fn new(max_pelvis: f32) -> Self {
        let skel = skeleton();
        let rig = GroundRig::bind(&skel, &node(max_pelvis)).unwrap();
        Self {
            input: skel.rest.clone(),
            output: skel.rest.clone(),
            global: vec![Mat4::IDENTITY; skel.rest.len()],
            state: Grounding::default(),
            skel,
            rig,
        }
    }

    fn step(&mut self, dt: f32, model: Mat4, ground: impl Fn(Vec3) -> Option<GroundHit>) {
        // The pose graph supplies a fresh animated pose on every evaluation.
        self.output.copy_from_slice(&self.input);
        self.skel.fk(&self.output, &mut self.global).unwrap();
        self.state
            .solve(
                &self.rig,
                &self.skel,
                &mut self.output,
                &mut self.global,
                Surface::World {
                    model,
                    ground: &ground,
                },
                dt,
            )
            .unwrap();
        assert!(self.global.iter().all(Mat4::is_finite));
        assert!(self.state.slip.is_finite() && self.state.pelvis.is_finite());
        assert_eq!(self.output[0].translation, self.input[0].translation);
        let mut check = self.global.clone();
        self.skel.fk(&self.output, &mut check).unwrap();
        assert!(
            check
                .iter()
                .zip(&self.global)
                .all(|(a, b)| a.abs_diff_eq(*b, 1e-5))
        );
    }

    fn sole(&self, foot: usize, model: Mat4) -> Vec3 {
        model.transform_point3(self.global[foot].transform_point3(-Vec3::Y * SOLE))
    }
}

#[test]
fn bind_checks_paths_hierarchy_aliases_and_ranges() {
    let skel = skeleton();
    assert!(GroundRig::bind(&skel, &PoseNodeKind::Rest).is_err());
    let mut single = node(0.1);
    if let PoseNodeKind::Ground { legs, .. } = &mut single {
        legs.pop();
    }
    assert!(GroundRig::bind(&skel, &single).is_ok());
    for case in 0..11 {
        let mut invalid = node(0.1);
        let PoseNodeKind::Ground {
            pelvis,
            legs,
            plant,
            release,
            max_distance,
            max_pelvis,
            ..
        } = &mut invalid
        else {
            unreachable!()
        };
        match case {
            0 => *pelvis = "left".into(),
            1 => {
                legs[1] = legs[0].clone();
                legs[1].thigh = "root/hips/left".into();
            }
            2 => legs[0].ankle = "root/hips/right/knee/foot".into(),
            3 => legs[1].shin = "knee".into(),
            4 => legs[0].sole_height = -1.,
            5 => legs[1].pole[1] = f32::NAN,
            6 => *plant = *release,
            7 => *max_distance = f32::INFINITY,
            8 => *max_pelvis = *max_distance + 1.,
            9 => legs.clear(),
            _ => legs.push(legs[0].clone()),
        }
        assert!(GroundRig::bind(&skel, &invalid).is_err(), "case {case}");
    }
}

#[test]
fn parent_space_locks_reduce_measured_slip_during_translation_and_turn() {
    let mut on = Walker::new(0.15);
    let mut off = Walker::new(0.15);
    let mut travel = [0_f32; 2];
    let mut last = [Vec3::ZERO; 2];
    for tick in 0..=12 {
        let t = tick as f32 / 12.;
        let model = Mat4::from_scale_rotation_translation(
            Vec3::splat(1.5),
            Quat::from_rotation_y(0.45 * t),
            Vec3::new(2., 0., 1. + 0.3 * t),
        );
        on.step(DT, model, floor);
        off.step(DT, model, |_| None);
        assert_eq!(on.state.locked, 2);
        assert_eq!(off.state.locked, 0);
        assert!(on.state.slip < 1e-4);
        for (i, foot) in [off.sole(LEFT, model), on.sole(LEFT, model)]
            .into_iter()
            .enumerate()
        {
            if tick > 0 {
                travel[i] += (foot - last[i]).with_y(0.).length();
            }
            last[i] = foot;
        }
    }
    eprintln!(
        "12 steps, horizontal sole travel: unlocked={}, locked={}",
        travel[0], travel[1]
    );
    assert!(travel[0] > 0.25 && travel[1] < 0.001);
}

#[test]
fn slip_uses_actual_solved_feet_and_zero_dt_replays_the_same_step() {
    let mut walker = Walker::new(0.);
    walker.step(0., Mat4::IDENTITY, floor);
    let before = walker.sole(LEFT, Mat4::IDENTITY);
    let model = Mat4::from_translation(Vec3::Z * 0.28);
    walker.step(DT, model, floor);
    let measured = (walker.sole(LEFT, model) - before).with_y(0.).length();
    assert!(measured > 0.005);
    assert!((walker.state.slip - measured).abs() < 1e-5);
    let pose = walker.global.clone();
    for _ in 0..3 {
        walker.step(0., model, floor);
        assert_eq!(pose, walker.global);
        assert_eq!(walker.state.locked, 2);
        assert!((walker.state.slip - measured).abs() < 1e-5);
    }
    walker.step(DT, model, floor);
    assert!(walker.state.slip < 1e-5);
}

#[test]
fn lift_hysteresis_loss_of_ground_range_and_teleport_release_support() {
    let mut walker = Walker::new(0.15);
    for (lift, locked) in [(0., 2), (0.05, 2), (0.1, 1), (0.05, 1), (0.01, 2)] {
        walker.input[2].translation.y = lift;
        walker.step(DT, Mat4::IDENTITY, floor);
        assert_eq!(walker.state.locked, locked);
    }
    walker.step(
        DT,
        Mat4::IDENTITY,
        |p| if p.x < 0. { floor(p) } else { None },
    );
    assert_eq!(walker.state.locked, 1);
    walker.step(DT, Mat4::IDENTITY, |_| None);
    assert_eq!(walker.state.locked, 0);
    // Releasing support blends pelvis back smoothly across the lock blend window.
    assert!(walker.state.pelvis < 0. && walker.state.pelvis > -0.01);
    for _ in 0..2 {
        walker.step(DT, Mat4::IDENTITY, |_| None);
    }
    assert_eq!(walker.state.locked, 0);
    assert_eq!(walker.state.pelvis, 0.);
    walker.step(DT, Mat4::IDENTITY, floor);
    walker.input[2].translation.z = 0.4;
    walker.step(DT, Mat4::IDENTITY, floor);
    assert_eq!(walker.state.locked, 1);
    walker.input[2].translation.z = 0.;
    let jump = Mat4::from_translation(Vec3::X * 20.);
    walker.step(DT, jump, floor);
    assert_eq!(walker.state.locked, 0);
    walker.step(0., jump, floor);
    assert_eq!(walker.state.locked, 0);
    walker.step(DT, jump, floor);
    assert_eq!(walker.state.locked, 2);
    assert_eq!(walker.state.slip, 0.);
}

#[test]
fn single_leg_requeries_the_support_and_reuses_ik_storage_after_a_miss() {
    let mut walker = Walker::new(0.15);
    let mut single = node(0.15);
    if let PoseNodeKind::Ground { legs, .. } = &mut single {
        legs.pop();
    }
    walker.rig = GroundRig::bind(&walker.skel, &single).unwrap();
    walker.step(DT, Mat4::IDENTITY, floor);
    assert_eq!(walker.state.locked, 1);
    let original = walker.state.clone();
    let storage = walker.state.targets.0.limbs.as_ptr();
    let shifted = Mat4::from_translation(Vec3::Z * 0.12);
    walker.step(DT, shifted, |p| {
        assert!(p.z.abs() < 1e-6);
        floor(p)
    });
    assert_eq!(walker.state.locked, 1);
    assert!(walker.sole(LEFT, shifted).z.abs() < 1e-5);
    walker.step(DT, shifted, |p| floor(p + Vec3::X * 5.));
    assert_eq!(walker.state.locked, 0);
    walker.step(DT, shifted, floor);
    assert_eq!(walker.state.locked, 1);
    assert!((walker.sole(LEFT, shifted).z - 0.12).abs() < 1e-5);
    assert_eq!(walker.state.slip, 0.);
    assert_eq!(storage, walker.state.targets.0.limbs.as_ptr());
    walker.state = original;
    walker.step(DT, shifted, floor);
    assert!(walker.sole(LEFT, shifted).z.abs() < 1e-5);
}

#[test]
fn lower_step_limits_pelvis_for_both_legs_under_rotated_parent() {
    let mut walker = Walker::new(0.15);
    let q = Quat::from_rotation_z(0.7);
    walker.input[0].rotation = q;
    walker.input[PELVIS].rotation = q.conjugate();
    walker.input[PELVIS].translation = q.conjugate() * walker.input[PELVIS].translation;
    let steps = |p: Vec3| {
        Some(GroundHit {
            position: p.with_y(if p.x < 0. { -0.1 } else { 0.12 }),
            normal: Vec3::Y,
        })
    };
    walker.step(DT, Mat4::IDENTITY, steps);
    assert_eq!(walker.state.locked, 2);
    assert!((walker.state.pelvis + 0.1).abs() < 1e-5);
    assert!((walker.sole(LEFT, Mat4::IDENTITY).y + 0.1).abs() < 1e-4);
    assert!((walker.sole(RIGHT, Mat4::IDENTITY).y - 0.12).abs() < 1e-4);
    let next = |p: Vec3| {
        Some(GroundHit {
            position: p.with_y(-0.25),
            normal: Vec3::Y,
        })
    };
    walker.step(DT, Mat4::IDENTITY, next);
    assert!((walker.state.pelvis + 0.15).abs() < 1e-5);
}

#[test]
fn slope_alignment_and_invalid_contacts_leave_finite_poses() {
    let mut walker = Walker::new(0.15);
    let normal = Vec3::new(0., 2., -1.);
    walker.step(DT, Mat4::IDENTITY, |p| {
        Some(GroundHit {
            position: p.with_y(0.),
            normal,
        })
    });
    assert_eq!(walker.state.locked, 2);
    assert!(
        walker.global[LEFT]
            .y_axis
            .truncate()
            .abs_diff_eq(normal.normalize(), 1e-4)
    );
    assert!(walker.sole(LEFT, Mat4::IDENTITY).y.abs() < 1e-4);
    for (y, normal) in [
        (0., Vec3::ZERO),
        (0., -Vec3::Y),
        (0., Vec3::new(1., 0.1, 0.)),
        (f32::NAN, Vec3::Y),
        (0., Vec3::splat(f32::INFINITY)),
        (-1., Vec3::Y),
    ] {
        walker.step(DT, Mat4::IDENTITY, |p| {
            Some(GroundHit {
                position: p.with_y(y),
                normal,
            })
        });
        assert_eq!(walker.state.locked, 0);
    }
    walker.step(DT, Mat4::ZERO, floor);
    assert_eq!(walker.state.locked, 0);
    walker.input[LEFT].translation = Vec3::ZERO;
    walker.input[2].translation.y = -0.5;
    walker.step(DT, Mat4::IDENTITY, floor);
    assert_eq!(walker.state.locked, 1);
}

#[test]
fn world_foot_locking_blends_smoothly_on_release_and_replant_and_snaps_on_teleport_or_zero_dt() {
    let mut walker = Walker::new(0.15);
    let lower_step = |p: Vec3| {
        Some(GroundHit {
            position: p.with_y(-0.1),
            normal: Vec3::Y,
        })
    };
    // Initial spawn locks immediately at full weight.
    walker.step(DT, Mat4::IDENTITY, lower_step);
    assert_eq!(walker.state.locked, 2);
    assert_eq!(walker.state.blend_weight(0), 1.);
    assert!((walker.state.pelvis + 0.1).abs() < 1e-5);
    assert!((walker.sole(LEFT, Mat4::IDENTITY).y + 0.1).abs() < 1e-4);

    // Stepping off the ledge decays ankle and pelvis smoothly over LOCK_BLEND_SECONDS (45 ms).
    walker.step(DT, Mat4::IDENTITY, |_| None);
    assert_eq!(walker.state.locked, 0);
    let w1 = walker.state.blend_weight(0);
    let p1 = walker.state.pelvis;
    let s1 = walker.sole(LEFT, Mat4::IDENTITY).y;
    assert!(w1 > 0.55 && w1 < 0.70, "w1={w1}");
    assert!(p1 > -0.09 && p1 < -0.05, "p1={p1}");
    assert!(s1 > -0.09 && s1 < -0.05, "s1={s1}");

    walker.step(DT, Mat4::IDENTITY, |_| None);
    let w2 = walker.state.blend_weight(0);
    let p2 = walker.state.pelvis;
    let s2 = walker.sole(LEFT, Mat4::IDENTITY).y;
    assert!(w2 > 0.20 && w2 < 0.35, "w2={w2}");
    assert!(p2 > p1 && p2 < -0.005, "p1={p1}, p2={p2}");
    assert!(s2 > s1 && s2 < -0.005, "s1={s1}, s2={s2}");

    walker.step(DT, Mat4::IDENTITY, |_| None);
    assert_eq!(walker.state.blend_weight(0), 0.);
    assert_eq!(walker.state.pelvis, 0.);
    assert!(walker.sole(LEFT, Mat4::IDENTITY).y.abs() < 1e-4);

    // Re-planting after swing ramps weight, ankle, and pelvis smoothly back to 1.0.
    walker.step(DT, Mat4::IDENTITY, lower_step);
    assert_eq!(walker.state.locked, 2);
    let in_w1 = walker.state.blend_weight(0);
    let in_p1 = walker.state.pelvis;
    let in_s1 = walker.sole(LEFT, Mat4::IDENTITY).y;
    assert!(in_w1 > 0.30 && in_w1 < 0.45, "in_w1={in_w1}");
    assert!(in_p1 < -0.01 && in_p1 > -0.06, "in_p1={in_p1}");
    assert!(in_s1 < -0.01 && in_s1 > -0.06, "in_s1={in_s1}");

    walker.step(DT, Mat4::IDENTITY, lower_step);
    let in_w2 = walker.state.blend_weight(0);
    let in_p2 = walker.state.pelvis;
    let in_s2 = walker.sole(LEFT, Mat4::IDENTITY).y;
    assert!(in_w2 > 0.68 && in_w2 < 0.80, "in_w2={in_w2}");
    assert!(
        in_p2 < in_p1 && in_p2 > -0.095,
        "in_p1={in_p1}, in_p2={in_p2}"
    );
    assert!(
        in_s2 < in_s1 && in_s2 > -0.095,
        "in_s1={in_s1}, in_s2={in_s2}"
    );

    walker.step(DT, Mat4::IDENTITY, lower_step);
    assert_eq!(walker.state.blend_weight(0), 1.);
    assert!((walker.state.pelvis + 0.1).abs() < 1e-5);
    assert!((walker.sole(LEFT, Mat4::IDENTITY).y + 0.1).abs() < 1e-4);

    // Zero-dt release snaps cleanly to 0 instead of stalling mid-blend.
    walker.step(0., Mat4::IDENTITY, |_| None);
    assert_eq!(walker.state.locked, 0);
    assert_eq!(walker.state.blend_weight(0), 0.);
    assert_eq!(walker.state.pelvis, 0.);

    // Teleport release snaps cleanly to 0.
    walker.state.reset();
    walker.step(DT, Mat4::IDENTITY, lower_step);
    assert_eq!(walker.state.blend_weight(0), 1.);
    walker.step(DT, Mat4::from_translation(Vec3::X * 10.), lower_step);
    assert_eq!(walker.state.locked, 0);
    assert_eq!(walker.state.blend_weight(0), 0.);
    assert_eq!(walker.state.pelvis, 0.);
}

#[test]
fn non_uniform_and_mirrored_scale_align_sole_plane_to_slope() {
    // Case 1: 45-degree slope along Z under non-uniform and mirrored scales.
    let slope_45 = Vec3::new(0., 1., -1.).normalize();
    for scale in [Vec3::new(1.0, 0.5, 2.0), Vec3::new(-1.0, 0.5, 2.0)] {
        let mut walker = Walker::new(0.15);
        let model = Mat4::from_scale_rotation_translation(scale, Quat::IDENTITY, Vec3::X * 0.5);
        walker.step(DT, model, |p| {
            Some(GroundHit {
                position: p.with_y(p.z),
                normal: slope_45,
            })
        });
        assert_eq!(walker.state.locked, 2);
        for foot in [LEFT, RIGHT] {
            let x_world = model
                .transform_vector3(walker.global[foot].x_axis.truncate())
                .normalize();
            let y_world = model
                .transform_vector3(walker.global[foot].y_axis.truncate())
                .normalize();
            let z_world = model
                .transform_vector3(walker.global[foot].z_axis.truncate())
                .normalize();
            assert!(x_world.dot(slope_45).abs() < 1e-4, "scale={scale:?}");
            assert!(z_world.dot(slope_45).abs() < 1e-4, "scale={scale:?}");
            assert!(y_world.dot(slope_45) > 0.2, "scale={scale:?}");
            let sole = walker.sole(foot, model);
            assert!((sole.y - sole.z).abs() < 1e-4, "scale={scale:?}");
        }
    }

    // Case 2: rotated non-uniform and mirrored scales on a compound XZ slope.
    let slope_xz = Vec3::new(0.15, 1.0, -0.2).normalize();
    let rotation = Quat::from_rotation_y(0.4);
    for scale in [Vec3::new(2.0, 0.5, 1.0), Vec3::new(-2.0, 0.5, 1.0)] {
        let mut walker = Walker::new(0.15);
        let model = Mat4::from_scale_rotation_translation(scale, rotation, Vec3::ZERO);
        walker.step(DT, model, |p| {
            Some(GroundHit {
                position: p.with_y(-0.15 * p.x + 0.2 * p.z),
                normal: slope_xz,
            })
        });
        assert_eq!(walker.state.locked, 2);
        for foot in [LEFT, RIGHT] {
            let x_world = model
                .transform_vector3(walker.global[foot].x_axis.truncate())
                .normalize();
            let y_world = model
                .transform_vector3(walker.global[foot].y_axis.truncate())
                .normalize();
            let z_world = model
                .transform_vector3(walker.global[foot].z_axis.truncate())
                .normalize();
            assert!(x_world.dot(slope_xz).abs() < 1e-4, "scale={scale:?}");
            assert!(z_world.dot(slope_xz).abs() < 1e-4, "scale={scale:?}");
            assert!(y_world.dot(slope_xz) > 0.2, "scale={scale:?}");
            let sole = walker.sole(foot, model);
            let plane_y = -0.15 * sole.x + 0.2 * sole.z;
            assert!((sole.y - plane_y).abs() < 1e-4, "scale={scale:?}");
        }
    }
}
