use super::{Motion, Player, RootMotionBlend, Travel};
use crate::animation::timeline::Window;
use crate::foundation::{Error, Result, ensure};
use glam::Vec3;
use smallvec::SmallVec;

impl Player {
    #[allow(clippy::too_many_arguments)]
    fn build_warp_window(
        &mut self,
        clip_index: usize,
        segment: usize,
        looping: bool,
        rate: f32,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<Window> {
        let clip = &self.bindings.program.source.clips[clip_index];
        if clip.motion.len() >= 2 {
            return Window::new_for_segment(clip, segment, looping, rate, target, start, end);
        }
        if self.bindings.tracks[clip_index].root.is_some() {
            let end_src = Window::source_end_time(clip, rate, end)?;
            let m0 = self.sample_bone_motion(clip_index, 0., true)?;
            let m_end = self.sample_bone_motion(clip_index, end_src as f32, true)?;
            let authored_end = m0.inverse().compose(m_end);
            let clip = &self.bindings.program.source.clips[clip_index];
            return Window::new_segment_with_authored(
                clip,
                segment,
                looping,
                rate,
                authored_end,
                target,
                start,
                end,
            );
        }
        Err(Error(
            "warping requires explicit motion keys or a motion_bone clip".into(),
        ))
    }

    /// Play a forward, non-looping action with a 3D XYZ+Yaw warp window on segment 0.
    /// Supports both explicit `clip.motion` tracks and `motion_bone` clips as well as
    /// multi-segment actions. At `end` (playback seconds), the requested XYZ displacement
    /// and yaw (continuous radians) are relative to the segment's starting frame.
    /// Collision remains authoritative and can prevent reaching the target.
    pub fn play_warped(&mut self, name: &str, target: Motion, start: f32, end: f32) -> Result<u64> {
        self.play_warped_windows(name, &[(target, start, end)])
    }

    /// Play an action with multiple sorted, non-overlapping 3D XYZ+Yaw warp windows on segment 0.
    pub fn play_warped_windows(
        &mut self,
        name: &str,
        windows: &[(Motion, f32, f32)],
    ) -> Result<u64> {
        ensure(!windows.is_empty(), "at least one warp window is required")?;
        let (clip_index, looping) =
            super::Timeline::action_start_info(&self.bindings.program, name)?;
        let mut built = Vec::with_capacity(windows.len());
        for &(target, start, end) in windows {
            built.push(self.build_warp_window(clip_index, 0, looping, 1., target, start, end)?);
        }
        self.timeline
            .play_with_windows(&self.bindings.program, name, 1., built)
    }

    /// Add a sorted, non-overlapping 3D warp window on the active segment of `token`.
    pub fn add_warp_window(
        &mut self,
        token: u64,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<()> {
        let Some((clip_index, segment, looping, rate)) = self.active_token_info(token) else {
            return Err(Error(format!("inactive animation token {token}")));
        };
        if self.bindings.program.source.clips[clip_index].motion.len() >= 2 {
            return self.timeline.add_warp_window_on_segment(
                &self.bindings.program,
                token,
                segment,
                target,
                start,
                end,
            );
        }
        let end_src =
            Window::source_end_time(&self.bindings.program.source.clips[clip_index], rate, end)?;
        let m0 = self.sample_bone_motion(clip_index, 0., true)?;
        let m_end = self.sample_bone_motion(clip_index, end_src as f32, true)?;
        let authored_end = m0.inverse().compose(m_end);
        let _ = looping;
        self.timeline.add_warp_window_with_authored(
            &self.bindings.program,
            token,
            segment,
            authored_end,
            target,
            start,
            end,
        )
    }

    /// Add a sorted, non-overlapping 3D warp window for `segment_index` of `token`.
    pub fn add_warp_window_on_segment(
        &mut self,
        token: u64,
        segment_index: usize,
        target: Motion,
        start: f32,
        end: f32,
    ) -> Result<()> {
        let Some((clip_index, rate)) = self.token_segment_info(token, segment_index)? else {
            return Err(Error(format!("inactive animation token {token}")));
        };
        if self.bindings.program.source.clips[clip_index].motion.len() >= 2 {
            return self.timeline.add_warp_window_on_segment(
                &self.bindings.program,
                token,
                segment_index,
                target,
                start,
                end,
            );
        }
        let end_src =
            Window::source_end_time(&self.bindings.program.source.clips[clip_index], rate, end)?;
        let m0 = self.sample_bone_motion(clip_index, 0., true)?;
        let m_end = self.sample_bone_motion(clip_index, end_src as f32, true)?;
        let authored_end = m0.inverse().compose(m_end);
        self.timeline.add_warp_window_with_authored(
            &self.bindings.program,
            token,
            segment_index,
            authored_end,
            target,
            start,
            end,
        )
    }

    /// Dynamically retarget the active or next warp window of `token` in 3D XYZ+Yaw
    /// without resetting playback or snapping backwards.
    pub fn update_warp_target(&mut self, token: u64, target: Motion) -> Result<()> {
        self.timeline.update_warp_target(token, target)
    }

    pub(super) fn root_motion(&mut self) -> Result<Motion> {
        let weighted_mode =
            self.bindings.program.source.root_motion_blend == RootMotionBlend::Weighted;
        if weighted_mode && !self.timeline.has_warped_spans() {
            type WeightedGroup = SmallVec<[(Travel, f32); 4]>;
            let group_spans: SmallVec<[WeightedGroup; 2]> = self
                .timeline
                .weighted_motion_groups()
                .map(|g| g.iter().copied().collect())
                .collect();
            let mut motion = Motion::default();
            for group in group_spans {
                let mut contribs: SmallVec<[(Motion, f32); 4]> =
                    SmallVec::with_capacity(group.len());
                for (span, weight) in group {
                    let part = self.extract_motion(span)?;
                    contribs.push((part, weight));
                }
                motion = motion.compose(Motion::blend_weighted(&contribs));
            }
            ensure(
                Vec3::from(motion.translation).is_finite() && motion.yaw.is_finite(),
                "non-finite root motion",
            )?;
            return Ok(motion);
        }

        // Replace only the matching warped spans. A coarse step can also include
        // a different action or a bone-driven base stride after the handoff.
        let mut motion = Motion::default();
        let span_count = self.timeline.motion_spans().len();
        for i in 0..span_count {
            let span = self.timeline.motion_spans()[i];
            let part = if self.timeline.has_warped_span(i) {
                let has_explicit = !self.bindings.program.source.clips[span.clip]
                    .motion
                    .is_empty();
                if has_explicit {
                    self.timeline
                        .eval_warped_span(&self.bindings.program, i)
                        .unwrap()
                } else {
                    let bindings = &self.bindings;
                    let def = &bindings.program.source.clips[span.clip];
                    let track = &bindings.tracks[span.clip];
                    let (bone, _) = track
                        .root
                        .ok_or_else(|| Error("warped span missing motion_bone binding".into()))?;
                    let scratch = &mut self.scratch;
                    let scratch_global = &mut self.scratch_global;
                    self.timeline
                        .try_eval_warped_span_with(i, |t| {
                            let Some(data) = &track.data else {
                                return Ok(Motion::default());
                            };
                            bindings.skeleton.sample(
                                data,
                                &track.targets,
                                def.start + t,
                                scratch,
                            )?;
                            bindings.skeleton.fk(scratch, scratch_global)?;
                            Ok(Motion::spatial(scratch_global[bone]))
                        })?
                        .unwrap()
                }
            } else {
                self.extract_motion(span)?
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
        CharacterController, GraphSource, Motion, MovementBounds, Player, Program, RootMotionBlend,
        motion_delta,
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
    fn window_uses_playback_seconds_and_warps_full_3d_translation_and_unmodified_steps() {
        let mut p = player(graph());
        let goal_3d = Motion {
            translation: [1., 1.75, 2.],
            yaw: 1.125,
        };
        let token = p.play_warped("fire", goal_3d, 0.125, 0.375).unwrap();
        near(p.advance(0.).unwrap(), Motion::default());
        let before = p.advance(0.125).unwrap();
        near(
            before,
            motion_delta(&p.program().source.clips[1], 0., 0.1875),
        );
        let at_end = before.compose(p.advance(0.25).unwrap());
        near(at_end, goal_3d);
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
            near(
                all,
                GOAL.compose(motion_delta(clip, stop, 0.75))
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
        for name in ["loop", "reverse", "paused", "missing_keys", "one_key"] {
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
        ] {
            assert!(p.play_warped("fire", target, 0., 0.5).is_err());
        }
        assert!(p.jump(live, "unknown").is_err());
        near(first.compose(p.advance(0.375).unwrap()), GOAL);
        assert_eq!(p.events.iter().filter(|e| e.token == live).count(), 1);
    }

    #[test]
    fn dynamic_retarget_and_motion_bone_and_multi_segment_3d_warping_converge() {
        // 1. Dynamic target update mid-window in 3D XYZ+Yaw.
        let mut p = player(straight());
        let initial = Motion {
            translation: [1., 1., 2.],
            yaw: 0.5,
        };
        let moved = Motion {
            translation: [2., 2.5, 3.],
            yaw: 1.0,
        };
        let tok = p.play_warped("fire", initial, 0., 0.5).unwrap();
        let a = p.advance(0.25).unwrap();
        p.update_warp_target(tok, moved).unwrap();
        let b = p.advance(0.25).unwrap();
        near(a.compose(b), moved);

        // 2. motion_bone clip (no explicit clip.motion keys) warped in 3D.
        let mut s = source();
        s.clips[1].motion_bone = Some("hip".into());
        let mut p = player(s);
        let bone_goal = Motion {
            translation: [2., 1.25, -1.],
            yaw: 0.75,
        };
        p.play_warped("fire", bone_goal, 0.2, 0.8).unwrap();
        let total = p.advance(0.2).unwrap().compose(p.advance(0.6).unwrap());
        near(total, bone_goal);

        // 3. Multi-segment action with per-segment warp windows.
        let mut s = straight();
        s.actions[0].segments =
            serde_json::from_value(json!([{"name":"finish","clip":"fire"}])).unwrap();
        let mut p = player(s);
        let seg0_goal = Motion {
            translation: [0., 1., 2.],
            yaw: 0.,
        };
        let seg1_goal = Motion {
            translation: [1., 0.5, 1.],
            yaw: 0.5,
        };
        let tok = p.play_warped("fire", seg0_goal, 0., 0.5).unwrap();
        p.add_warp_window_on_segment(tok, 1, seg1_goal, 0., 0.5)
            .unwrap();
        let d0 = p.advance(0.5).unwrap();
        near(d0, seg0_goal);
        let d1 = p.advance(0.5).unwrap();
        near(d1, seg1_goal);
    }

    #[test]
    fn weighted_root_motion_blends_override_slot_smoothly_during_fade_in() {
        let mut s = straight();
        s.root_motion_blend = RootMotionBlend::Weighted;
        s.actions[0].fade_in = 0.5;
        let mut p = player(s);
        p.play("fire").unwrap();
        let delta = p.advance(0.25).unwrap();
        // Base clip ("move") moves +X (0.25), fire clip moves +Z (0.5 at speed 1.5 -> 0.5*1 = 0.5 over 0.25s).
        // With fade_in = 0.5, at t = 0.25 slot weight = 0.5 -> blended X > 0 and Z > 0.
        assert!(delta.translation[0] > 0.05 && delta.translation[2] > 0.1);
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
