use super::{AssetStore, Children, LocalTransform, Name, TransformAnimator};
use crate::ecs::{EcsWorld, Entity};
use crate::fileloader::cooked::TrackProperty;
use glam::{EulerRot, Quat};

/// Advances active `TransformAnimator` components and applies sampled TRS tracks to matching
/// target entities (either the animator entity itself or named descendants).
pub fn step_animations(ecs: &mut EcsWorld, store: &AssetStore, dt: f32) {
    let animators: Vec<(Entity, TransformAnimator)> = ecs
        .query::<(Entity, &TransformAnimator)>()
        .iter(ecs)
        .map(|(e, a)| (e, *a))
        .collect();

    for (root, mut anim) in animators {
        if !anim.playing {
            continue;
        }
        let Some((_, clip)) = store.get_animation(anim.clip) else {
            continue;
        };
        if clip.duration > 0.0 && dt != 0.0 {
            anim.time += dt * anim.speed;
            if anim.looping {
                anim.time = anim.time.rem_euclid(clip.duration);
            } else if anim.time >= clip.duration {
                anim.time = clip.duration;
                anim.playing = false;
            } else if anim.time < 0.0 {
                anim.time = 0.0;
                anim.playing = false;
            }
            if let Some(mut slot) = ecs.get_mut::<TransformAnimator>(root) {
                *slot = anim;
            }
        }
        let t = anim.time;
        for track in &clip.tracks {
            let target = find_target_entity(ecs, root, &track.target_node).unwrap_or(root);
            let Some(mut local) = ecs.get_mut::<LocalTransform>(target) else {
                continue;
            };
            match track.property {
                TrackProperty::Translation => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    local.0.translation = v.to_array();
                }
                TrackProperty::RotationEuler => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    local.0.rotation = v.to_array();
                }
                TrackProperty::RotationQuat => {
                    let q = Quat::from_array(track.sample(t));
                    let (rz, ry, rx) = q.to_euler(EulerRot::ZYX);
                    local.0.rotation = [rx, ry, rz];
                }
                TrackProperty::Scale => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    local.0.scale = v.to_array();
                }
            }
        }
    }
}

fn find_target_entity(ecs: &EcsWorld, root: Entity, target_name: &str) -> Option<Entity> {
    if target_name.is_empty()
        || ecs
            .get::<Name>(root)
            .is_some_and(|n| n.0.eq_ignore_ascii_case(target_name))
    {
        return Some(root);
    }
    let last = target_name.rsplit('/').next().unwrap_or(target_name);
    let mut stack = vec![root];
    while let Some(e) = stack.pop() {
        if ecs
            .get::<Name>(e)
            .is_some_and(|n| n.0.eq_ignore_ascii_case(last))
        {
            return Some(e);
        }
        if let Some(children) = ecs.get::<Children>(e) {
            stack.extend(children.iter().copied());
        }
    }
    None
}
