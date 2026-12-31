use super::streaming::{Activity, StreamingActivity};
use super::{AssetStore, CellMembership, Children, Name, Pose, TransformAnimator, hierarchy};
use crate::application::SimulationTime;
use crate::ecs::{
    Commands, DetectChanges, Entity, Or, Query, Res, Tick, With, entity::EntityHashSet,
    system::Local,
};
use crate::fileloader::{
    cooked::{AnimationClipAsset, TrackProperty},
    uid::AssetUid,
};
use glam::{EulerRot, Quat};
use std::sync::Arc;

/// Only the binding system touches AssetStore. Preserve the last playable clip during a swap.
#[derive(crate::ecs::Component, Clone)]
pub(crate) struct BoundClip {
    clip: Option<(AssetUid, u64, Arc<AnimationClipAsset>)>,
    sampled: Option<Tick>,
}

impl BoundClip {
    pub(crate) fn uid(&self) -> Option<AssetUid> {
        self.clip.as_ref().map(|c| c.0)
    }
}

type ClipQuery<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        Option<&'static TransformAnimator>,
        Option<&'static mut BoundClip>,
        Option<&'static CellMembership>,
        Option<&'static StreamingActivity>,
    ),
    Or<(With<TransformAnimator>, With<BoundClip>)>,
>;

// The first deactivation of an initially active file can add its Level gate.
// Wait for that decision even when the row has no other conditions yet.
fn streamed(cell: Option<&CellMembership>, activity: Option<&StreamingActivity>) -> bool {
    activity.is_some() || cell.is_some_and(|cell| !cell.0.is_persistent())
}

pub(crate) fn bind_clips<const STREAMED: bool>(
    mut animators: ClipQuery,
    store: Res<AssetStore>,
    mut commands: Commands,
) {
    for (entity, animator, bound, cell, activity) in &mut animators {
        if streamed(cell, activity) != STREAMED {
            continue;
        }
        let Some(a) = animator.filter(|a| a.playing && !a.clip.uid.is_nil()) else {
            if bound.is_some() {
                commands.entity(entity).remove::<BoundClip>();
            }
            continue;
        };
        if activity.is_some_and(|a| !a.is_active()) {
            // Drop the strong asset reference while keeping the slot for reactivation.
            if let Some(mut bound) = bound
                && bound.clip.is_some()
            {
                bound.clip = None;
            }
            continue;
        }
        if let Some((version, data)) = store.get_animation(a.clip) {
            if let Some(mut bound) = bound {
                if bound
                    .clip
                    .as_ref()
                    .is_none_or(|c| (c.0, c.1) != (a.clip.uid, version))
                {
                    bound.clip = Some((a.clip.uid, version, data));
                }
            } else {
                commands.entity(entity).insert(BoundClip {
                    clip: Some((a.clip.uid, version, data)),
                    sampled: None,
                });
            }
        }
    }
}

#[derive(crate::ecs::system::SystemParam)]
pub(crate) struct Playback<'w, 's> {
    time: Res<'w, SimulationTime>,
    animators: Query<
        'w,
        's,
        (
            Entity,
            &'static mut TransformAnimator,
            &'static mut BoundClip,
            Option<&'static CellMembership>,
            Option<&'static StreamingActivity>,
        ),
        crate::ecs::Without<crate::animation::CharacterAnimator>,
    >,
    hierarchy: Query<'w, 's, (Option<&'static Name>, Option<&'static Children>)>,
    transforms: Query<'w, 's, &'static mut Pose>,
    activity: Activity<'w, 's>,
    stack: Local<'s, Vec<Entity>>,
}

pub(crate) fn step_animations(playback: Playback) {
    sample(playback, None);
}

/// File decisions and new rows are final. Propagate only poses changed by
/// these samples before LOD and rendering, without another whole Pose query.
pub(crate) fn step_streamed(playback: Playback, mut commands: Commands) {
    let mut dirty = EntityHashSet::default();
    sample(playback, Some(&mut dirty));
    if !dirty.is_empty() {
        commands.queue(move |ecs: &mut crate::ecs::EcsWorld| {
            'roots: for &entity in &dirty {
                let parent = hierarchy::parent(ecs, entity);
                let mut cursor = parent;
                while let Some(p) = cursor {
                    if dirty.contains(&p) {
                        continue 'roots;
                    }
                    cursor = hierarchy::parent(ecs, p);
                }
                hierarchy::propagate_branch(ecs, entity, parent);
            }
        });
    }
}

/// Sampling never queries the asset store or resolves an unbound handle.
fn sample(playback: Playback, mut late: Option<&mut EntityHashSet>) {
    let Playback {
        time,
        mut animators,
        hierarchy,
        mut transforms,
        activity,
        mut stack,
    } = playback;
    let dt = time.0;
    // Scene extensions can add the first gate between the two phases. Both
    // phases see the same SimulationTime insertion, even for a zero-dt frame.
    let frame = time.last_changed();
    for (root, mut anim, mut bound, cell, gate) in &mut animators {
        if !anim.playing
            || streamed(cell, gate) != late.is_some()
            || bound.sampled == Some(frame)
            || bound.clip.is_none()
        {
            continue;
        }
        bound.sampled = Some(frame);
        let clip = &bound.clip.as_ref().unwrap().2;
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
        for track_idx in 0..clip.track_count() {
            let Some((target_node, _, property, _)) = clip.track_meta(track_idx) else {
                continue;
            };
            let target =
                find_target_entity(&hierarchy, &mut stack, root, target_node).unwrap_or(root);
            if target != root && !activity.active(target) {
                continue;
            }
            let Ok(mut local) = transforms.get_mut(target) else {
                continue;
            };
            let mut next = *local;
            let sample = clip.sample_track(track_idx, t);
            match property {
                TrackProperty::Translation => {
                    let v = glam::Vec4::from_array(sample).truncate();
                    next.translation = v.to_array();
                }
                TrackProperty::RotationEuler => {
                    let v = glam::Vec4::from_array(sample).truncate();
                    next.rotation = v.to_array();
                }
                TrackProperty::RotationQuat => {
                    let q = Quat::from_array(sample);
                    let (rz, ry, rx) = q.to_euler(EulerRot::ZYX);
                    next.rotation = [rx, ry, rz];
                }
                TrackProperty::Scale => {
                    let v = glam::Vec4::from_array(sample).truncate();
                    next.scale = v.to_array();
                }
                TrackProperty::MorphWeight => continue,
            }
            if *local != next {
                *local = next;
                if let Some(dirty) = late.as_mut() {
                    dirty.insert(target);
                }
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
