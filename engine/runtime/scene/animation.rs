use super::streaming::demand::Activity;
use super::{AssetStore, Children, LocalTransform, Name, TransformAnimator};
use crate::application::SimulationTime;
use crate::ecs::{Commands, Entity, Or, Query, Res, With, system::Local};
use crate::fileloader::cooked::TrackProperty;
use glam::{EulerRot, Quat};

/// Only the binding system touches AssetStore. Preserve the last playable clip during a swap.
#[derive(crate::ecs::Component, Clone)]
pub(crate) struct BoundClip(
    pub crate::fileloader::uid::AssetUid,
    u64,
    std::sync::Arc<crate::fileloader::cooked::AnimationClipAsset>,
);

type ClipQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static TransformAnimator>,
        Option<&'static BoundClip>,
    ),
    Or<(With<TransformAnimator>, With<BoundClip>)>,
>;

pub(crate) fn bind_clips(
    animators: ClipQuery,
    activity: Activity,
    store: Res<AssetStore>,
    mut commands: Commands,
) {
    for (entity, animator, bound) in &animators {
        let Some(a) =
            animator.filter(|a| a.playing && !a.clip.uid.is_nil() && activity.active(entity))
        else {
            if bound.is_some() {
                commands.entity(entity).remove::<BoundClip>();
            }
            continue;
        };
        if let Some((version, data)) = store.get_animation(a.clip)
            && bound.is_none_or(|b| (b.0, b.1) != (a.clip.uid, version))
        {
            commands
                .entity(entity)
                .insert(BoundClip(a.clip.uid, version, data));
        }
    }
}

/// Sampling never queries the asset store or resolves an unbound handle.
pub(crate) fn step_animations(
    time: Res<SimulationTime>,
    mut animators: Query<
        (Entity, &mut TransformAnimator, &BoundClip),
        crate::ecs::Without<crate::animation::CharacterAnimator>,
    >,
    hierarchy: Query<(Option<&Name>, Option<&Children>)>,
    mut transforms: Query<&mut LocalTransform>,
    mut stack: Local<Vec<Entity>>,
) {
    let dt = time.0;
    for (root, mut anim, bound) in &mut animators {
        if !anim.playing {
            continue;
        }
        let clip = &bound.2;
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
        }
        let t = anim.time;
        for track in &clip.tracks {
            let target = find_target_entity(&hierarchy, &mut stack, root, &track.target_node)
                .unwrap_or(root);
            let Ok(mut local) = transforms.get_mut(target) else {
                continue;
            };
            let mut next = *local;
            match track.property {
                TrackProperty::Translation => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    next.0.translation = v.to_array();
                }
                TrackProperty::RotationEuler => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    next.0.rotation = v.to_array();
                }
                TrackProperty::RotationQuat => {
                    let q = Quat::from_array(track.sample(t));
                    let (rz, ry, rx) = q.to_euler(EulerRot::ZYX);
                    next.0.rotation = [rx, ry, rz];
                }
                TrackProperty::Scale => {
                    let v = glam::Vec4::from_array(track.sample(t)).truncate();
                    next.0.scale = v.to_array();
                }
            }
            if *local != next {
                *local = next;
            }
        }
    }
}

fn find_target_entity(
    hierarchy: &Query<(Option<&Name>, Option<&Children>)>,
    stack: &mut Vec<Entity>,
    root: Entity,
    target_name: &str,
) -> Option<Entity> {
    if target_name.is_empty() {
        return Some(root);
    }
    let last = target_name.rsplit('/').next().unwrap_or(target_name);
    stack.clear();
    stack.push(root);
    while let Some(e) = stack.pop() {
        let Ok((name, children)) = hierarchy.get(e) else {
            continue;
        };
        if name.is_some_and(|n| {
            n.0.eq_ignore_ascii_case(last) || e == root && n.0.eq_ignore_ascii_case(target_name)
        }) {
            return Some(e);
        }
        if let Some(children) = children {
            stack.extend(children.iter().copied());
        }
    }
    None
}
