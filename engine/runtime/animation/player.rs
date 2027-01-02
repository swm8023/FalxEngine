use super::{
    BoneOverride, CurveEvalTable, CurveTarget, Event, FabrikChain, FkCache, IkConstraint,
    IkTargets, Machine, MorphState, MorphWeights, Motion, Program, RootMotionBlend, Sample,
    Skeleton, SpringBoneRig, SpringBoneState, Timeline, TransitionCurve, Travel, TwistRig, Value,
    blend, blend_lod, blend_mesh_space_additive,
    motion::{integrate, motion_delta},
};
use crate::{
    fileloader::{
        cooked::{AnimationClipAsset, MorphTargets, SampleCursor, TrackProperty},
        uid::AssetUid,
    },
    foundation::{Error, Result, ensure},
    rig::{Local, Rig},
    scene::AssetStore,
};
use glam::{Mat4, Quat, Vec3};
use serde_json::json;
use smallvec::SmallVec;
use std::collections::BTreeMap;
use std::sync::Arc;

mod gait;
mod grounding;
mod inertia;
mod locomotion;
mod pipeline;
mod warp;
pub use locomotion::MotionQuality;

const MAX_SUBGRAPH_DEPTH: usize = 16;

#[derive(Clone, Copy, Debug)]
enum IkSlot {
    Aim(usize),
    Limb(usize),
}

pub(super) struct EventOrigin {
    machine: Machine,
    extra_machines: Vec<Machine>,
    timeline: Timeline,
    history: locomotion::History,
    sub_graphs: Vec<EventOrigin>,
}

impl EventOrigin {
    pub(super) fn capture(&mut self, player: &Player) {
        self.machine.clone_from(&player.machine);
        if self.extra_machines.len() != player.extra_machines.len() {
            self.extra_machines = player.extra_machines.clone();
        } else {
            for (dst, src) in self.extra_machines.iter_mut().zip(&player.extra_machines) {
                dst.clone_from(src);
            }
        }
        self.timeline.clone_from(&player.timeline);
        self.history.clone_from(&player.history);
        if self.sub_graphs.len() != player.pipeline.sub_graphs.len() {
            self.sub_graphs = player
                .pipeline
                .sub_graphs
                .iter()
                .map(Self::from_player)
                .collect();
        } else {
            for (dst, src) in self.sub_graphs.iter_mut().zip(&player.pipeline.sub_graphs) {
                dst.capture(src);
            }
        }
    }

    fn from_player(player: &Player) -> Self {
        Self {
            machine: player.machine.clone(),
            extra_machines: player.extra_machines.clone(),
            timeline: player.timeline.clone(),
            history: player.history.clone(),
            sub_graphs: player
                .pipeline
                .sub_graphs
                .iter()
                .map(Self::from_player)
                .collect(),
        }
    }

    pub(super) fn clear_history(&mut self) {
        self.history.clear_shared();
        for sg in &mut self.sub_graphs {
            sg.clear_history();
        }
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
    ik_slots: Vec<IkSlot>,
    ik_names: BTreeMap<String, IkSlot>,
    has_socket_events: bool,
    base_has_socket_events: bool,
    slot_has_socket_events: Vec<bool>,
}

struct BoundClip {
    data: Option<Arc<AnimationClipAsset>>,
    targets: Vec<usize>,
    morph_tracks: Vec<(usize, String)>,
    root: Option<(usize, Motion)>,
}

impl Bindings {
    fn bind(program: Arc<Program>, rig: &Rig, clips: Vec<Arc<AnimationClipAsset>>) -> Result<Self> {
        let optional = clips.into_iter().map(Some).collect();
        Self::bind_with_subgraphs(program, rig, optional, &BTreeMap::new())
    }

    fn bind_with_subgraphs(
        program: Arc<Program>,
        rig: &Rig,
        clips: Vec<Option<Arc<AnimationClipAsset>>>,
        sub_graphs: &BTreeMap<AssetUid, Arc<Bindings>>,
    ) -> Result<Self> {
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
            if let Some(data) = data {
                if def.end > data.duration + 1e-4 {
                    return Err(Error(format!(
                        "{} exceeds source duration {}",
                        def.name, data.duration
                    )));
                }
                let targets = skeleton.bind(&data)?;
                let mut morph_tracks = Vec::new();
                for track_idx in 0..data.track_count() {
                    if let Some((target_name, _, TrackProperty::MorphWeight, _)) =
                        data.track_meta(track_idx)
                    {
                        morph_tracks.push((track_idx, target_name.to_owned()));
                    }
                }
                let root = if let Some(name) = &def.motion_bone {
                    let i = skeleton.resolve(name)?;
                    skeleton.sample(&data, &targets, def.start, &mut local)?;
                    skeleton.fk(&local, &mut global)?;
                    Some((i, Motion::planar(global[i])))
                } else {
                    None
                };
                tracks.push(BoundClip {
                    data: Some(data),
                    targets,
                    morph_tracks,
                    root,
                });
            } else {
                tracks.push(BoundClip {
                    data: None,
                    targets: Vec::new(),
                    morph_tracks: Vec::new(),
                    root: None,
                });
            }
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
        let mut ik_slots = Vec::with_capacity(source.ik.len());
        let mut ik_names = BTreeMap::new();
        let mut aim_idx = 0usize;
        let mut limb_idx = 0usize;
        for constraint in &source.ik {
            let (name, slot) = match constraint {
                IkConstraint::Aim { name, .. } => {
                    let s = IkSlot::Aim(aim_idx);
                    aim_idx += 1;
                    (name, s)
                }
                IkConstraint::Limb { name, .. } => {
                    let s = IkSlot::Limb(limb_idx);
                    limb_idx += 1;
                    (name, s)
                }
            };
            ik_slots.push(slot);
            ik_names.insert(name.clone(), slot);
        }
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
                .chain(source.machines.iter().flat_map(|m| m.states.iter()))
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
            pipeline: pipeline::Pipeline::bind(&program, &skeleton, sub_graphs)?,
            ik,
            ik_slots,
            ik_names,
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
    fn sample_with_cursor(
        &self,
        clip: usize,
        time: f32,
        max_bone_lod: u8,
        cursor: &mut SampleCursor,
        local: &mut [Local],
        global: &mut [Mat4],
    ) -> Result<usize> {
        let track = &self.tracks[clip];
        let Some(data) = &track.data else {
            local.copy_from_slice(&self.skeleton.rest);
            return Ok(0);
        };
        let sampled = self.skeleton.sample_cursor_lod(
            data,
            &track.targets,
            time,
            max_bone_lod,
            cursor,
            local,
        )?;
        if let Some((i, origin)) = track.root {
            self.skeleton.fk_lod(local, global, max_bone_lod)?;
            let pose = global[i];
            let delta = origin.compose(Motion::planar(pose).inverse());
            let fix = Mat4::from_rotation_translation(
                Quat::from_rotation_y(delta.yaw),
                delta.translation.into(),
            );
            let parent_idx = self.skeleton.parents[i];
            let parent = if parent_idx >= 0 {
                global[parent_idx as usize]
            } else {
                Mat4::IDENTITY
            };
            ensure(parent.determinant().abs() > 1e-10, "singular motion parent")?;
            let (_, rotation, translation) =
                (parent.inverse() * fix * pose).to_scale_rotation_translation();
            local[i].rotation = rotation.normalize();
            local[i].translation = translation;
        }
        Ok(sampled)
    }

    pub(super) fn sample_clip_morphs_into(
        &self,
        clip: usize,
        time: f32,
        cursor: &mut SampleCursor,
        out: &mut CurveEvalTable,
    ) {
        out.clear();
        let track = &self.tracks[clip];
        if track.morph_tracks.is_empty() {
            return;
        }
        let Some(data) = &track.data else {
            return;
        };
        cursor.ensure_len(data.track_count());
        for (track_idx, name) in &track.morph_tracks {
            let v = data.sample_track_with_cursor(*track_idx, time, cursor)[0];
            if v.is_finite() {
                out.set(name.clone(), v);
            }
        }
    }

    pub(crate) fn from_store(program: Arc<Program>, store: &AssetStore) -> Result<Self> {
        let mut stack = vec![program.source.uid];
        Self::from_store_inner(program, store, None, &mut stack)
    }

    fn from_store_inner(
        program: Arc<Program>,
        store: &AssetStore,
        fallback_rig: Option<&Rig>,
        stack: &mut Vec<AssetUid>,
    ) -> Result<Self> {
        ensure(
            stack.len() <= MAX_SUBGRAPH_DEPTH,
            "SubGraph nesting depth exceeds limit",
        )?;
        let uid = program.source.skeleton;
        let owned_mesh = if uid.is_nil() {
            None
        } else {
            let (_, mesh) = store
                .get_mesh_by_uid(uid)
                .ok_or_else(|| Error(format!("waiting for skeleton {uid}")))?;
            Some(mesh)
        };
        let rig: &Rig = if let Some(mesh) = &owned_mesh {
            &mesh
                .binding
                .as_ref()
                .ok_or_else(|| Error(format!("missing rig on mesh {uid}")))?
                .rig
        } else if let Some(fallback) = fallback_rig {
            fallback
        } else {
            return Err(Error(format!("waiting for skeleton {uid}")));
        };
        let clips = program
            .source
            .clips
            .iter()
            .map(|c| {
                if let Some((_, asset)) = store.get_animation_by_uid(c.asset) {
                    Ok(Some(asset))
                } else if c.streaming {
                    Ok(None)
                } else {
                    Err(Error(format!("waiting for clip {} ({})", c.name, c.asset)))
                }
            })
            .collect::<Result<_>>()?;
        let mut sub_graphs = BTreeMap::new();
        for sub_uid in program.sub_graph_uids() {
            if sub_graphs.contains_key(&sub_uid) {
                continue;
            }
            if stack.contains(&sub_uid) {
                return Err(Error(format!(
                    "cyclic SubGraph reference detected at {sub_uid}"
                )));
            }
            let (_, child_program) = store
                .get_animation_graph_by_uid(sub_uid)
                .ok_or_else(|| Error(format!("waiting for subgraph {sub_uid}")))?;
            stack.push(sub_uid);
            let child_binding = Self::from_store_inner(child_program, store, Some(rig), stack);
            stack.pop();
            sub_graphs.insert(sub_uid, Arc::new(child_binding?));
        }
        Self::bind_with_subgraphs(program, rig, clips, &sub_graphs)
    }
}

/// Instance-local clocks and reusable pose storage. Advancing gameplay never depends on visibility.
pub struct Player {
    pub(crate) bindings: Arc<Bindings>,
    machine: Machine,
    extra_machines: Vec<Machine>,
    timeline: Timeline,
    samples: Vec<Sample>,
    extra_machine_samples: Vec<Vec<Sample>>,
    local: Vec<Local>,
    global: Vec<Mat4>,
    scratch: Vec<Local>,
    scratch2: Vec<Local>,
    scratch_global: Vec<Mat4>,
    sample_cursors: Vec<SampleCursor>,
    fk_cache: FkCache,
    max_bone_lod: u8,
    pipeline: pipeline::Instance,
    history: locomotion::History,
    curves: CurveEvalTable,
    curve_scratch: CurveEvalTable,
    curves_solved: bool,
    morphs: MorphState,
    morph_clips: CurveEvalTable,
    morph_scratch: CurveEvalTable,
    morph_scratch2: CurveEvalTable,
    morph_revision: u64,
    bone_overrides: Vec<BoneOverride>,
    input_pose_override: Option<Vec<Local>>,
    input_curves_override: Option<CurveEvalTable>,
    input_morph_clips_override: Option<CurveEvalTable>,
    tracks_sampled: usize,
    had_active_socket_slot: bool,
    reset_generation: u64,
    pub ik: IkTargets,
    foot_targets: IkTargets,
    ik_scratch: IkTargets,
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
        let extra_count = p.extra_machines.len();
        let extra_machines = (0..extra_count)
            .map(|i| Machine::new_for(p, i + 1))
            .collect();
        let extra_machine_samples = (0..extra_count).map(|_| Vec::with_capacity(4)).collect();
        let mut history = locomotion::History::default();
        if bindings.pipeline.clip_clock_count > 0 {
            history
                .clip_clocks
                .resize(bindings.pipeline.clip_clock_count, 0.);
        }
        let pipeline = pipeline::Instance::new(&bindings.pipeline, rest)?;
        let mut player = Self {
            machine: Machine::new(p),
            extra_machines,
            timeline: Timeline::new(p),
            samples: Vec::with_capacity(8 + p.source.slots.len()),
            extra_machine_samples,
            local: rest.clone(),
            global: vec![Mat4::IDENTITY; rest.len()],
            scratch: rest.clone(),
            scratch2: rest.clone(),
            scratch_global: vec![Mat4::IDENTITY; rest.len()],
            sample_cursors: bindings
                .tracks
                .iter()
                .map(|t| SampleCursor::new(t.targets.len()))
                .collect(),
            fk_cache: FkCache::new(rest.len()),
            max_bone_lod: u8::MAX,
            pipeline,
            history,
            curves: CurveEvalTable::new(),
            curve_scratch: CurveEvalTable::new(),
            curves_solved: false,
            morphs: MorphState::default(),
            morph_clips: CurveEvalTable::new(),
            morph_scratch: CurveEvalTable::new(),
            morph_scratch2: CurveEvalTable::new(),
            morph_revision: 0,
            bone_overrides: Vec::new(),
            input_pose_override: None,
            input_curves_override: None,
            input_morph_clips_override: None,
            tracks_sampled: 0,
            had_active_socket_slot: false,
            reset_generation: 0,
            ik: bindings.ik.clone(),
            foot_targets: IkTargets::default(),
            ik_scratch: IkTargets::default(),
            events: Vec::new(),
            motion: Motion::default(),
            bindings,
        };
        player
            .bindings
            .skeleton
            .fk(&player.local, &mut player.global)?;
        player.fk_cache.mark_clean(u8::MAX);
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

    /// Sets a persistent gameplay morph target override (`overrides > AnimCurves > clips > defaults`).
    pub fn set_morph(&mut self, name: &str, weight: f32) {
        self.morphs.set_override(name, weight);
        self.morph_revision = self.morph_revision.wrapping_add(1);
    }

    /// Removes a single gameplay morph target override.
    pub fn clear_morph(&mut self, name: &str) -> bool {
        let removed = self.morphs.clear_override(name);
        if removed {
            self.morph_revision = self.morph_revision.wrapping_add(1);
        }
        removed
    }

    /// Removes all persistent gameplay morph target overrides.
    pub fn clear_morphs(&mut self) {
        self.morphs.clear_overrides();
        self.morph_revision = self.morph_revision.wrapping_add(1);
    }

    /// Returns the active synthesized morph weight for `name` (excluding mesh defaults).
    pub fn morph_weight(&self, name: &str) -> Option<f32> {
        self.morphs.get(name)
    }

    pub fn morph_state(&self) -> &MorphState {
        &self.morphs
    }

    /// Remaps synthesized morph weights onto `targets` by target name (LOD-safe).
    pub fn resolve_morphs(&self, targets: &MorphTargets) -> Option<MorphWeights> {
        self.morphs
            .resolve_for_mesh(&targets.names, &targets.default_weights)
    }

    pub(crate) fn apply_curve_morphs(&mut self, morphs: &BTreeMap<String, f32>) {
        if morphs.is_empty() {
            return;
        }
        self.morphs.apply_curve_morphs(morphs);
        self.morph_revision = self.morph_revision.wrapping_add(1);
    }

    pub(crate) fn morph_revision(&self) -> u64 {
        self.morph_revision
    }

    pub(super) fn finalize_morphs(&mut self) {
        self.morphs.clear_frame();
        for (name, value) in self.morph_clips.iter() {
            self.morphs.blend_clip_weight(name, value, 1.0, false);
        }
        let bindings = &self.bindings.program.source.curve_bindings;
        if !bindings.is_empty() {
            let mut curve_morphs = BTreeMap::new();
            for binding in bindings {
                let CurveTarget::Morph { name } = &binding.target else {
                    continue;
                };
                let Some(raw) = self.curves.get(&binding.curve) else {
                    continue;
                };
                let val = raw * binding.scale + binding.bias;
                if val.is_finite() {
                    curve_morphs.insert(name.clone(), val);
                }
            }
            if !curve_morphs.is_empty() {
                self.morphs.apply_curve_morphs(&curve_morphs);
            }
        }
        self.morph_revision = self.morph_revision.wrapping_add(1);
    }

    /// Restore the graph's authored targets before supplying frame-local IK.
    pub fn reset_ik(&mut self) {
        self.ik.aim.clone_from(&self.bindings.ik.aim);
        self.ik.limbs.clone_from(&self.bindings.ik.limbs);
    }

    /// Update the weight of a named authored IK constraint (`[0, 1]`).
    /// Returns `true` if the named constraint exists.
    pub fn set_ik_weight(&mut self, name: &str, weight: f32) -> bool {
        if !weight.is_finite() {
            return false;
        }
        let w = weight.clamp(0., 1.);
        let Some(&slot) = self.bindings.ik_names.get(name) else {
            return false;
        };
        match slot {
            IkSlot::Aim(i) => {
                if let Some(aim) = self.ik.aim.get_mut(i) {
                    aim.weight = w;
                    return true;
                }
            }
            IkSlot::Limb(i) => {
                if let Some(limb) = self.ik.limbs.get_mut(i) {
                    limb.weight = w;
                    return true;
                }
            }
        }
        false
    }

    /// Register or replace a gameplay procedural bone override evaluated on each solve.
    pub fn set_bone_override(&mut self, override_op: BoneOverride) -> Result<()> {
        ensure(
            override_op.bone < self.bindings.skeleton.rest.len(),
            "invalid bone override index",
        )?;
        ensure(
            (0.0..=1.0).contains(&override_op.weight)
                && override_op.translation.is_none_or(|t| t.is_finite())
                && override_op
                    .rotation
                    .is_none_or(|q| q.is_finite() && q.length_squared() > 1e-10)
                && override_op.scale.is_none_or(|s| s.is_finite()),
            "invalid bone override parameters",
        )?;
        if let Some(existing) = self
            .bone_overrides
            .iter_mut()
            .find(|op| op.bone == override_op.bone)
        {
            *existing = override_op;
        } else {
            self.bone_overrides.push(override_op);
        }
        Ok(())
    }

    pub fn clear_bone_override(&mut self, bone: usize) {
        self.bone_overrides.retain(|op| op.bone != bone);
    }

    pub fn clear_bone_overrides(&mut self) {
        self.bone_overrides.clear();
    }

    pub fn bone_overrides(&self) -> &[BoneOverride] {
        &self.bone_overrides
    }

    pub fn skeleton(&self) -> &Skeleton {
        &self.bindings.skeleton
    }
    pub fn set_max_bone_lod(&mut self, max_lod: u8) {
        self.max_bone_lod = max_lod;
        for sg in &mut self.pipeline.sub_graphs {
            sg.set_max_bone_lod(max_lod);
        }
    }
    pub fn max_bone_lod(&self) -> u8 {
        self.max_bone_lod
    }
    pub fn can_crowd_share(&self) -> bool {
        !self.machine.is_fading()
            && self.extra_machines.is_empty()
            && self.timeline.active_action_indices().is_empty()
            && self.bone_overrides.is_empty()
            && self.ik.aim.iter().all(|a| a.weight <= 0.)
            && self.ik.limbs.iter().all(|l| l.weight <= 0.)
            && self.bindings.pipeline.grounds.is_empty()
            && self.bindings.pipeline.springs.is_empty()
            && self.bindings.pipeline.fabriks.is_empty()
            && self.bindings.pipeline.sub_graphs.is_empty()
    }
    pub fn crowd_state_hash(&self) -> u64 {
        use std::hash::{BuildHasher, Hash, Hasher};
        let mut h = crate::foundation::hash::FixedHasher.build_hasher();
        self.machine.current_state_index().hash(&mut h);
        self.machine.leader_clip().hash(&mut h);
        for v in self.machine.values() {
            match *v {
                Value::Float(f) => ((f * 10.0).round() as i32).hash(&mut h),
                Value::Bool(b) => b.hash(&mut h),
                Value::Int(i) => i.hash(&mut h),
                Value::Trigger(t) => t.hash(&mut h),
            }
        }
        h.finish()
    }
    pub fn crowd_phase(&self) -> f32 {
        self.machine.leader_phase(self.program())
    }
    pub fn reachable_clip_uids(&self) -> Vec<AssetUid> {
        let p = self.program();
        if !p.source.clips.iter().any(|c| c.streaming) {
            return p
                .source
                .clips
                .iter()
                .map(|c| c.asset)
                .filter(|uid| !uid.is_nil())
                .collect();
        }
        let mut active_states = Vec::with_capacity(2);
        active_states.push(self.machine.current_state_index());
        if let Some(prev) = self.machine.fade_from_state_index()
            && !active_states.contains(&prev)
        {
            active_states.push(prev);
        }
        let mut extra_states = Vec::with_capacity(self.extra_machines.len() * 2);
        for (idx, m) in self.extra_machines.iter().enumerate() {
            extra_states.push((idx, m.current_state_index()));
            if let Some(prev) = m.fade_from_state_index() {
                extra_states.push((idx, prev));
            }
        }
        let active_actions = self.timeline.active_action_indices();
        super::streaming::reachable_clip_indices(
            p,
            &active_states,
            &extra_states,
            &active_actions,
            |i| p.source.clips[i].streaming,
        )
        .into_iter()
        .map(|i| p.source.clips[i].asset)
        .filter(|uid| !uid.is_nil())
        .collect()
    }
    pub fn globals(&self) -> &[Mat4] {
        &self.global
    }
    pub fn locals(&self) -> &[Local] {
        &self.local
    }
    /// Exchange complete FK results only. The animation graph's pose history,
    /// procedural overrides and sample cursors continue to own the base pose.
    pub(super) fn swap_ragdoll_pose(&mut self, other: &mut crate::rig::Pose) {
        std::mem::swap(&mut self.local, &mut other.local);
        std::mem::swap(&mut self.global, &mut other.global);
    }
    pub(super) fn sampled_tracks(&self) -> usize {
        self.tracks_sampled
    }
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }
    pub fn curves(&self) -> &CurveEvalTable {
        &self.curves
    }

    pub fn machine(&self, name: Option<&str>) -> Option<&Machine> {
        let idx = self.bindings.program.machine_index(name)?;
        if idx == 0 {
            Some(&self.machine)
        } else {
            self.extra_machines.get(idx - 1)
        }
    }

    pub fn set(&mut self, name: &str, value: Value) -> Result<()> {
        self.machine.set(&self.bindings.program, name, value)?;
        for extra in &mut self.extra_machines {
            extra.sync_values_from(&self.machine);
        }
        Ok(())
    }

    pub fn play(&mut self, name: &str) -> Result<u64> {
        self.timeline.play(&self.bindings.program, name)
    }

    pub fn play_with_rate(&mut self, name: &str, rate: f32) -> Result<u64> {
        self.timeline
            .play_with_rate(&self.bindings.program, name, rate)
    }

    pub fn cancel(&mut self, token: u64) -> bool {
        self.timeline.cancel(&self.bindings.program, token)
    }

    pub fn jump(&mut self, token: u64, section: &str) -> Result<()> {
        self.timeline.jump(&self.bindings.program, token, section)
    }

    pub(super) fn active_token_info(&self, token: u64) -> Option<(usize, usize, bool, f32)> {
        self.timeline
            .token_segment_info(&self.bindings.program, token, None)
            .ok()
            .flatten()
    }

    pub(super) fn token_segment_info(
        &self,
        token: u64,
        segment_index: usize,
    ) -> Result<Option<(usize, f32)>> {
        Ok(self
            .timeline
            .token_segment_info(&self.bindings.program, token, Some(segment_index))?
            .map(|(clip, _, _, rate)| (clip, rate)))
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
        self.may_emit_socket_event()
            .then(|| EventOrigin::from_player(self))
    }

    fn restore_origin(&mut self, origin: &EventOrigin) {
        self.machine.clone_from(&origin.machine);
        if self.extra_machines.len() != origin.extra_machines.len() {
            self.extra_machines = origin.extra_machines.clone();
        } else {
            for (dst, src) in self.extra_machines.iter_mut().zip(&origin.extra_machines) {
                dst.clone_from(src);
            }
        }
        self.timeline.clone_from(&origin.timeline);
        self.history.clone_from(&origin.history);
        for (child, child_origin) in self.pipeline.sub_graphs.iter_mut().zip(&origin.sub_graphs) {
            child.restore_origin(child_origin);
        }
    }

    #[cfg(test)]
    pub(super) fn event_probe(&self, origin: &EventOrigin, time: f32) -> Result<(Self, Motion)> {
        let mut probe = Self::bound(self.bindings.clone())?;
        probe.restore_origin(origin);
        probe.ik.clone_from(&self.ik);
        probe.bone_overrides.clone_from(&self.bone_overrides);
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
        slot.restore_origin(origin);
        slot.ik.clone_from(&self.ik);
        slot.bone_overrides.clone_from(&self.bone_overrides);
        slot.advance(time)
    }

    pub(super) fn clear_shared_history(&mut self) {
        self.history.clear_shared();
        for sg in &mut self.pipeline.sub_graphs {
            sg.clear_shared_history();
        }
    }

    /// Return local motion intent. Only the controller may write a scene transform.
    pub fn advance(&mut self, dt: f32) -> Result<Motion> {
        ensure(dt.is_finite() && dt >= 0., "invalid animation step")?;
        self.events.clear();
        self.samples.clear();
        self.curves_solved = false;

        let p = &self.bindings.program;

        // Snapshot machine 0's pre-step SyncGroup phase so secondary machines
        // belonging to the same SyncGroup align continuously before advancing.
        let primary_pre_group: Option<(String, usize, f64)> = if !self.extra_machines.is_empty() {
            let leader = self.machine.leader_clip();
            p.source.clips[leader]
                .sync_group
                .as_ref()
                .and_then(|group| {
                    self.machine
                        .sync_group_phase(p, group)
                        .map(|(clip, time)| (group.clone(), clip, time))
                })
        } else {
            None
        };

        // Ensure extra machines observe all pre-step parameter/trigger values before
        // machine 0 consumes or auto-resets triggers.
        for extra in &mut self.extra_machines {
            extra.sync_values_from(&self.machine);
        }

        let base = self.machine.step(p, dt, &mut self.samples)?;

        // Step secondary state machines (machine indices 1..).
        for (idx, (extra, out_samples)) in self
            .extra_machines
            .iter_mut()
            .zip(&mut self.extra_machine_samples)
            .enumerate()
        {
            out_samples.clear();
            if let Some((group, from_clip, from_time)) = &primary_pre_group {
                extra.sync_to_group(p, group, *from_clip, *from_time);
            }
            extra.step_for(p, idx + 1, dt, out_samples)?;
            // If machine 0 transitioned into a shared SyncGroup on this tick, align now.
            let m0_leader = self.machine.leader_clip();
            if let Some(group) = p.source.clips[m0_leader].sync_group.as_deref()
                && let Some((from_clip, from_time)) = self.machine.sync_group_phase(p, group)
                && extra.sync_to_group(p, group, from_clip, from_time)
            {
                out_samples.clear();
                extra.step_for(p, idx + 1, 0., out_samples)?;
            }
        }

        // Propagate any triggers consumed by secondary machines back to primary
        // so all machines share a unified parameter bank.
        if dt > 0. && !self.extra_machines.is_empty() {
            for i in 0..p.source.parameters.len() {
                if matches!(self.machine.values()[i], Value::Trigger(true))
                    && self
                        .extra_machines
                        .iter()
                        .any(|m| matches!(m.values()[i], Value::Trigger(false)))
                {
                    self.machine.set_param_by_index(i, Value::Trigger(false));
                }
            }
            for extra in &mut self.extra_machines {
                extra.sync_values_from(&self.machine);
            }
        }

        self.timeline
            .step(p, dt, base, &mut self.samples, &mut self.events)?;

        // Advance independent PoseOp::Clip clocks.
        if dt > 0. && !self.bindings.pipeline.clip_clock_clips.is_empty() {
            if self.history.clip_clocks.len() != self.bindings.pipeline.clip_clock_clips.len() {
                self.history
                    .clip_clocks
                    .resize(self.bindings.pipeline.clip_clock_clips.len(), 0.);
            }
            for (clock, &(clip_idx, is_loop)) in self
                .history
                .clip_clocks
                .iter_mut()
                .zip(&self.bindings.pipeline.clip_clock_clips)
            {
                let def = &p.source.clips[clip_idx];
                let len = f64::from(def.end - def.start);
                *clock += f64::from(dt) * f64::from(def.speed);
                if !is_loop {
                    *clock = clock.clamp(0., len);
                }
            }
        }

        // Propagate mapped parent parameters and advance all bound SubGraph children.
        for (sg_binding, child) in self
            .bindings
            .pipeline
            .sub_graphs
            .iter()
            .zip(&mut self.pipeline.sub_graphs)
        {
            for &(parent_idx, child_idx) in &sg_binding.param_map {
                let value = self.machine.values()[parent_idx];
                child.machine.set_param_by_index(child_idx, value);
            }
            for extra in &mut child.extra_machines {
                extra.sync_values_from(&child.machine);
            }
            child.advance(dt)?;
        }

        self.motion = self.root_motion()?;
        self.history.elapsed += dt;
        if dt > 0. {
            self.had_active_socket_slot = self.any_active_socket_slot();
            self.track_inertial_changes(dt);
        }
        Ok(self.motion)
    }

    pub(super) fn sample_bone_motion(
        &mut self,
        clip_index: usize,
        local_time: f32,
        spatial: bool,
    ) -> Result<Motion> {
        let def = &self.bindings.program.source.clips[clip_index];
        let track = &self.bindings.tracks[clip_index];
        let (bone, _) = track
            .root
            .ok_or_else(|| Error("clip has no motion_bone binding".into()))?;
        let Some(data) = &track.data else {
            return Ok(Motion::default());
        };
        self.bindings.skeleton.sample(
            data,
            &track.targets,
            def.start + local_time,
            &mut self.scratch,
        )?;
        self.bindings
            .skeleton
            .fk(&self.scratch, &mut self.scratch_global)?;
        Ok(if spatial {
            Motion::spatial(self.scratch_global[bone])
        } else {
            Motion::planar(self.scratch_global[bone])
        })
    }

    fn extract_motion(&mut self, travel: Travel) -> Result<Motion> {
        let def = &self.bindings.program.source.clips[travel.clip];
        let track = &self.bindings.tracks[travel.clip];
        if !def.motion.is_empty() || track.root.is_none() {
            return Ok(motion_delta(def, travel.from, travel.to));
        }
        let (bone, _) = track.root.unwrap();
        let Some(data) = &track.data else {
            return Ok(Motion::default());
        };
        let skeleton = &self.bindings.skeleton;
        let mut error = None;
        let mut result = integrate(def, travel.from, travel.to, |t| {
            if let Err(e) = skeleton
                .sample(data, &track.targets, def.start + t, &mut self.scratch)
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
        let clip_clocks = self.bindings.pipeline.clip_clock_count;
        self.history = locomotion::History::default();
        if clip_clocks > 0 {
            self.history.clip_clocks.resize(clip_clocks, 0.);
        }
        self.reset_generation = self.reset_generation.wrapping_add(1);
        for sg in &mut self.pipeline.sub_graphs {
            sg.reset_pose_history();
        }
    }

    pub(super) fn reset_generation(&self) -> u64 {
        self.reset_generation
    }

    fn solve_linear(&mut self) -> Result<()> {
        self.pipeline.solved = false;
        self.tracks_sampled = 0;
        self.fk_cache.mark_all_dirty();
        self.curves.clear();
        self.morph_clips.clear();
        if let Some(override_pose) = &self.input_pose_override {
            self.local.copy_from_slice(override_pose);
        } else {
            self.local.copy_from_slice(&self.bindings.skeleton.rest);
        }
        if let Some(override_curves) = &self.input_curves_override {
            self.curves.copy_from(override_curves);
        }
        if let Some(override_morphs) = &self.input_morph_clips_override {
            self.morph_clips.copy_from(override_morphs);
        }
        self.blend_base_samples_0()?;
        let _ = self.smooth_machine_inertial(0);
        for slot in 0..self.bindings.program.source.slots.len() {
            let _ = self.blend_slot_layers(slot)?;
        }
        self.apply_curve_ik_weights();
        self.solve_ik()?;
        if !self.bone_overrides.is_empty() {
            self.bindings.skeleton.apply_bone_overrides(
                &mut self.local,
                &mut self.global,
                &self.bone_overrides,
            )?;
        }
        self.history.elapsed = 0.;
        self.curves_solved = true;
        self.finalize_morphs();
        Ok(())
    }

    fn blend_base_samples_0(&mut self) -> Result<f32> {
        let b = &self.bindings;
        let skel = &b.skeleton;
        let max_lod = self.max_bone_lod;
        let mut total = 0.;
        for sample in &self.samples {
            if sample.weight <= 0. || sample.slot.is_some() {
                continue;
            }
            let sampled = b.sample_with_cursor(
                sample.clip,
                sample.time,
                max_lod,
                &mut self.sample_cursors[sample.clip],
                &mut self.scratch,
                &mut self.scratch_global,
            )?;
            self.tracks_sampled += sampled;
            total += sample.weight;
            let alpha = sample.weight / total;
            if max_lod < u8::MAX {
                blend_lod(
                    &mut self.local,
                    &self.scratch,
                    &skel.rest,
                    alpha,
                    None,
                    false,
                    &skel.bone_lod,
                    max_lod,
                );
            } else {
                blend(
                    &mut self.local,
                    &self.scratch,
                    &skel.rest,
                    alpha,
                    None,
                    false,
                );
            }
            self.curves.blend_clip(
                &b.program.source.clips[sample.clip],
                sample.time,
                alpha,
                false,
            );
            if !b.tracks[sample.clip].morph_tracks.is_empty() || !self.morph_clips.is_empty() {
                b.sample_clip_morphs_into(
                    sample.clip,
                    sample.time,
                    &mut self.sample_cursors[sample.clip],
                    &mut self.morph_scratch,
                );
                self.morph_clips
                    .blend_from(&self.morph_scratch, alpha, false);
            }
        }
        Ok(total)
    }

    fn blend_extra_machine_samples(&mut self, extra_idx: usize) -> Result<f32> {
        let b = &self.bindings;
        let skel = &b.skeleton;
        let max_lod = self.max_bone_lod;
        let mut total = 0.;
        for sample in &self.extra_machine_samples[extra_idx] {
            if sample.weight <= 0. {
                continue;
            }
            let sampled = b.sample_with_cursor(
                sample.clip,
                sample.time,
                max_lod,
                &mut self.sample_cursors[sample.clip],
                &mut self.scratch,
                &mut self.scratch_global,
            )?;
            self.tracks_sampled += sampled;
            total += sample.weight;
            let alpha = sample.weight / total;
            if max_lod < u8::MAX {
                blend_lod(
                    &mut self.local,
                    &self.scratch,
                    &skel.rest,
                    alpha,
                    None,
                    false,
                    &skel.bone_lod,
                    max_lod,
                );
            } else {
                blend(
                    &mut self.local,
                    &self.scratch,
                    &skel.rest,
                    alpha,
                    None,
                    false,
                );
            }
            self.curves.blend_clip(
                &b.program.source.clips[sample.clip],
                sample.time,
                alpha,
                false,
            );
            if !b.tracks[sample.clip].morph_tracks.is_empty() || !self.morph_clips.is_empty() {
                b.sample_clip_morphs_into(
                    sample.clip,
                    sample.time,
                    &mut self.sample_cursors[sample.clip],
                    &mut self.morph_scratch,
                );
                self.morph_clips
                    .blend_from(&self.morph_scratch, alpha, false);
            }
        }
        Ok(total)
    }

    /// Blend all active layers on `slot` with exact masked intra-segment crossfade
    /// (`lerp(prev, curr, progress)` unmasked, then masked blend over base).
    fn blend_slot_layers(&mut self, slot: usize) -> Result<f32> {
        let b = &self.bindings;
        let skel = &b.skeleton;
        let max_lod = self.max_bone_lod;
        let mask = b.masks[slot].as_deref();
        let layers: SmallVec<[super::timeline::SlotLayer; 4]> =
            self.timeline.slot_layers(slot).collect();
        let mut total = 0.;
        for layer in layers {
            let w = layer.current.weight;
            if !w.is_finite() || w <= 0. {
                continue;
            }
            total += w;
            if let Some((prev, progress)) = layer.previous {
                if !layer.additive {
                    self.tracks_sampled += b.sample_with_cursor(
                        prev.clip,
                        prev.time,
                        max_lod,
                        &mut self.sample_cursors[prev.clip],
                        &mut self.scratch,
                        &mut self.scratch_global,
                    )?;
                    self.tracks_sampled += b.sample_with_cursor(
                        layer.current.clip,
                        layer.current.time,
                        max_lod,
                        &mut self.sample_cursors[layer.current.clip],
                        &mut self.scratch2,
                        &mut self.scratch_global,
                    )?;
                    blend_lod(
                        &mut self.scratch,
                        &self.scratch2,
                        &skel.rest,
                        progress.clamp(0., 1.),
                        None,
                        false,
                        &skel.bone_lod,
                        max_lod,
                    );
                    blend_lod(
                        &mut self.local,
                        &self.scratch,
                        &skel.rest,
                        w,
                        mask,
                        false,
                        &skel.bone_lod,
                        max_lod,
                    );
                    self.curve_scratch
                        .sample_clip(&b.program.source.clips[prev.clip], prev.time);
                    self.curve_scratch.blend_clip(
                        &b.program.source.clips[layer.current.clip],
                        layer.current.time,
                        progress.clamp(0., 1.),
                        false,
                    );
                    self.curves
                        .blend_from_masked(&self.curve_scratch, w, mask, false);
                    if !b.tracks[prev.clip].morph_tracks.is_empty()
                        || !b.tracks[layer.current.clip].morph_tracks.is_empty()
                        || !self.morph_clips.is_empty()
                    {
                        b.sample_clip_morphs_into(
                            prev.clip,
                            prev.time,
                            &mut self.sample_cursors[prev.clip],
                            &mut self.morph_scratch,
                        );
                        b.sample_clip_morphs_into(
                            layer.current.clip,
                            layer.current.time,
                            &mut self.sample_cursors[layer.current.clip],
                            &mut self.morph_scratch2,
                        );
                        self.morph_scratch.blend_from(
                            &self.morph_scratch2,
                            progress.clamp(0., 1.),
                            false,
                        );
                        self.morph_clips
                            .blend_from_masked(&self.morph_scratch, w, mask, false);
                    }
                } else {
                    let prev_w = w * (1.0_f32 - progress).clamp(0., 1.);
                    let curr_w = w * progress.clamp(0., 1.);
                    if prev_w > 0. {
                        self.tracks_sampled += b.sample_with_cursor(
                            prev.clip,
                            prev.time,
                            max_lod,
                            &mut self.sample_cursors[prev.clip],
                            &mut self.scratch,
                            &mut self.scratch_global,
                        )?;
                        blend_lod(
                            &mut self.local,
                            &self.scratch,
                            &skel.rest,
                            prev_w,
                            mask,
                            true,
                            &skel.bone_lod,
                            max_lod,
                        );
                        self.curve_scratch
                            .sample_clip(&b.program.source.clips[prev.clip], prev.time);
                        self.curves
                            .blend_from_masked(&self.curve_scratch, prev_w, mask, true);
                        if !b.tracks[prev.clip].morph_tracks.is_empty() {
                            b.sample_clip_morphs_into(
                                prev.clip,
                                prev.time,
                                &mut self.sample_cursors[prev.clip],
                                &mut self.morph_scratch,
                            );
                            self.morph_clips.blend_from_masked(
                                &self.morph_scratch,
                                prev_w,
                                mask,
                                true,
                            );
                        }
                    }
                    if curr_w > 0. {
                        self.tracks_sampled += b.sample_with_cursor(
                            layer.current.clip,
                            layer.current.time,
                            max_lod,
                            &mut self.sample_cursors[layer.current.clip],
                            &mut self.scratch,
                            &mut self.scratch_global,
                        )?;
                        blend_lod(
                            &mut self.local,
                            &self.scratch,
                            &skel.rest,
                            curr_w,
                            mask,
                            true,
                            &skel.bone_lod,
                            max_lod,
                        );
                        self.curve_scratch.sample_clip(
                            &b.program.source.clips[layer.current.clip],
                            layer.current.time,
                        );
                        self.curves
                            .blend_from_masked(&self.curve_scratch, curr_w, mask, true);
                        if !b.tracks[layer.current.clip].morph_tracks.is_empty() {
                            b.sample_clip_morphs_into(
                                layer.current.clip,
                                layer.current.time,
                                &mut self.sample_cursors[layer.current.clip],
                                &mut self.morph_scratch,
                            );
                            self.morph_clips.blend_from_masked(
                                &self.morph_scratch,
                                curr_w,
                                mask,
                                true,
                            );
                        }
                    }
                }
            } else {
                self.tracks_sampled += b.sample_with_cursor(
                    layer.current.clip,
                    layer.current.time,
                    max_lod,
                    &mut self.sample_cursors[layer.current.clip],
                    &mut self.scratch,
                    &mut self.scratch_global,
                )?;
                blend_lod(
                    &mut self.local,
                    &self.scratch,
                    &skel.rest,
                    w,
                    mask,
                    layer.additive,
                    &skel.bone_lod,
                    max_lod,
                );
                self.curve_scratch.sample_clip(
                    &b.program.source.clips[layer.current.clip],
                    layer.current.time,
                );
                self.curves
                    .blend_from_masked(&self.curve_scratch, w, mask, layer.additive);
                if !b.tracks[layer.current.clip].morph_tracks.is_empty()
                    || (!layer.additive && !self.morph_clips.is_empty())
                {
                    b.sample_clip_morphs_into(
                        layer.current.clip,
                        layer.current.time,
                        &mut self.sample_cursors[layer.current.clip],
                        &mut self.morph_scratch,
                    );
                    self.morph_clips.blend_from_masked(
                        &self.morph_scratch,
                        w,
                        mask,
                        layer.additive,
                    );
                }
            }
        }
        Ok(total)
    }

    fn apply_curve_ik_weights(&mut self) {
        let bindings = &self.bindings.program.source.curve_bindings;
        if bindings.is_empty() {
            return;
        }
        for binding in bindings {
            let CurveTarget::IkWeight { name } = &binding.target else {
                continue;
            };
            let Some(raw) = self.curves.get(&binding.curve) else {
                continue;
            };
            let value = raw * binding.scale + binding.bias;
            if value.is_finite() {
                let w = value.clamp(0., 1.);
                if let Some(&slot) = self.bindings.ik_names.get(name) {
                    match slot {
                        IkSlot::Aim(i) => {
                            if let Some(aim) = self.ik.aim.get_mut(i) {
                                aim.weight = w;
                            }
                        }
                        IkSlot::Limb(i) => {
                            if let Some(limb) = self.ik.limbs.get_mut(i) {
                                limb.weight = w;
                            }
                        }
                    }
                }
            }
        }
    }

    fn solve_ik(&mut self) -> Result<()> {
        let skeleton = &self.bindings.skeleton;
        self.fk_cache
            .ensure_fk(skeleton, &self.local, &mut self.global, self.max_bone_lod)?;
        skeleton.solve_ik(&mut self.local, &mut self.global, &self.ik)
    }

    fn solve_ik_subset(&mut self, constraints: &[usize]) -> Result<()> {
        let mut targets = std::mem::take(&mut self.ik_scratch);
        targets.aim.clear();
        targets.limbs.clear();
        for &src_idx in constraints {
            if let Some(&slot) = self.bindings.ik_slots.get(src_idx) {
                match slot {
                    IkSlot::Aim(i) => {
                        if let Some(&aim) = self.ik.aim.get(i) {
                            targets.aim.push(aim);
                        }
                    }
                    IkSlot::Limb(i) => {
                        if let Some(&limb) = self.ik.limbs.get(i) {
                            targets.limbs.push(limb);
                        }
                    }
                }
            }
        }
        let skeleton = &self.bindings.skeleton;
        let result = self
            .fk_cache
            .ensure_fk(skeleton, &self.local, &mut self.global, self.max_bone_lod)
            .and_then(|_| skeleton.solve_ik(&mut self.local, &mut self.global, &targets));
        self.ik_scratch = targets;
        result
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

    /// Blended float curves evaluated through the PoseGraph DAG (when solved)
    /// or directly from active samples before the visual solve runs.
    pub fn curve(&self, name: &str) -> Option<f32> {
        if self.curves_solved {
            return self.curves.get(name);
        }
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
            .collect::<BTreeMap<_, _>>();
        let extra_machines: BTreeMap<_, _> = p
            .source
            .machines
            .iter()
            .enumerate()
            .map(|(i, def)| (&def.name, self.extra_machines[i].snapshot_for(p, i + 1)))
            .collect();
        json!({
            "uid":p.source.uid, "graph":self.machine.snapshot(p), "machines":extra_machines,
            "actions":self.timeline.snapshot(p),
            "samples":self.samples, "events":self.events, "motion":self.motion, "sockets":sockets,
            "curves":self.curves.snapshot(),
            "morphs":self.morphs.snapshot(),
            "joints":joints, "pose_graph": self.pipeline_snapshot(), "quality": self.quality(),
            "ik": { "aim": self.ik.aim.len(), "limbs": self.ik.limbs.len(), "aim_errors": aim_errors },
        })
    }
}
