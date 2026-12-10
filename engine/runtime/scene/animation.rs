use super::{AssetStore, Children, LocalTransform, Name, TransformAnimator};
use crate::ecs::{Ecs, Entity};
use crate::fileloader::cooked::TrackProperty;
use glam::{EulerRot, Quat, Vec3};

/// Advances active `TransformAnimator` components and applies sampled TRS tracks to matching
/// target entities (either the animator entity itself or named descendants).
pub fn step_animations(ecs: &mut Ecs, store: &AssetStore, dt: f32) {
    let animators: Vec<(Entity, TransformAnimator)> = ecs
        .query::<TransformAnimator>()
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
            if let Some(slot) = ecs.get_mut::<TransformAnimator>(root) {
                *slot = anim;
            }
        }
        let t = anim.time;
        for track in &clip.tracks {
            let target = find_target_entity(ecs, root, &track.target_node).unwrap_or(root);
            let Some(local) = ecs.get_mut::<LocalTransform>(target) else {
                continue;
            };
            match track.property {
                TrackProperty::Translation => {
                    let v = sample_vec3(&track.times, &track.values, t);
                    local.0.translation = v.to_array();
                }
                TrackProperty::RotationEuler => {
                    let v = sample_vec3(&track.times, &track.values, t);
                    local.0.rotation = v.to_array();
                }
                TrackProperty::RotationQuat => {
                    let q = sample_quat(&track.times, &track.values, t);
                    let (rz, ry, rx) = q.to_euler(EulerRot::ZYX);
                    local.0.rotation = [rx, ry, rz];
                }
                TrackProperty::Scale => {
                    let v = sample_vec3(&track.times, &track.values, t);
                    local.0.scale = v.to_array();
                }
            }
        }
    }
}

fn find_target_entity(ecs: &Ecs, root: Entity, target_name: &str) -> Option<Entity> {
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
            stack.extend_from_slice(&children.0);
        }
    }
    None
}

fn find_keyframe_span(times: &[f32], t: f32) -> (usize, usize, f32) {
    if times.len() <= 1 || t <= times[0] {
        return (0, 0, 0.0);
    }
    let last = times.len() - 1;
    if t >= times[last] {
        return (last, last, 0.0);
    }
    let idx = times.partition_point(|&k| k <= t).saturating_sub(1);
    let next = (idx + 1).min(last);
    let span = (times[next] - times[idx]).max(1e-6);
    (idx, next, ((t - times[idx]) / span).clamp(0.0, 1.0))
}

fn sample_vec3(times: &[f32], values: &[[f32; 4]], t: f32) -> Vec3 {
    let (i0, i1, alpha) = find_keyframe_span(times, t);
    let a = Vec3::new(values[i0][0], values[i0][1], values[i0][2]);
    let b = Vec3::new(values[i1][0], values[i1][1], values[i1][2]);
    a.lerp(b, alpha)
}

fn sample_quat(times: &[f32], values: &[[f32; 4]], t: f32) -> Quat {
    let (i0, i1, alpha) = find_keyframe_span(times, t);
    let a = Quat::from_xyzw(values[i0][0], values[i0][1], values[i0][2], values[i0][3]).normalize();
    let b = Quat::from_xyzw(values[i1][0], values[i1][1], values[i1][2], values[i1][3]).normalize();
    a.slerp(b, alpha)
}
