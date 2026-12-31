//! Immutable imported model and instance-local animation sampling.
use crate::{
    fileloader::cooked::{AnimationClipAsset, TrackProperty, TransformTrack},
    foundation::{Error, Result, ensure},
};
use glam::{Mat4, Quat, Vec3, Vec4};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rig {
    pub nodes: Vec<Node>,
    pub skins: Vec<Skin>,
    pub roots: Vec<usize>,
    pub diagnostic: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub name: String,
    pub parent: Option<usize>,
    pub mesh: Option<usize>,
    pub skin: Option<usize>,
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Skin {
    pub joints: Vec<usize>,
    pub skeleton: Option<usize>,
    pub inverse: Vec<[f32; 16]>,
}
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Binding {
    pub rig: Rig,
    pub weights: Vec<Weights>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Weights {
    pub joints: [u32; 4],
    pub weights: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    #[default]
    Linear,
    Step,
    Cubic,
}

impl TransformTrack {
    pub fn sample(&self, t: f32) -> [f32; 4] {
        let i = self.times.partition_point(|x| *x <= t).saturating_sub(1);
        let j = (i + 1).min(self.times.len() - 1);
        let dt = self.times[j] - self.times[i];
        let u = if dt > 0. {
            ((t - self.times[i]) / dt).clamp(0., 1.)
        } else {
            0.
        };
        let v = |k: usize| Vec4::from_array(self.values[k]);
        let rotation = matches!(self.property, TrackProperty::RotationQuat);
        let result = match self.interpolation {
            Interpolation::Step => v(i),
            Interpolation::Linear if rotation => {
                return Quat::from_array(self.values[i])
                    .normalize()
                    .slerp(Quat::from_array(self.values[j]).normalize(), u)
                    .normalize()
                    .to_array();
            }
            Interpolation::Linear => v(i).lerp(v(j), u),
            Interpolation::Cubic => {
                let u2 = u * u;
                let u3 = u2 * u;
                v(3 * i + 1) * (2. * u3 - 3. * u2 + 1.)
                    + v(3 * i + 2) * ((u3 - 2. * u2 + u) * dt)
                    + v(3 * j + 1) * (3. * u2 - 2. * u3)
                    + v(3 * j) * ((u3 - u2) * dt)
            }
        };
        if rotation {
            result.normalize().to_array()
        } else {
            result.to_array()
        }
    }
}
#[derive(Clone, Copy, Debug)]
pub struct Local {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}
pub struct Pose {
    pub local: Vec<Local>,
    pub global: Vec<Mat4>,
}

impl Rig {
    /// Parent-before-child, including intermediary nodes which are not joints.
    pub fn order(&self) -> Result<Vec<usize>> {
        let len = self.nodes.len();
        let mut children = vec![Vec::new(); len];
        let mut order = Vec::new();
        for (i, node) in self.nodes.iter().enumerate() {
            if let Some(p) = node.parent {
                ensure(p < len, "invalid node parent")?;
                children[p].push(i);
            } else {
                order.push(i);
            }
            ensure(
                node.skin.is_none_or(|s| s < self.skins.len()),
                "invalid skin",
            )?;
        }
        let mut cursor = 0;
        while cursor < order.len() {
            order.extend_from_slice(&children[order[cursor]]);
            cursor += 1;
        }
        ensure(
            order.len() == len && self.roots.iter().all(|&i| i < len),
            "cyclic hierarchy or invalid scene",
        )?;
        for skin in &self.skins {
            ensure(
                !skin.joints.is_empty()
                    && skin.joints.len() == skin.inverse.len()
                    && skin.joints.iter().all(|&i| i < len)
                    && skin.skeleton.is_none_or(|i| i < len)
                    && skin.inverse.iter().flatten().all(|x| x.is_finite()),
                "invalid skin joints or inverse bind",
            )?;
        }
        Ok(order)
    }
    pub fn active(&self, i: usize) -> bool {
        let mut next = Some(i);
        while let Some(n) = next {
            if self.roots.contains(&n) {
                return true;
            }
            next = self.nodes[n].parent;
        }
        false
    }
    pub fn motion_root(&self) -> Option<usize> {
        let mut root = None;
        for (id, skin) in self.skins.iter().enumerate() {
            if !self
                .nodes
                .iter()
                .enumerate()
                .any(|(i, n)| n.skin == Some(id) && self.active(i))
            {
                continue;
            }
            let mut top = skin.joints.iter().copied().filter(|&i| {
                let mut p = self.nodes[i].parent;
                while let Some(j) = p {
                    if skin.joints.contains(&j) {
                        return false;
                    }
                    p = self.nodes[j].parent;
                }
                true
            });
            let first = top.next()?;
            let candidate = if top.next().is_none() {
                first
            } else {
                skin.skeleton?
            };
            if root.is_some_and(|r| r != candidate) {
                return None;
            }
            root = Some(candidate);
        }
        root
    }
    pub fn sample(&self, clip: Option<&AnimationClipAsset>, time: f32) -> Result<Pose> {
        let order = self.order()?;
        let mut local: Vec<_> = self
            .nodes
            .iter()
            .map(|n| Local {
                translation: n.translation.into(),
                rotation: Quat::from_array(n.rotation),
                scale: n.scale.into(),
            })
            .collect();
        if let Some(clip) = clip {
            for track_idx in 0..clip.track_count() {
                let (target_node, node_index, property, _) = clip
                    .track_meta(track_idx)
                    .ok_or_else(|| Error("invalid animation track index".into()))?;
                if property == TrackProperty::MorphWeight {
                    continue;
                }
                let target = node_index
                    .and_then(|i| local.get_mut(i as usize))
                    .ok_or_else(|| Error(format!("invalid animation target {target_node}")))?;
                let v = clip.sample_track(track_idx, time);
                match property {
                    TrackProperty::Translation => {
                        target.translation = Vec4::from_array(v).truncate()
                    }
                    TrackProperty::Scale => target.scale = Vec4::from_array(v).truncate(),
                    TrackProperty::RotationQuat => target.rotation = Quat::from_array(v),
                    TrackProperty::RotationEuler => {
                        return Err(Error("unexpected Euler track in rig".into()));
                    }
                    TrackProperty::MorphWeight => unreachable!(),
                }
            }
        }
        let mut global = vec![Mat4::IDENTITY; local.len()];
        for i in order {
            let t = local[i];
            let m = Mat4::from_scale_rotation_translation(t.scale, t.rotation, t.translation);
            global[i] = self.nodes[i].parent.map_or(m, |p| global[p] * m);
            ensure(global[i].is_finite(), "invalid pose")?;
        }
        Ok(Pose { local, global })
    }
}
impl Pose {
    pub fn palette(&self, skin: &Skin) -> Vec<Mat4> {
        skin.joints
            .iter()
            .zip(&skin.inverse)
            .map(|(&j, b)| self.global[j] * Mat4::from_cols_array(b))
            .collect()
    }
    pub fn horizontal(&self, root: usize, origin: Vec3) -> Vec3 {
        (self.global[root].w_axis.truncate() - origin) * Vec3::new(1., 0., 1.)
    }
}

#[test]
fn indexed_hierarchy_interpolation_and_independent_poses() {
    let mut node = Node {
        name: "same".into(),
        parent: None,
        mesh: None,
        skin: None,
        translation: [0.; 3],
        rotation: Quat::from_rotation_y(std::f32::consts::FRAC_PI_2).to_array(),
        scale: [1.; 3],
    };
    let mut nodes = vec![node.clone()];
    node.rotation = Quat::IDENTITY.to_array();
    node.parent = Some(0);
    nodes.push(node.clone());
    node.parent = Some(1);
    node.translation = [0., 1., 0.];
    nodes.push(node);
    let model = Rig {
        nodes,
        roots: vec![0],
        ..Default::default()
    };
    let mut track = TransformTrack {
        target_node: "same".into(),
        node_index: Some(1),
        property: TrackProperty::Translation,
        times: vec![0., 2.],
        values: vec![[0.; 4], [0., 0., 2., 0.]],
        interpolation: Interpolation::Step,
    };
    assert_eq!(track.sample(1.)[2], 0.);
    track.interpolation = Interpolation::Cubic;
    let z = [0.; 4];
    let k = [0., 0., 2., 0.];
    track.values = vec![z, z, k, z, k, z];
    assert_eq!(track.sample(1.)[2], 1.5);
    track.interpolation = Interpolation::Linear;
    track.values = vec![z, k];
    let mut clip = AnimationClipAsset {
        name: "walk".into(),
        duration: 2.,
        looping: false,
        tracks: vec![track],
        compressed: None,
    };
    let a = model.sample(Some(&clip), 1.).unwrap();
    let b = model.sample(Some(&clip), 2.).unwrap();
    assert!(
        a.global[2]
            .w_axis
            .truncate()
            .abs_diff_eq(Vec3::new(1., 1., 0.), 1e-5)
    );
    assert!(b.horizontal(1, Vec3::ZERO).abs_diff_eq(Vec3::X * 2., 1e-5));
    clip.tracks[0].node_index = Some(8);
    assert!(model.sample(Some(&clip), 1.).is_err());
}
