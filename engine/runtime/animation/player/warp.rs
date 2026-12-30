use super::{Motion, Player};
use crate::foundation::{Result, ensure};
use glam::Vec3;

impl Player {
    /// Play a forward, non-looping single clip with at least two motion keys.
    /// At `end` the requested XZ displacement and yaw (continuous radians)
    /// are relative to the action's starting frame. Both times are playback
    /// seconds. Pass zero Y to preserve authored height. Collision remains
    /// authoritative and can prevent the character from reaching the target.
    /// Jumping, interrupting or losing root ownership ends this adaptation.
    pub fn play_warped(&mut self, name: &str, target: Motion, start: f32, end: f32) -> Result<u64> {
        self.timeline
            .play_with_target(&self.bindings.program, name, Some((target, start, end)))
    }

    pub(super) fn root_motion(&mut self) -> Result<Motion> {
        let warped = self.timeline.warped_span(&self.bindings.program);
        // Replace only the matching winner. A coarse step can also include
        // a different action or a bone-driven base stride after the handoff.
        let mut motion = Motion::default();
        for i in 0..self.timeline.motion_spans().len() {
            let span = self.timeline.motion_spans()[i];
            let part = match warped {
                Some((index, delta)) if i == index => delta,
                _ => self.extract_motion(span)?,
            };
            motion = motion.compose(part);
        }
        ensure(
            Vec3::from(motion.translation).is_finite() && motion.yaw.is_finite(),
            "non-finite root motion",
        )?;
        Ok(motion)
    }
}

#[cfg(test)]
mod tests {
    use crate::animation::{
        CharacterController, GraphSource, Motion, MovementBounds, Player, Program, motion_delta,
        tests::{assets, source},
    };
    use crate::{ecs::Entity, foundation::Transform};
    use glam::Vec3;
    use serde_json::json;
    use std::sync::Arc;

    const GOAL: Motion = Motion {
        translation: [1., 0., 2.],
        yaw: 1.125,
    };

    fn graph() -> GraphSource {
        let mut graph = source();
        // Half a playback second, cropped from a longer clip. The authored
        // track starts away from the origin and includes a vertical arc.
        let clip = &mut graph.clips[1];
        clip.start = 0.125;
        clip.end = 0.875;
        clip.speed = 1.5;
        clip.events[0].time = 0.375;
        clip.motion = serde_json::from_value(json!([
            {"time":0,"translation":[3,1,0],"yaw":0.25},
            {"time":0.375,"translation":[3.5,1.5,0.75],"yaw":0.5},
            {"time":0.75,"translation":[4,1,2],"yaw":0.875}
        ]))
        .unwrap();
        graph.actions[0].sections = serde_json::from_value(json!([
            {"name":"middle","time":0.375}
        ]))
        .unwrap();
        graph
    }

    fn straight() -> GraphSource {
        let mut graph = graph();
        graph.clips[1].motion = serde_json::from_value(json!([
            {"time":0,"translation":[0,0,0]},
            {"time":0.75,"translation":[0,0,1]}
        ]))
        .unwrap();
        graph
    }

    fn player(graph: GraphSource) -> Player {
        Player::from_store(Arc::new(Program::compile(graph).unwrap()), &assets()).unwrap()
    }

    fn near(actual: Motion, expected: Motion) {
        assert!(
            Vec3::from(actual.translation).distance(expected.translation.into()) < 1e-5
                && (actual.yaw - expected.yaw).abs() < 1e-5,
            "{actual:?} != {expected:?}"
        );
    }

    #[test]
    fn window_uses_playback_seconds_and_preserves_height_and_unmodified_steps() {
        let mut p = player(graph());
        let token = p.play_warped("fire", GOAL, 0.125, 0.375).unwrap();
        near(p.advance(0.).unwrap(), Motion::default());
        let before = p.advance(0.125).unwrap();
        near(
            before,
            motion_delta(&p.program().source.clips[1], 0., 0.1875),
        );
        let at_end = before.compose(p.advance(0.25).unwrap());
        near(
            at_end,
            Motion {
                translation: [1., 0.25, 2.],
                ..GOAL
            },
        );
        let after = p.advance(0.125).unwrap();
        near(
            after,
            motion_delta(&p.program().source.clips[1], 0.5625, 0.75),
        );
        assert!(!p.cancel(token));
    }

    #[test]
    fn coarse_and_split_steps_match_through_the_terminal_span_and_base_handoff() {
        for end in [0.375, 0.5] {
            let mut coarse = player(graph());
            let mut split = player(graph());
            for p in [&mut coarse, &mut split] {
                p.play_warped("fire", GOAL, 0.125, end).unwrap();
            }
            let all = coarse.advance(0.625).unwrap();
            let mut pieces = Motion::default();
            for dt in [0.0625, 0.1875, 0.0625, 0.125, 0.0625, 0.125] {
                pieces = pieces.compose(split.advance(dt).unwrap());
            }
            near(all, pieces);
            let clip = &coarse.program().source.clips[1];
            let stop = f64::from(end) * f64::from(clip.speed);
            let mut expected = GOAL;
            expected.translation[1] = motion_delta(clip, 0., stop).translation[1];
            near(
                all,
                expected
                    .compose(motion_delta(clip, stop, 0.75))
                    .compose(Motion {
                        translation: [0.125, 0., 0.],
                        yaw: 0.,
                    }),
            );
        }
    }

    #[test]
    fn socket_probe_replays_the_warp_without_advancing_live_state() {
        let mut p = player(straight());
        let target = Motion {
            translation: [1., 0., 1.75],
            yaw: 0.,
        };
        let token = p.play_warped("fire", target, 0.125, 0.375).unwrap();
        let origin = p.event_origin().unwrap();
        p.advance(0.5).unwrap();
        let event = p.events.iter().find(|e| e.token == token).unwrap();
        let offset = event.offset;
        assert_eq!(offset, 0.25);
        let snapshot = p.snapshot();
        for _ in 0..2 {
            let (mut probe, delta) = p.event_probe(&origin, offset).unwrap();
            probe.solve().unwrap();
            near(
                delta,
                Motion {
                    translation: [0.5, 0., 1.],
                    yaw: 0.,
                },
            );
            assert!((probe.socket("muzzle").unwrap().w_axis.x - 3.5).abs() < 1e-5);
        }
        assert_eq!(p.snapshot(), snapshot);
        assert!(!p.cancel(token));
    }

    #[test]
    fn rejected_requests_leave_the_live_token_window_and_events_untouched() {
        let mut s = graph();
        for name in [
            "loop",
            "reverse",
            "paused",
            "missing_keys",
            "one_key",
            "chain",
        ] {
            let mut clip = s.clips[1].clone();
            let mut action = s.actions[0].clone();
            action.name = name.into();
            action.clip = name.into();
            clip.name = name.into();
            match name {
                "loop" => clip.looping = true,
                "reverse" => clip.speed = -1.,
                "paused" => clip.speed = 0.,
                "missing_keys" => clip.motion.clear(),
                "one_key" => clip.motion.truncate(1),
                "chain" => {
                    action.segments =
                        serde_json::from_value(json!([{"name":"finish","clip":"fire"}])).unwrap()
                }
                _ => unreachable!(),
            }
            s.clips.push(clip);
            s.actions.push(action);
        }
        let mut p = player(s);
        let live = p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        let first = p.advance(0.125).unwrap();
        for name in [
            "unknown",
            "loop",
            "reverse",
            "paused",
            "missing_keys",
            "one_key",
            "chain",
        ] {
            assert!(p.play_warped(name, GOAL, 0., 0.25).is_err(), "{name}");
        }
        for (a, b) in [
            (-0.1, 0.1),
            (0.3, 0.3),
            (0.3, 0.2),
            (0., 0.51),
            (f32::NAN, 0.5),
            (0., f32::INFINITY),
        ] {
            assert!(p.play_warped("fire", GOAL, a, b).is_err());
        }
        for target in [
            Motion {
                yaw: f32::NAN,
                ..GOAL
            },
            Motion {
                translation: [0., 0., f32::INFINITY],
                ..GOAL
            },
            Motion {
                translation: [0., 1., 0.],
                ..GOAL
            },
        ] {
            assert!(p.play_warped("fire", target, 0., 0.5).is_err());
        }
        assert!(p.jump(live, "unknown").is_err());
        near(first.compose(p.advance(0.375).unwrap()), GOAL);
        assert_eq!(p.events.iter().filter(|e| e.token == live).count(), 1);
    }

    #[test]
    fn cancel_replace_and_seek_discard_only_the_previous_request() {
        let mut p = player(graph());
        let old = p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        p.advance(0.125).unwrap();
        let next = p.play("fire").unwrap();
        assert!(!p.cancel(old));
        let plain = p.advance(0.125).unwrap();
        near(
            plain,
            motion_delta(&p.program().source.clips[1], 0., 0.1875),
        );
        assert!(p.cancel(next));
        let token = p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        p.jump(token, "middle").unwrap();
        let jumped = p.advance(0.125).unwrap();
        near(
            jumped,
            motion_delta(&p.program().source.clips[1], 0.375, 0.5625),
        );
        let token = p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        assert!(p.cancel(token));
        near(
            p.advance(0.125).unwrap(),
            Motion {
                translation: [0.125, 0., 0.],
                yaw: 0.,
            },
        );
    }

    fn add_cover(s: &mut GraphSource) {
        s.slots
            .push(serde_json::from_value(json!({"name":"full"})).unwrap());
        let mut cover = s.actions[0].clone();
        cover.name = "cover".into();
        cover.slot = "full".into();
        s.actions.push(cover);
    }

    #[test]
    fn a_higher_slot_reusing_the_clip_never_inherits_the_losing_tokens_warp() {
        let mut s = graph();
        add_cover(&mut s);
        let mut p = player(s);
        p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        p.advance(0.125).unwrap();
        let other = p.play("cover").unwrap();
        let covered = p.advance(0.125).unwrap();
        near(
            covered,
            motion_delta(&p.program().source.clips[1], 0., 0.1875),
        );
        assert!(p.cancel(other));
        let resumed = p.advance(0.125).unwrap();
        near(
            resumed,
            motion_delta(&p.program().source.clips[1], 0.375, 0.5625),
        );
    }

    #[test]
    fn simultaneous_targets_follow_slot_priority_and_smoothstep_not_request_order() {
        let mut s = straight();
        add_cover(&mut s);
        let mut p = player(s);
        let top = p
            .play_warped(
                "cover",
                Motion {
                    translation: [1., 0., 2.],
                    yaw: 0.,
                },
                0.,
                0.5,
            )
            .unwrap();
        p.play_warped("fire", GOAL, 0., 0.5).unwrap();
        // At 1/4 of the interval, the authored path has covered 0.25 and
        // the endpoint correction has reached 3u² - 2u³ = 0.15625.
        near(
            p.advance(0.125).unwrap(),
            Motion {
                translation: [0.15625, 0., 0.40625],
                yaw: 0.,
            },
        );
        assert!(p.cancel(top));
        near(
            p.advance(0.375).unwrap(),
            Motion {
                translation: [0., 0., 0.75],
                yaw: 0.,
            },
        );
    }

    #[test]
    fn an_unrelated_pose_cut_can_split_and_rejoin_the_warped_stride() {
        let mut s = straight();
        add_cover(&mut s);
        let mut pose = s.clips[1].clone();
        pose.name = "pose".into();
        pose.motion.clear();
        pose.speed = 6.; // The higher layer ends exactly at the window end.
        s.clips.push(pose);
        s.actions[1].clip = "pose".into();
        let mut p = player(s);
        p.play("cover").unwrap();
        p.play_warped("fire", GOAL, 0., 0.125).unwrap();
        near(
            p.advance(0.5).unwrap(),
            GOAL.compose(Motion {
                translation: [0., 0., 0.75],
                yaw: 0.,
            }),
        );
    }

    #[test]
    fn obstacle_does_not_add_the_rejected_distance_to_later_motion() {
        let mut p = player(straight());
        let mut root = Transform::default();
        let wall = MovementBounds {
            max: Vec3::splat(0.1),
            ..Default::default()
        };
        let target = Motion {
            translation: [0., 0., 3.],
            yaw: 0.,
        };
        p.play_warped("fire", target, 0., 0.5).unwrap();
        wall.move_root(
            Entity::PLACEHOLDER,
            &mut root,
            p.advance(0.25).unwrap(),
            0.25,
        );
        assert!((root.translation[2] - 0.1).abs() < 1e-5);
        MovementBounds::default().move_root(
            Entity::PLACEHOLDER,
            &mut root,
            p.advance(0.25).unwrap(),
            0.25,
        );
        assert!((root.translation[2] - 1.6).abs() < 1e-5);
    }
}
