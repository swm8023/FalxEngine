//! Bind authored IK once, before a player can observe an incomplete constraint set.
use super::{Aim, IkConstraint, IkTargets, Limb, Skeleton};
use crate::foundation::{Error, Result, collections::HashSet};
use glam::Vec3;

fn bind_constraint<'a>(
    skeleton: &Skeleton,
    index: usize,
    constraint: &'a IkConstraint,
    names: &mut HashSet<&'a str>,
    targets: &mut IkTargets,
) -> Result<()> {
    let (name, weight) = match constraint {
        IkConstraint::Aim { name, weight, .. } | IkConstraint::Limb { name, weight, .. } => {
            (name.trim(), *weight)
        }
    };
    if name.is_empty() || !names.insert(name) {
        return Err(Error(format!(
            "IK constraint {index}: empty or duplicate name {name:?}"
        )));
    }
    if !(0.0..=1.0).contains(&weight) {
        return Err(Error(format!("IK {name:?}: expected a weight in [0, 1]")));
    }
    let resolve = |bone: &str| {
        skeleton
            .resolve(bone)
            .map_err(|err| Error(format!("IK {name:?}: {err}")))
    };
    let vector = |field: &str, v: [f32; 3]| {
        let v = Vec3::from(v);
        if !v.is_finite() {
            return Err(Error(format!("IK {name:?}: non-finite {field}")));
        }
        Ok(v)
    };
    let direction = |field, v| {
        let value = vector(field, v)?;
        if value.try_normalize().is_none() {
            return Err(Error(format!("IK {name:?}: invalid {field} direction")));
        }
        Ok(value)
    };
    match constraint {
        IkConstraint::Aim {
            bone,
            axis,
            direction: goal,
            ..
        } => {
            targets.aim.push(Aim {
                bone: resolve(bone)?,
                axis: direction("axis", *axis)?,
                direction: direction("aim", *goal)?,
                weight,
            });
        }
        IkConstraint::Limb {
            root,
            mid,
            tip,
            target,
            pole,
            normal,
            soft_limit,
            max_stretch,
            ..
        } => {
            if !(0.0..=0.5).contains(soft_limit) {
                return Err(Error(format!(
                    "IK {name:?}: expected soft_limit in [0, 0.5]"
                )));
            }
            if !(1.0..=2.0).contains(max_stretch) {
                return Err(Error(format!(
                    "IK {name:?}: expected max_stretch in [1, 2]"
                )));
            }
            let limb = Limb {
                root: resolve(root)?,
                mid: resolve(mid)?,
                tip: resolve(tip)?,
                target: vector("target", *target)?,
                pole: vector("pole", *pole)?,
                normal: normal.map(|n| direction("normal", n)).transpose()?,
                weight,
                soft_limit: *soft_limit,
                max_stretch: *max_stretch,
            };
            if !skeleton.valid_limb_chain(&limb) {
                return Err(Error(format!(
                    "IK {name:?}: expected an ancestor chain {root} -> {mid} -> {tip}"
                )));
            }
            targets.limbs.push(limb);
        }
    }
    Ok(())
}

pub(crate) fn bind_ik(skeleton: &Skeleton, source: &[IkConstraint]) -> Result<IkTargets> {
    let mut names = HashSet::with_capacity(source.len());
    let mut targets = IkTargets::default();
    for (index, constraint) in source.iter().enumerate() {
        bind_constraint(skeleton, index, constraint, &mut names, &mut targets)?;
    }
    Ok(targets)
}

pub fn bind_ik_subset(
    skeleton: &Skeleton,
    source: &[IkConstraint],
    indices: &[usize],
) -> Result<IkTargets> {
    let mut names = HashSet::with_capacity(indices.len());
    let mut targets = IkTargets::default();
    for &index in indices {
        let constraint = source
            .get(index)
            .ok_or_else(|| Error(format!("IK constraint index {index} out of range")))?;
        bind_constraint(skeleton, index, constraint, &mut names, &mut targets)?;
    }
    Ok(targets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rig::{Node, Rig};
    use glam::{Mat4, Quat};
    use serde_json::json;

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
                node("body", None, Vec3::ZERO),
                node("arm", Some(0), Vec3::Y),
                node("helper", Some(1), Vec3::ZERO),
                node("elbow", Some(2), Vec3::X),
                node("hand", Some(3), Vec3::X),
                node("hand", Some(0), -Vec3::X),
            ],
            roots: vec![0],
            ..Rig::default()
        })
        .unwrap()
    }

    fn constraints() -> [IkConstraint; 2] {
        serde_json::from_value(json!([
            {"kind":"limb", "name":"grip", "root":"arm", "mid":"elbow",
             "tip":"body/arm/helper/elbow/hand", "target":[1,2,0], "pole":[0,1,1],
             "normal":[0,1,0]},
            {"kind":"aim", "name":"look", "bone":"body", "axis":[1,0,0], "direction":[0,0,1]}
        ]))
        .unwrap()
    }

    #[test]
    fn named_constraints_bind_and_solve_aim_before_grip() {
        let skel = skeleton();
        let empty = bind_ik(&skel, &[]).unwrap();
        assert!(empty.aim.is_empty() && empty.limbs.is_empty());
        let ik = bind_ik(&skel, &constraints()).unwrap();
        assert_eq!(ik.aim[0].bone, 0);
        let limb = ik.limbs[0];
        assert_eq!((limb.root, limb.mid, limb.tip), (1, 3, 4));
        let mut local = skel.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        skel.fk(&local, &mut global).unwrap();
        skel.solve_ik(&mut local, &mut global, &ik).unwrap();
        assert!(global[0].x_axis.truncate().abs_diff_eq(Vec3::Z, 1e-5));
        assert!(global[4].w_axis.truncate().abs_diff_eq(limb.target, 1e-5));
        assert!(global[4].y_axis.truncate().abs_diff_eq(Vec3::Y, 1e-5));
    }

    #[test]
    fn invalid_or_ambiguous_chain_and_nonfinite_limb_inputs_fail_at_bind() {
        let skel = skeleton();
        for case in 0..10 {
            let mut source = constraints();
            let IkConstraint::Limb {
                root,
                mid,
                tip,
                target,
                pole,
                normal,
                weight,
                ..
            } = &mut source[0]
            else {
                unreachable!()
            };
            match case {
                0 => *root = "missing".into(),
                1 => *mid = root.clone(),
                2 => *tip = "hand".into(),
                3 => *tip = "body/hand".into(),
                4 => target[0] = f32::INFINITY,
                5 => pole[1] = f32::NAN,
                6 => *normal = Some([0.; 3]),
                7 => *normal = Some([f32::NAN, 1., 0.]),
                8 => *weight = -0.1,
                _ => *weight = f32::INFINITY,
            }
            let err = bind_ik(&skel, &source).unwrap_err();
            assert!(err.0.contains("grip"), "case {case}: {err}");
        }
    }

    #[test]
    fn names_are_unique_across_kinds_and_aim_needs_a_valid_axis_and_direction() {
        let skel = skeleton();
        for case in 0..8 {
            let mut source = constraints();
            let IkConstraint::Aim {
                name,
                axis,
                direction,
                weight,
                ..
            } = &mut source[1]
            else {
                unreachable!()
            };
            match case {
                0 => *name = "grip".into(),
                1 => *name = "  ".into(),
                2 => *axis = [0.; 3],
                3 => axis[0] = f32::INFINITY,
                4 => *direction = [0.; 3],
                5 => direction[2] = f32::NAN,
                6 => *weight = 1.1,
                _ => *weight = f32::NAN,
            }
            assert!(bind_ik(&skel, &source).is_err(), "case {case}");
        }
    }

    #[test]
    fn soft_limit_max_stretch_and_subset_binding_are_validated() {
        let skel = skeleton();
        let mut source = constraints();
        if let IkConstraint::Limb {
            soft_limit,
            max_stretch,
            ..
        } = &mut source[0]
        {
            *soft_limit = 0.2;
            *max_stretch = 1.25;
        }
        let all = bind_ik(&skel, &source).unwrap();
        assert_eq!(all.limbs[0].soft_limit, 0.2);
        assert_eq!(all.limbs[0].max_stretch, 1.25);

        let only_aim = bind_ik_subset(&skel, &source, &[1]).unwrap();
        assert_eq!(only_aim.aim.len(), 1);
        assert!(only_aim.limbs.is_empty());

        let only_limb = bind_ik_subset(&skel, &source, &[0]).unwrap();
        assert!(only_limb.aim.is_empty());
        assert_eq!(only_limb.limbs.len(), 1);
        assert_eq!(only_limb.limbs[0].soft_limit, 0.2);
        assert_eq!(only_limb.limbs[0].max_stretch, 1.25);

        assert!(bind_ik_subset(&skel, &source, &[2]).is_err());
        assert!(bind_ik_subset(&skel, &source, &[0, 0]).is_err());

        for (soft, stretch) in [
            (-0.01, 1.0),
            (0.51, 1.0),
            (f32::NAN, 1.0),
            (0.0, 0.99),
            (0.0, 2.01),
            (0.0, f32::INFINITY),
        ] {
            let mut bad = source.clone();
            if let IkConstraint::Limb {
                soft_limit,
                max_stretch,
                ..
            } = &mut bad[0]
            {
                *soft_limit = soft;
                *max_stretch = stretch;
            }
            assert!(bind_ik(&skel, &bad).is_err(), "({soft}, {stretch})");
        }
    }
}
