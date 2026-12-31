use super::{
    Event, IkTargets, Machine, Motion, Program, Sample, Skeleton, Timeline, Travel, Value, blend,
    motion::{integrate, motion_delta},
};
use crate::{
    fileloader::cooked::AnimationClipAsset,
    foundation::{Error, Result, ensure},
    rig::{Local, Rig},
    scene::AssetStore,
};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;
use std::sync::Arc;

mod gait;
mod grounding;
mod inertia;
mod locomotion;
mod pipeline;
mod warp;
pub use locomotion::MotionQuality;

pub(super) struct EventOrigin {
    machine: Machine,
    timeline: Timeline,
    history: locomotion::History,
}

impl EventOrigin {
    pub(super) fn capture(&mut self, player: &Player) {
        self.machine.clone_from(&player.machine);
        self.timeline.clone_from(&player.timeline);
        self.history.clone_from(&player.history);
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear_shared();
    }
}

/// Immutable and shared by actors bound to the same set of asset revisions.
pub(crate) struct Bindings {
    pub program: Arc<Program>,
    skeleton: Skeleton,
    tracks: Vec<BoundClip>,
    masks: Vec<Option<Vec<f32>>>,
    pipeline: pipeline::Pipeline,
    sockets: Vec<(usize, Mat4)>,
    ik: IkTargets,
    has_socket_events: bool,
    base_has_socket_events: bool,
    slot_has_socket_events: Vec<bool>,
}

struct BoundClip {
    data: Arc<AnimationClipAsset>,
    targets: Vec<usize>,
    root: Option<(usize, Motion)>,
}

impl Bindings {
    fn bind(program: Arc<Program>, rig: &Rig, clips: Vec<Arc<AnimationClipAsset>>) -> Result<Self> {
        let skeleton = Skeleton::new(rig)?;
        let source = &program.source;
        ensure(
            source.clips.len() == clips.len(),
            "wrong number of animation clips",
        )?;
        let mut tracks = Vec::with_capacity(clips.len());
        let mut local = skeleton.rest.clone();
        let mut global = vec![Mat4::IDENTITY; local.len()];
        for (def, data) in source.clips.iter().zip(clips) {
            if def.end > data.duration + 1e-4 {
                return Err(Error(format!(
                    "{} exceeds source duration {}",
                    def.name, data.duration
                )));
            }
            let targets = skeleton.bind(&data)?;
            let root = if let Some(name) = &def.motion_bone {
                let i = skeleton.resolve(name)?;
                skeleton.sample(&data, &targets, def.start, &mut local)?;
                skeleton.fk(&local, &mut global)?;
                Some((i, Motion::planar(global[i])))
            } else {
                None
            };
            tracks.push(BoundClip {
                data,
                targets,
                root,
            });
        }
        let masks = source
            .slots
            .iter()
            .map(|slot| {
                slot.mask
                    .as_ref()
                    .map(|name| {
                        let m = source
                            .masks
                            .iter()
                            .find(|m| m.name == *name)
                            .ok_or_else(|| Error(format!("unknown mask {name}")))?;
                        skeleton.mask(m)
                    })
                    .transpose()
            })
            .collect::<Result<_>>()?;
        let sockets = source
            .sockets
            .iter()
            .map(|s| {
                let q = Quat::from_array(s.rotation);
                ensure(
                    q.is_finite() && q.length_squared() > 1e-10,
                    "invalid socket rotation",
                )?;
                Ok((
                    skeleton.resolve(&s.bone)?,
                    Mat4::from_rotation_translation(q.normalize(), s.translation.into()),
                ))
            })
            .collect::<Result<_>>()?;
        let ik = super::constraints::bind_ik(&skeleton, &source.ik)?;
        let clip_has_socket: Vec<bool> = source
            .clips
            .iter()
            .map(|c| c.events.iter().any(|e| e.socket.is_some()))
            .collect();
        let has_socket_events = clip_has_socket.iter().any(|&v| v);
        let name_has_socket = |name: &str| {
            source
                .clips
                .iter()
                .position(|c| c.name == name)
                .is_some_and(|i| clip_has_socket[i])
        };
        let pose_has_socket = |pose: &super::SourcePose| match pose {
            super::SourcePose::Reference { .. } => false,
            super::SourcePose::Clip { clip } => name_has_socket(clip),
            super::SourcePose::Blend1d { samples, .. }
            | super::SourcePose::Blend2d { samples, .. } => {
                samples.iter().any(|s| name_has_socket(&s.clip))
            }
            super::SourcePose::Select { off, on, .. } => {
                name_has_socket(off) || name_has_socket(on)
            }
        };
        let base_has_socket_events = has_socket_events
            && source
                .states
                .iter()
                .chain(&source.poses)
                .any(|state| pose_has_socket(&state.pose));
        let mut slot_has_socket_events = vec![false; source.slots.len()];
        if has_socket_events {
            for action in &source.actions {
                let has = name_has_socket(&action.clip)
                    || action.segments.iter().any(|seg| name_has_socket(&seg.clip));
                if has
                    && let Some(slot_index) =
                        source.slots.iter().position(|s| s.name == action.slot)
                {
                    slot_has_socket_events[slot_index] = true;
                }
            }
        }
        Ok(Self {
            pipeline: pipeline::Pipeline::bind(&program, &skeleton)?,
            ik,
            has_socket_events,
            base_has_socket_events,
            slot_has_socket_events,
            program,
            skeleton,
            tracks,
            masks,
            sockets,
        })
    }

    /// All pose sources remove extracted movement in the same parent space.
    fn sample(
        &self,
        clip: usize,
        time: f32,
        local: &mut [Local],
        global: &mut [Mat4],
    ) -> Result<()> {
        let track = &self.tracks[clip];
        self.skeleton
            .sample(&track.data, &track.targets, time, local)?;
        if let Some((i, origin)) = track.root {
            self.skeleton.fk(local, global)?;
            let pose = global[i];
            let delta = origin.compose(Motion::planar(pose).inverse());
            let fix = Mat4::from_rotation_translation(
                Quat::from_rotation_y(delta.yaw),
                delta.translation.into(),
            );
            let parent = self.skeleton.rig.nodes[i]
                .parent
                .map_or(Mat4::IDENTITY, |p| global[p]);
            ensure(parent.determinant().abs() > 1e-10, "singular motion parent")?;
            let (_, rotation, translation) =
                (parent.inverse() * fix * pose).to_scale_rotation_translation();
            local[i].rotation = rotation.normalize();
            local[i].translation = translation;
        }
        Ok(())
    }

    pub(crate) fn from_store(program: Arc<Program>, store: &AssetStore) -> Result<Self> {
        let uid = program.source.skeleton;
        let (_, mesh) = store
            .get_mesh_by_uid(uid)
            .ok_or_else(|| Error(format!("waiting for skeleton {uid}")))?;
        let binding = mesh
            .binding
            .as_ref()
            .ok_or_else(|| Error(format!("missing rig on mesh {uid}")))?;
        let clips = program
            .source
            .clips
            .iter()
            .map(|c| {
                store
                    .get_animation_by_uid(c.asset)
                    .map(|(_, asset)| asset)
                    .ok_or_else(|| Error(format!("waiting for clip {} ({})", c.name, c.asset)))
            })
            .collect::<Result<_>>()?;
        Self::bind(program, &binding.rig, clips)
    }
}

/// Instance-local clocks and reusable pose storage. Advancing gameplay never depends on visibility.
pub struct Player {
    pub(crate) bindings: Arc<Bindings>,
    machine: Machine,
    timeline: Timeline,
    samples: Vec<Sample>,
    local: Vec<Local>,
    global: Vec<Mat4>,
    scratch: Vec<Local>,
    scratch_global: Vec<Mat4>,
    pipeline: pipeline::Instance,
    history: locomotion::History,
    tracks_sampled: usize,
    had_active_socket_slot: bool,
    reset_generation: u64,
    pub ik: IkTargets,
    foot_targets: IkTargets,
    pub events: Vec<Event>,
    pub(super) motion: Motion,
}

impl Player {
    pub fn new(
        program: Arc<Program>,
        rig: &Rig,
        clips: Vec<Arc<AnimationClipAsset>>,
    ) -> Result<Self> {
        Self::bound(Arc::new(Bindings::bind(program, rig, clips)?))
    }

    pub fn from_store(program: Arc<Program>, store: &AssetStore) -> Result<Self> {
        Self::bound(Arc::new(Bindings::from_store(program, store)?))
    }

    pub(crate) fn bound(bindings: Arc<Bindings>) -> Result<Self> {
        let p = &bindings.program;
        let rest = &bindings.skeleton.rest;
        let mut player = Self {
            machine: Machine::new(p),
            timeline: Timeline::new(p),
            samples: Vec::with_capacity(8 + p.source.slots.len()),
            local: rest.clone(),
            global: vec![Mat4::IDENTITY; rest.len()],
            scratch: rest.clone(),
            scratch_global: vec![Mat4::IDENTITY; rest.len()],
            pipeline: pipeline::Instance::new(&bindings.pipeline, rest),
            history: locomotion::History::default(),
            tracks_sampled: 0,
            had_active_socket_slot: false,
            reset_generation: 0,
            ik: bindings.ik.clone(),
            foot_targets: IkTargets::default(),
            events: Vec::new(),
            motion: Motion::default(),
            bindings,
        };
        player
            .bindings
            .skeleton
            .fk(&player.local, &mut player.global)?;
        Ok(player)
    }

    /// A graph swap on a live actor invalidates all old action handles.
    /// Do not reuse their numbers, even after every slot has stopped.
    pub(super) fn continue_tokens(&mut self, previous: &Self) {
        self.timeline.last_token = previous.timeline.last_token;
    }

    pub fn program(&self) -> &Program {
        &self.bindings.program
    }

    /// Restore the graph's authored targets before supplying frame-local IK.
    pub fn reset_ik(&mut self) {
        self.ik.aim.clone_from(&self.bindings.ik.aim);
        self.ik.limbs.clone_from(&self.bindings.ik.limbs);
    }
    pub fn skeleton(&self) -> &Skeleton {
        &self.bindings.skeleton
    }
    pub fn globals(&self) -> &[Mat4] {
        &self.global
    }
    pub fn locals(&self) -> &[Local] {
        &self.local
    }
    pub(super) fn sampled_tracks(&self) -> usize {
        self.tracks_sampled
    }
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }

    pub fn set(&mut self, name: &str, value: Value) -> Result<()> {
        self.machine.set(&self.bindings.program, name, value)
    }

    pub fn play(&mut self, name: &str) -> Result<u64> {
        self.timeline.play(&self.bindings.program, name)
    }

    pub fn cancel(&mut self, token: u64) -> bool {
        self.timeline.cancel(&self.bindings.program, token)
    }

    pub fn jump(&mut self, token: u64, section: &str) -> Result<()> {
        self.timeline.jump(&self.bindings.program, token, section)
    }

    fn any_active_socket_slot(&self) -> bool {
        self.bindings
            .slot_has_socket_events
            .iter()
            .enumerate()
            .any(|(slot, &has)| has && self.timeline.pose_identity(slot).is_some())
    }

    /// True if the upcoming `advance()` could possibly emit a socket-bearing notify.
    /// Avoids cloning `Machine`/`Timeline`/`History` on ticks where only non-socket
    /// base locomotion runs.
    pub(super) fn may_emit_socket_event(&self) -> bool {
        if !self.bindings.has_socket_events {
            return false;
        }
        self.bindings.base_has_socket_events
            || self.had_active_socket_slot
            || self.any_active_socket_slot()
    }

    /// Keep clocks and a shared handle to pre-step visual state. Only a socket
    /// event needs a second pose or a copy of the inertial and contact histories.
    pub(super) fn event_origin(&self) -> Option<EventOrigin> {
        self.may_emit_socket_event().then(|| EventOrigin {
            machine: self.machine.clone(),
            timeline: self.timeline.clone(),
            history: self.history.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn event_probe(&self, origin: &EventOrigin, time: f32) -> Result<(Self, Motion)> {
        let mut probe = Self::bound(self.bindings.clone())?;
        probe.machine.clone_from(&origin.machine);
        probe.timeline.clone_from(&origin.timeline);
        probe.history.clone_from(&origin.history);
        probe.ik.clone_from(&self.ik);
        let motion = probe.advance(time)?;
        Ok((probe, motion))
    }

    /// Reuse a scratch `Player` allocation across socket event probes.
    pub(super) fn reset_probe(
        &self,
        probe: &mut Option<Box<Self>>,
        origin: &EventOrigin,
        time: f32,
    ) -> Result<Motion> {
        let slot = match probe {
            Some(existing) if Arc::ptr_eq(&existing.bindings, &self.bindings) => existing,
            slot => slot.insert(Box::new(Self::bound(self.bindings.clone())?)),
        };
        slot.machine.clone_from(&origin.machine);
        slot.timeline.clone_from(&origin.timeline);
        slot.history.clone_from(&origin.history);
        slot.ik.clone_from(&self.ik);
        slot.advance(time)
    }

    pub(super) fn clear_shared_history(&mut self) {
        self.history.clear_shared();
    }

    /// Return local motion intent. Only the controller may write a scene transform.
    pub fn advance(&mut self, dt: f32) -> Result<Motion> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        self.events.clear();
        self.samples.clear();
        let p = &self.bindings.program;
        let base = self.machine.step(p, dt, &mut self.samples)?;
        self.timeline
            .step(p, dt, base, &mut self.samples, &mut self.events)?;
        self.motion = self.root_motion()?;
        self.history.elapsed += dt;
        if dt > 0. {
            self.had_active_socket_slot = self.any_active_socket_slot();
            self.track_inertial_changes(dt);
        }
        Ok(self.motion)
    }

    fn extract_motion(&mut self, travel: Travel) -> Result<Motion> {
        let def = &self.bindings.program.source.clips[travel.clip];
        let track = &self.bindings.tracks[travel.clip];
        if !def.motion.is_empty() || track.root.is_none() {
            return Ok(motion_delta(def, travel.from, travel.to));
        }
        let (bone, _) = track.root.unwrap();
        let skeleton = &self.bindings.skeleton;
        let mut error = None;
        let mut result = integrate(def, travel.from, travel.to, |t| {
            if let Err(e) = skeleton
                .sample(
                    &track.data,
                    &track.targets,
                    def.start + t,
                    &mut self.scratch,
                )
                .and_then(|()| skeleton.fk(&self.scratch, &mut self.scratch_global))
            {
                error = Some(e);
                return Motion::default();
            }
            Motion::planar(self.scratch_global[bone])
        });
        if let Some(e) = error {
            return Err(e);
        }
        // A bone's projected forward angle is wrapped to [-pi, pi].
        result.yaw = result.yaw.sin().atan2(result.yaw.cos());
        Ok(result)
    }

    /// A seek for asset inspection or a gameplay-controlled clip. Never emits events.
    pub fn sample_clip(&mut self, name: &str, phase: f32) -> Result<()> {
        ensure(phase.is_finite(), "invalid phase")?;
        let (clip, def) = self
            .bindings
            .program
            .source
            .clips
            .iter()
            .enumerate()
            .find(|(_, c)| c.name == name)
            .ok_or_else(|| Error(format!("unknown clip {name}")))?;
        let time = def.start + phase.clamp(0., 1.) * (def.end - def.start);
        self.events.clear();
        self.samples.clear();
        self.samples.push(Sample {
            clip,
            time,
            weight: 1.,
            slot: None,
        });
        self.motion = Motion::default();
        self.reset_pose_history();
        self.solve_linear()
    }

    /// Execute only the visual graph. All clocks, events and travel belong to advance().
    pub fn solve(&mut self) -> Result<()> {
        self.solve_on(Mat4::IDENTITY, &|_| None)
    }

    /// Evaluate with the character root and terrain query in the same parent space.
    pub fn solve_on(
        &mut self,
        model: Mat4,
        ground: &dyn Fn(Vec3) -> Option<super::GroundHit>,
    ) -> Result<()> {
        if self.bindings.program.pose_plan.is_some() {
            self.solve_pipeline(grounding::Surface::World { model, ground })
        } else {
            self.solve_linear()
        }
    }

    /// The editor has no movement controller to carry an in-place stride across
    /// the floor. Project these feet vertically. An authored root, even during
    /// a stationary part of its track, still uses normal world-space contacts.
    pub fn solve_preview_plane(&mut self, model: Mat4) -> Result<()> {
        let program = self.program();
        if self.has_ground_node()
            && self.machine.directional(program)
            && self.samples.iter().all(|sample| {
                let clip = &program.source.clips[sample.clip];
                clip.motion.is_empty() && clip.motion_bone.is_none()
            })
        {
            return self.solve_pipeline(grounding::Surface::InPlace);
        }
        self.solve_on(model, &|p| {
            Some(super::GroundHit {
                position: p.with_y(0.),
                normal: Vec3::Y,
            })
        })
    }

    /// A seek for a temporal graph must solve the intervening fixed ticks.
    pub fn requires_history(&self) -> bool {
        self.bindings.pipeline.temporal()
    }

    /// Use after a teleport, respawn, or explicit timeline discontinuity.
    pub fn reset_pose_history(&mut self) {
        self.history = locomotion::History::default();
        self.reset_generation = self.reset_generation.wrapping_add(1);
    }

    pub(super) fn reset_generation(&self) -> u64 {
        self.reset_generation
    }

    fn solve_linear(&mut self) -> Result<()> {
        self.pipeline.solved = false;
        self.tracks_sampled = 0;
        self.local.copy_from_slice(&self.bindings.skeleton.rest);
        self.blend_samples(|_| true)?;
        self.solve_ik()
    }

    fn blend_samples(&mut self, include: impl Fn(Option<usize>) -> bool) -> Result<f32> {
        let b = &self.bindings;
        let skel = &b.skeleton;
        let mut total = 0.;
        for sample in &self.samples {
            if sample.weight <= 0. || !include(sample.slot) {
                continue;
            }
            b.sample(
                sample.clip,
                sample.time,
                &mut self.scratch,
                &mut self.scratch_global,
            )?;
            self.tracks_sampled += b.tracks[sample.clip].targets.len();
            total += sample.weight;
            let (alpha, mask, additive) = match sample.slot {
                Some(slot) => (
                    sample.weight,
                    b.masks[slot].as_deref(),
                    b.program.source.slots[slot].additive,
                ),
                None => (sample.weight / total, None, false),
            };
            blend(
                &mut self.local,
                &self.scratch,
                &skel.rest,
                alpha,
                mask,
                additive,
            );
        }
        Ok(total)
    }

    fn solve_ik(&mut self) -> Result<()> {
        let skeleton = &self.bindings.skeleton;
        skeleton.fk(&self.local, &mut self.global)?;
        skeleton.solve_ik(&mut self.local, &mut self.global, &self.ik)
    }

    pub(super) fn solve_foot(&mut self, limb: super::Limb) -> Result<()> {
        let mut targets = std::mem::take(&mut self.foot_targets);
        targets.limbs.clear();
        targets.limbs.push(limb);
        let result = self
            .bindings
            .skeleton
            .solve_ik(&mut self.local, &mut self.global, &targets);
        self.foot_targets = targets;
        result
    }

    pub fn socket(&self, name: &str) -> Option<Mat4> {
        self.socket_from(name, &self.global)
    }

    pub(super) fn socket_from(&self, name: &str, globals: &[Mat4]) -> Option<Mat4> {
        let i = self
            .program()
            .source
            .sockets
            .iter()
            .position(|s| s.name == name)?;
        let (bone, offset) = self.bindings.sockets[i];
        Some(*globals.get(bone)? * offset)
    }

    pub fn palette(&self, skin: usize) -> Result<Vec<Mat4>> {
        let skin = self
            .skeleton()
            .rig
            .skins
            .get(skin)
            .ok_or_else(|| Error("invalid skin index".into()))?;
        Ok(skin
            .joints
            .iter()
            .zip(&skin.inverse)
            .map(|(&j, m)| self.global[j] * Mat4::from_cols_array(m))
            .collect())
    }

    /// Blended float curves, with slot weights applied over the base.
    pub fn curve(&self, name: &str) -> Option<f32> {
        let mut value = 0.;
        let mut found = false;
        let source = &self.program().source;
        for sample in &self.samples {
            if !sample.weight.is_finite() || sample.weight <= 0. {
                continue;
            }
            let override_slot = sample.slot.is_some_and(|slot| !source.slots[slot].additive);
            let clip = &source.clips[sample.clip];
            let Some(keys) = clip
                .curves
                .iter()
                .find(|c| c.name == name && !c.keys.is_empty())
                .map(|c| &c.keys)
            else {
                if override_slot && found {
                    value *= (1. - sample.weight).clamp(0., 1.);
                }
                continue;
            };
            let t = sample.time - clip.start;
            let i = keys.partition_point(|k| k[0] <= t).saturating_sub(1);
            let a = keys[i];
            let b = keys[(i + 1).min(keys.len() - 1)];
            let u = if b[0] > a[0] {
                ((t - a[0]) / (b[0] - a[0])).clamp(0., 1.)
            } else {
                0.
            };
            let y = a[1] + u * (b[1] - a[1]);
            if override_slot {
                value *= (1. - sample.weight).clamp(0., 1.);
            }
            value += sample.weight * y;
            found = true;
        }
        found.then_some(value)
    }

    pub fn snapshot(&self) -> serde_json::Value {
        let p = self.program();
        // Use the final FK basis, including inherited non-uniform scale and
        // any subsequent constraints applied to the same limb.
        let aim_errors: Vec<_> = self
            .ik
            .aim
            .iter()
            .map(|aim| {
                let axis = self
                    .global
                    .get(aim.bone)?
                    .transform_vector3(aim.axis)
                    .try_normalize()?;
                let target = aim.direction.try_normalize()?;
                Some(axis.dot(target).clamp(-1., 1.).acos().to_degrees())
            })
            .collect();
        let joints: Vec<_> = self.skeleton().rig.nodes.iter().zip(&self.global).map(|(node, transform)| {
            json!({ "name": node.name, "parent": node.parent, "position": transform.w_axis.truncate().to_array() })
        }).collect();
        let sockets = p
            .source
            .sockets
            .iter()
            .filter_map(|s| self.socket(&s.name).map(|m| (&s.name, m.to_cols_array())))
            .collect::<std::collections::BTreeMap<_, _>>();
        json!({
            "uid":p.source.uid, "graph":self.machine.snapshot(p), "actions":self.timeline.snapshot(p),
            "samples":self.samples, "events":self.events, "motion":self.motion, "sockets":sockets,
            "joints":joints, "pose_graph": self.pipeline_snapshot(), "quality": self.quality(),
            "ik": { "aim": self.ik.aim.len(), "limbs": self.ik.limbs.len(), "aim_errors": aim_errors },
        })
    }
}
