//! Scene ownership, fixed-step simulation and mesh attachment systems.
mod ragdoll;
use ragdoll::MixedPose;
pub use ragdoll::{Ragdoll, RagdollBone};
pub(crate) use ragdoll::{prepare_ragdolls, update_ragdolls};

use super::{
    AnimationCameraView, AnimationLodDecision, AnimationLodPolicy, CharacterPhysics, CrowdPoseKey,
    CrowdPosePool, CurveOutputs, Event, FixedClock, FixedFrame, FootPlacement, MorphWeights,
    Motion, Player, Program, Value,
    player::{Bindings, EventOrigin},
};
use crate::{
    ecs::{
        Commands, Component, EcsWorld, Entity, Or, Query, Res, ResMut, Resource, With,
        WorldInstanceId,
        system::{Local, SystemState},
    },
    fileloader::{
        ecs_asset::FalxComponent,
        uid::{AssetUid, ResourceKind},
    },
    foundation::{Error, Result},
    render::skinning::{SkinMode, SkinPose},
    rig::Local as JointLocal,
    scene::{
        AssetStore, Camera, FrameView, Name, Parent, Pose, Visibility,
        components::columns::StringField,
        streaming::{
            Activity,
            lod_cut::{MeshBinding, WorldBounds},
        },
    },
};
use glam::{EulerRot, Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    sync::{Arc, Weak},
};

fn every_tick() -> u32 {
    1
}

/// Persistent configuration only. Live clocks, events and computed poses never serialize.
#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.character_animator",
    addable,
    label = "角色动画",
    category = "动画",
    icon = "film",
    order = 51
)]
pub struct CharacterAnimator {
    #[falx(kind = "asset:AnimationGraph", label = "动画图", order = 10)]
    pub graph: AssetUid,
    #[serde(default)]
    #[falx(label = "应用根运动", order = 20)]
    pub root_motion: bool,
    #[serde(default = "every_tick")]
    #[falx(label = "视觉采样间隔", order = 30)]
    pub stride: u32,
    #[serde(default)]
    #[falx(label = "每步更新挂点", order = 40)]
    pub critical: bool,
}

impl CharacterAnimator {
    pub fn new(graph: AssetUid) -> Self {
        Self {
            graph,
            root_motion: false,
            stride: 1,
            critical: false,
        }
    }
}

/// A direct child of an animated actor, or a skin selection on the actor itself.
#[derive(Component, FalxComponent, Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.skin_part",
    column,
    addable,
    label = "蒙皮部件",
    category = "动画",
    icon = "film",
    order = 52
)]
pub struct SkinPart {
    #[serde(default)]
    #[falx(label = "Skin 索引", order = 10)]
    pub skin: u32,
    #[serde(default)]
    #[falx(
        label = "蒙皮模式",
        order = 20,
        widget = "segmented",
        choices = "linear,dual_quaternion"
    )]
    pub skin_mode: SkinMode,
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.socket_binding",
    column_with = Self::UTF8_COLUMN,
    addable,
    label = "挂点跟随",
    category = "动画",
    icon = "film",
    order = 53
)]
pub struct SocketBinding {
    #[falx(label = "父角色挂点", order = 10)]
    pub socket: String,
}

impl StringField for SocketBinding {
    fn text(&self) -> &str {
        &self.socket
    }
    fn from_text(socket: String) -> Self {
        Self { socket }
    }
}

#[derive(Resource)]
pub struct AnimationBudget {
    pub max_visual_solves: usize,
    pub hidden_stride: u32,
    pub active: usize,
    pub solved: usize,
    pub event_solves: usize,
    pub tracks: usize,
    pub bones: usize,
    fixed_actors: usize,
    cursor: usize,
}

impl Default for AnimationBudget {
    fn default() -> Self {
        Self {
            max_visual_solves: usize::MAX,
            hidden_stride: 6,
            active: 0,
            solved: 0,
            event_solves: 0,
            tracks: 0,
            bones: 0,
            fixed_actors: 0,
            cursor: 0,
        }
    }
}

impl AnimationBudget {
    /// Ordinary visual evaluations per display frame. Event poses and explicitly
    /// critical actors always advance, including frames with a zero quota.
    pub fn configure(&mut self, quota: Option<usize>, hidden_stride: u32) {
        self.max_visual_solves = quota.unwrap_or(usize::MAX);
        self.hidden_stride = hidden_stride.max(1);
    }
}

/// Controls cross-actor parallel evaluation in character steps and `commit_palettes`.
/// Can be disabled in tests to compare single-threaded vs parallel determinism.
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnimationParallelConfig {
    pub enabled: bool,
    pub min_actors: usize,
}

impl Default for AnimationParallelConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            min_actors: 16,
        }
    }
}

pub(crate) fn init(ecs: &mut EcsWorld) {
    ecs.init_resource::<FixedClock>();
    ecs.init_resource::<AnimationBudget>();
    ecs.init_resource::<CharacterPhysics>();
    ecs.init_resource::<AnimationLodPolicy>();
    ecs.init_resource::<CrowdPosePool>();
    ecs.init_resource::<AnimationParallelConfig>();
}

/// Publish the active main camera into [`AnimationLodPolicy`] so screen-size
/// adaptive URO and bone LOD reflect the current view.
pub(crate) fn update_animation_lod_camera(
    view: Option<Res<FrameView>>,
    cameras: Query<&Camera>,
    mut policy: Option<ResMut<AnimationLodPolicy>>,
) {
    let Some(policy) = policy.as_deref_mut() else {
        return;
    };
    let Some(camera_entity) = view.as_ref().and_then(|v| v.camera) else {
        policy.camera.valid = false;
        return;
    };
    let Ok(cam) = cameras.get(camera_entity) else {
        policy.camera.valid = false;
        return;
    };
    if !cam.pose.valid() {
        policy.camera.valid = false;
        return;
    }
    let eye = Vec3::from_array(cam.pose.eye);
    let forward = Vec3::from_array(cam.pose.look_at) - eye;
    let vp = cam.pose.projection(16.0 / 9.0).view_projection();
    policy.camera = AnimationCameraView::from_projection(eye, forward, vp, cam.pose.fov_y);
}

#[derive(Clone, Debug)]
pub struct AnimationEvent {
    pub world: WorldInstanceId,
    pub actor: Entity,
    pub graph_version: u64,
    pub tick: u64,
    pub event: Event,
    pub socket: Option<Mat4>,
}

/// Translation jump threshold (in parent-space units per 60 Hz step) above
/// which render interpolation snaps immediately instead of blending across a
/// teleport or respawn.
const ROOT_TELEPORT_DISTANCE_SQ: f32 = 4.0;

fn copy_locals(dst: &mut Vec<JointLocal>, src: &[JointLocal]) {
    dst.clear();
    dst.extend_from_slice(src);
}

fn is_root_jump(previous: Pose, next: Pose) -> bool {
    if !previous.valid() || !next.valid() {
        return true;
    }
    let dp = Vec3::from(next.translation) - Vec3::from(previous.translation);
    if dp.length_squared() > ROOT_TELEPORT_DISTANCE_SQ {
        return true;
    }
    previous
        .scale
        .iter()
        .zip(next.scale)
        .any(|(&a, b)| a * b <= 0.)
}

fn interpolate_root(prev: Pose, curr: Pose, alpha: f32) -> Pose {
    let q = |[x, y, z]: [f32; 3]| Quat::from_euler(EulerRot::XYZEx, x, y, z);
    let translation = Vec3::from(prev.translation)
        .lerp(Vec3::from(curr.translation), alpha)
        .to_array();
    let scale = Vec3::from(prev.scale)
        .lerp(Vec3::from(curr.scale), alpha)
        .to_array();
    let (x, y, z) = q(prev.rotation)
        .slerp(q(curr.rotation), alpha)
        .normalize()
        .to_euler(EulerRot::XYZEx);
    Pose {
        translation,
        rotation: [x, y, z],
        scale,
    }
}

/// Matrix delta `curr^-1 * interp` folded into render-only skin matrices so
/// `WorldTransform * render_global` evaluates at `interp` while the ECS `Pose`
/// and `WorldTransform` remain exact 60 Hz fixed-step values.
fn root_render_delta(prev: Pose, curr: Pose, alpha: f32) -> Option<Mat4> {
    let q = |[x, y, z]: [f32; 3]| Quat::from_euler(EulerRot::XYZEx, x, y, z);
    let interp_mat = Mat4::from_scale_rotation_translation(
        Vec3::from(prev.scale).lerp(Vec3::from(curr.scale), alpha),
        q(prev.rotation).slerp(q(curr.rotation), alpha).normalize(),
        Vec3::from(prev.translation).lerp(Vec3::from(curr.translation), alpha),
    );
    let curr_mat = Mat4::from(curr.affine());
    let delta = curr_mat.try_inverse()? * interp_mat;
    delta.is_finite().then_some(delta)
}

/// Render-only interpolation history kept inside `RuntimeAnimator`. Never
/// mutates `Player::locals()`, `Player::globals()`, or the logical ECS `Pose`.
pub(crate) struct RenderPoseHistory {
    prev_local: Vec<JointLocal>,
    curr_local: Vec<JointLocal>,
    blend_local: Vec<JointLocal>,
    render_global: Vec<Mat4>,
    prev_root: Option<Pose>,
    curr_root: Option<Pose>,
    continuous: bool,
    history_dirty: bool,
    last_reset_generation: u64,
    render_alpha_applied: f32,
    using_render_global: bool,
    render_epoch: u64,
}

impl RenderPoseHistory {
    fn new(player: &Player) -> Self {
        let locals = player.locals();
        Self {
            prev_local: locals.to_vec(),
            curr_local: locals.to_vec(),
            blend_local: Vec::new(),
            render_global: Vec::new(),
            prev_root: None,
            curr_root: None,
            continuous: false,
            history_dirty: false,
            last_reset_generation: player.reset_generation(),
            render_alpha_applied: 0.,
            using_render_global: false,
            render_epoch: 0,
        }
    }

    fn invalidate(&mut self, player: &Player, root: Option<Pose>) {
        let locals = player.locals();
        copy_locals(&mut self.prev_local, locals);
        copy_locals(&mut self.curr_local, locals);
        if root.is_some() || self.curr_root.is_some() {
            self.prev_root = root;
            self.curr_root = root;
        }
        self.continuous = false;
        self.history_dirty = false;
        self.last_reset_generation = player.reset_generation();
        if self.using_render_global {
            self.using_render_global = false;
            self.render_alpha_applied = 0.;
            self.render_epoch = self.render_epoch.wrapping_add(1);
        }
    }

    fn record_fixed_step(
        &mut self,
        player: &Player,
        before_root: Option<Pose>,
        after_root: Option<Pose>,
    ) {
        let reset_happened = player.reset_generation() != self.last_reset_generation;
        let root_jump = match (self.curr_root, before_root, after_root) {
            (Some(last), Some(before), Some(after)) => {
                is_root_jump(last, before) || is_root_jump(before, after)
            }
            (None, Some(before), Some(after)) => is_root_jump(before, after),
            (Some(_), _, None) => true,
            _ => false,
        };
        let locals = player.locals();
        if reset_happened || root_jump || self.curr_local.len() != locals.len() {
            copy_locals(&mut self.prev_local, locals);
            copy_locals(&mut self.curr_local, locals);
            self.prev_root = after_root;
            self.curr_root = after_root;
            self.continuous = false;
            self.last_reset_generation = player.reset_generation();
            self.history_dirty = true;
            return;
        }
        std::mem::swap(&mut self.prev_local, &mut self.curr_local);
        copy_locals(&mut self.curr_local, locals);
        self.prev_root = self.curr_root.or(before_root);
        self.curr_root = after_root;
        self.continuous = true;
        self.history_dirty = true;
    }

    fn update_render_pose(
        &mut self,
        player: &Player,
        current_root: Option<Pose>,
        interpolated: bool,
        alpha: f32,
    ) -> Result<()> {
        // Detect discontinuities on zero-fixed-step display frames.
        if player.reset_generation() != self.last_reset_generation {
            self.invalidate(player, current_root);
        } else if !self.history_dirty {
            match (self.curr_root, current_root) {
                (None, Some(root)) => {
                    self.prev_root = Some(root);
                    self.curr_root = Some(root);
                }
                (Some(last), Some(curr)) if last != curr => {
                    if is_root_jump(last, curr) {
                        self.invalidate(player, current_root);
                    } else {
                        // Gameplay moved `Pose` directly on a sub-tick frame;
                        // keep root delta identity so we don't fight it.
                        self.prev_root = Some(curr);
                        self.curr_root = Some(curr);
                        self.history_dirty = true;
                    }
                }
                (Some(_), None) => {
                    self.invalidate(player, None);
                }
                _ => {}
            }
        }

        let alpha = alpha.clamp(0., 1.);
        if !interpolated || !self.continuous {
            self.history_dirty = false;
            if self.using_render_global {
                self.using_render_global = false;
                self.render_alpha_applied = 0.;
                self.render_epoch = self.render_epoch.wrapping_add(1);
            }
            return Ok(());
        }

        let needs_recompute = !self.using_render_global
            || self.history_dirty
            || (self.render_alpha_applied - alpha).abs() > 1e-6;
        if !needs_recompute {
            return Ok(());
        }

        copy_locals(&mut self.blend_local, &self.prev_local);
        super::blend(
            &mut self.blend_local,
            &self.curr_local,
            &player.skeleton().rest,
            alpha,
            None,
            false,
        );
        self.render_global
            .resize(self.blend_local.len(), Mat4::IDENTITY);
        player
            .skeleton()
            .fk(&self.blend_local, &mut self.render_global)?;
        if let (Some(prev), Some(curr)) = (self.prev_root, self.curr_root)
            && prev != curr
            && let Some(delta) = root_render_delta(prev, curr, alpha)
        {
            for matrix in &mut self.render_global {
                *matrix = delta * *matrix;
            }
        }
        self.using_render_global = true;
        self.render_alpha_applied = alpha;
        self.history_dirty = false;
        self.render_epoch = self.render_epoch.wrapping_add(1);
        Ok(())
    }
}

/// Event ownership follows the entity generation and its bound asset revisions.
/// Fixed post-update can filter by tick. Events accumulate until the next frame.
#[derive(Component)]
pub struct RuntimeAnimator {
    pub player: Player,
    pub events: Vec<AnimationEvent>,
    pub intent: Motion,
    pub actual: Motion,
    pub solved: u64,
    pub last_solved_tick: u64,
    pub error: Option<String>,
    playback: Playback,
    version: u64,
    dependencies: Vec<(AssetUid, ResourceKind, u64)>,
    render: RenderPoseHistory,
    mixed_pose: Option<Box<MixedPose>>,
    ragdoll_active: bool,
    event_origin: Option<EventOrigin>,
    event_probe: Option<Box<Player>>,
    max_bone_lod: u8,
    crowd_share_allowed: bool,
    step_decision: AnimationLodDecision,
    step_captured_origin: bool,
    step_before_root: Option<Pose>,
    step_after_root: Option<Pose>,
    step_needs_socket: bool,
    step_critical: bool,
    step_should_solve: bool,
    step_solved_delta: usize,
    step_event_solves_delta: usize,
    step_bones_delta: usize,
    step_tracks_delta: usize,
    pending_curve_outputs: Option<CurveOutputs>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Playback {
    Fixed,
    Pending,
    Held,
}

// The inspector follows one binding in this World. No per-character trace
// buffer, change ticks on unselected animators, or ownership of unloaded rigs.
#[derive(Resource, Default)]
pub(crate) struct PlayInspection(Option<Recording>);

struct Recording {
    entity: Entity,
    binding: Weak<Bindings>,
    until: u64,
    frames: Vec<serde_json::Value>,
}

impl Recording {
    fn matches(&self, actor: &RuntimeAnimator) -> bool {
        std::ptr::eq(self.binding.as_ptr(), Arc::as_ptr(&actor.player.bindings))
    }

    // Gameplay may submit several poses before the next fixed step. Keep one
    // sample per tick even while the clock is paused or the inspector closes.
    fn capture(&mut self, actor: &RuntimeAnimator, tick: u64) {
        if self.frames.last().is_some_and(|f| f["tick"] == tick) {
            self.frames.pop();
        }
        self.frames.push(actor.snapshot(tick, true));
    }
}

impl RuntimeAnimator {
    /// Give a gameplay clock ownership of this binding. Evaluate the pose once
    /// before the character systems run, including any procedural IK. The
    /// scheduler publishes the final sample, sockets and events without a
    /// second advance or root move. With no new sample the pose stays frozen.
    /// A new binding (including hot reload) starts on the fixed clock.
    pub fn drive<T>(&mut self, evaluate: impl FnOnce(&mut Player) -> Result<T>) -> Result<T> {
        self.restore_animation();
        self.playback = Playback::Held;
        self.player.events.clear();
        self.player.motion = Motion::default();
        self.intent = Motion::default();
        self.actual = Motion::default();
        let result = match evaluate(&mut self.player) {
            Ok(value) => {
                self.error = None;
                self.intent = self.player.motion;
                self.playback = Playback::Pending;
                Ok(value)
            }
            Err(error) => {
                self.error = Some(error.0.clone());
                Err(error)
            }
        };
        self.render.invalidate(&self.player, self.render.curr_root);
        result
    }

    pub fn is_driven(&self) -> bool {
        self.playback != Playback::Fixed
    }

    pub fn resume_fixed_clock(&mut self) {
        self.playback = Playback::Fixed;
        self.render.invalidate(&self.player, self.render.curr_root);
    }

    /// Render-only global joint matrices (interpolated between 60 Hz fixed
    /// steps on high-refresh displays without mutating `player.globals()`).
    pub fn render_globals(&self) -> &[Mat4] {
        if self.render.using_render_global
            && self.render.last_reset_generation == self.player.reset_generation()
        {
            &self.render.render_global
        } else {
            self.player.globals()
        }
    }

    /// Render-only socket matrix aligned with `render_globals()`.
    pub fn render_socket(&self, name: &str) -> Option<Mat4> {
        self.player.socket_from(name, self.render_globals())
    }

    /// Interpolated root pose for rendering, or the latest fixed-step root pose
    /// when not interpolating. Logical ECS `Pose` is never mutated.
    pub fn render_root_pose(&self) -> Option<Pose> {
        if self.render.using_render_global
            && self.render.last_reset_generation == self.player.reset_generation()
            && let (Some(prev), Some(curr)) = (self.render.prev_root, self.render.curr_root)
        {
            return Some(if prev == curr {
                curr
            } else {
                interpolate_root(prev, curr, self.render.render_alpha_applied)
            });
        }
        self.render.curr_root
    }

    /// Clear temporal and render interpolation history after a teleport or cut.
    pub fn reset_pose_history(&mut self) {
        self.player.reset_pose_history();
        self.render.invalidate(&self.player, self.render.curr_root);
    }

    fn render_revision(&self) -> (u64, u64, u64, u64) {
        (
            self.solved,
            self.render.render_epoch,
            self.player.reset_generation(),
            self.player.morph_revision(),
        )
    }

    #[cfg(test)]
    pub(super) fn is_render_continuous(&self) -> bool {
        self.render.continuous
    }

    #[cfg(test)]
    pub(super) fn has_cached_event_origin(&self) -> bool {
        self.event_origin.is_some()
    }

    #[cfg(test)]
    pub(super) fn event_probe_ptr(&self) -> Option<*const Player> {
        self.event_probe.as_deref().map(std::ptr::from_ref)
    }

    fn current(&self, store: &AssetStore, graph: AssetUid, version: u64) -> bool {
        self.version == version
            && self.player.program().source.uid == graph
            && self
                .dependencies
                .iter()
                .all(|&(uid, kind, expected)| store.resident_version(kind, uid) == Some(expected))
    }

    fn solve(
        &mut self,
        entity: Entity,
        model: Mat4,
        physics: &CharacterPhysics,
        feet: Option<&FootPlacement>,
    ) -> Result<()> {
        self.player
            .solve_on(model, &|p| physics.0.ground(entity, p))?;
        if let Some(feet) = feet
            && !self.player.has_ground_node()
        {
            self.player
                .place_feet(entity, model, physics.0.as_ref(), feet)?;
        }
        self.solved += 1;
        Ok(())
    }

    fn snapshot(&self, tick: u64, only_tick: bool) -> serde_json::Value {
        let mut v = self.player.snapshot();
        v["tick"] = tick.into();
        v["version"] = self.version.into();
        v["solved"] = self.solved.into();
        v["error"] = serde_json::json!(self.error);
        v["intent"] = serde_json::json!(self.intent);
        v["actual"] = serde_json::json!(self.actual);
        v["last_solved_tick"] = self.last_solved_tick.into();
        v["events"] = serde_json::Value::Array(
            self.events
                .iter()
                .filter(|e| !only_tick || e.tick == tick)
                .map(|e| {
                    let mut ev = serde_json::json!(e.event);
                    ev["tick"] = e.tick.into();
                    ev["socket"] = serde_json::json!(e.socket.map(|m| m.to_cols_array()));
                    ev
                })
                .collect(),
        );
        v
    }
}

#[derive(Component)]
pub struct AnimationDiagnostic(pub String);

type Revision = (AssetUid, u64, Vec<(AssetUid, ResourceKind, u64)>);
#[derive(Default)]
pub(crate) struct BindingCache {
    entries: HashMap<Revision, Weak<Bindings>>,
}

fn collect_graph_deps(
    program: &Program,
    store: &AssetStore,
    visited: &mut BTreeSet<AssetUid>,
    out: &mut Vec<(AssetUid, ResourceKind, u64)>,
) -> Option<()> {
    if !program.source.skeleton.is_nil() {
        let uid = program.source.skeleton;
        let ver = store.resident_version(ResourceKind::Mesh, uid)?;
        if !out
            .iter()
            .any(|&(u, k, _)| u == uid && k == ResourceKind::Mesh)
        {
            out.push((uid, ResourceKind::Mesh, ver));
        }
    }
    for clip in &program.source.clips {
        if clip.asset.is_nil() {
            continue;
        }
        match store.resident_version(ResourceKind::AnimationClip, clip.asset) {
            Some(ver) => {
                if !out
                    .iter()
                    .any(|&(u, k, _)| u == clip.asset && k == ResourceKind::AnimationClip)
                {
                    out.push((clip.asset, ResourceKind::AnimationClip, ver));
                }
            }
            None if clip.streaming => {}
            None => return None,
        }
    }
    for sub_uid in program.sub_graph_uids() {
        let ver = store.resident_version(ResourceKind::AnimationGraph, sub_uid)?;
        if !out
            .iter()
            .any(|&(u, k, _)| u == sub_uid && k == ResourceKind::AnimationGraph)
        {
            out.push((sub_uid, ResourceKind::AnimationGraph, ver));
        }
        if visited.insert(sub_uid) {
            let (_, child) = store.get_animation_graph_by_uid(sub_uid)?;
            collect_graph_deps(&child, store, visited, out)?;
        }
    }
    Some(())
}

fn evaluate_curve_outputs_in_place(
    actor: &mut RuntimeAnimator,
    existing: Option<&mut CurveOutputs>,
) {
    let bindings = &actor.player.program().source.curve_bindings;
    if bindings.is_empty() {
        return;
    }
    let mut owned = if existing.is_none() {
        Some(CurveOutputs::default())
    } else {
        None
    };
    let out = match existing {
        Some(comp) => comp,
        None => owned.as_mut().unwrap(),
    };
    out.evaluate_into(actor.player.curves(), bindings);
    let params = out.parameters.clone();
    let ik_weights = out.ik_weights.clone();
    if !out.morphs.is_empty() {
        actor.player.apply_curve_morphs(&out.morphs);
    }
    for (name, value) in params {
        let _ = actor.player.set(&name, Value::Float(value));
    }
    for (name, weight) in ik_weights {
        actor.player.set_ik_weight(&name, weight);
    }
    if let Some(comp) = owned {
        actor.pending_curve_outputs = Some(comp);
    }
}

fn apply_solved_curve_outputs(
    entity: Entity,
    actor: &mut RuntimeAnimator,
    existing: Option<&mut CurveOutputs>,
    commands: &mut Commands,
) {
    evaluate_curve_outputs_in_place(actor, existing);
    if let Some(comp) = actor.pending_curve_outputs.take() {
        commands.entity(entity).insert(comp);
    }
}

#[allow(clippy::type_complexity)]
pub(crate) fn bind_characters(
    actors: Query<
        (
            Entity,
            Option<&CharacterAnimator>,
            Option<&RuntimeAnimator>,
            Option<&AnimationDiagnostic>,
        ),
        Or<(
            With<CharacterAnimator>,
            With<RuntimeAnimator>,
            With<AnimationDiagnostic>,
        )>,
    >,
    store: Res<AssetStore>,
    activity: Activity,
    mut commands: Commands,
    mut cache: Local<BindingCache>,
) {
    cache.entries.retain(|_, b| b.strong_count() > 0);
    for (entity, config, current, error) in &actors {
        let Some(config) = config.filter(|a| !a.graph.is_nil() && activity.active(entity)) else {
            if current.is_some() || error.is_some() {
                commands
                    .entity(entity)
                    .remove::<(RuntimeAnimator, AnimationDiagnostic, CurveOutputs)>();
            }
            continue;
        };
        let Some((version, program)) = store.get_animation_graph_by_uid(config.graph) else {
            continue;
        };
        if current.is_some_and(|a| a.current(&store, config.graph, version)) {
            if error.is_some() {
                commands.entity(entity).remove::<AnimationDiagnostic>();
            }
            continue;
        }
        let mut deps = Vec::new();
        let mut visited = BTreeSet::from([config.graph]);
        if collect_graph_deps(&program, &store, &mut visited, &mut deps).is_none() {
            continue;
        }
        let key = (config.graph, version, deps);
        let make = || -> Result<RuntimeAnimator> {
            if program.source.uid != config.graph {
                return Err(Error("graph uid mismatch".into()));
            }
            let bindings = match cache.entries.get(&key).and_then(Weak::upgrade) {
                Some(b) => b,
                None => {
                    let b = Arc::new(Bindings::from_store(program, &store)?);
                    cache.entries.insert(key.clone(), Arc::downgrade(&b));
                    b
                }
            };
            let mut player = Player::bound(bindings)?;
            if let Some(old) = current {
                player.continue_tokens(&old.player);
            }
            player.advance(0.)?;
            player.solve()?;
            let render = RenderPoseHistory::new(&player);
            Ok(RuntimeAnimator {
                player,
                playback: Playback::Fixed,
                events: Vec::new(),
                intent: Motion::default(),
                actual: Motion::default(),
                solved: 1,
                last_solved_tick: 0,
                error: None,
                version,
                dependencies: key.2,
                render,
                mixed_pose: None,
                ragdoll_active: false,
                event_origin: None,
                event_probe: None,
                max_bone_lod: u8::MAX,
                crowd_share_allowed: false,
                step_decision: AnimationLodDecision {
                    stride: 1,
                    max_bone_lod: u8::MAX,
                    allow_crowd_share: false,
                    screen_height: 1.0,
                    in_frustum: true,
                },
                step_captured_origin: false,
                step_before_root: None,
                step_after_root: None,
                step_needs_socket: false,
                step_critical: false,
                step_should_solve: false,
                step_solved_delta: 0,
                step_event_solves_delta: 0,
                step_bones_delta: 0,
                step_tracks_delta: 0,
                pending_curve_outputs: None,
            })
        };
        match make() {
            Ok(mut bound) => {
                let mut ec = commands.entity(entity);
                ec.remove::<AnimationDiagnostic>();
                if !bound.player.program().source.curve_bindings.is_empty() {
                    let outputs = CurveOutputs::evaluate(
                        bound.player.curves(),
                        &bound.player.program().source.curve_bindings,
                    );
                    for (name, value) in &outputs.parameters {
                        let _ = bound.player.set(name, Value::Float(*value));
                    }
                    for (name, weight) in &outputs.ik_weights {
                        bound.player.set_ik_weight(name, *weight);
                    }
                    if !outputs.morphs.is_empty() {
                        bound.player.apply_curve_morphs(&outputs.morphs);
                    }
                    ec.insert((bound, outputs));
                } else {
                    ec.remove::<CurveOutputs>().insert(bound);
                }
            }
            Err(e) if error.is_none_or(|d| d.0 != e.0) => {
                commands.entity(entity).insert(AnimationDiagnostic(e.0));
            }
            Err(_) => {}
        }
    }
}

fn actor_advance_phase(
    entity: Entity,
    cfg: &CharacterAnimator,
    actor: &mut RuntimeAnimator,
    mut root: Option<&mut Pose>,
    physics: &CharacterPhysics,
) {
    actor.restore_animation();
    actor.error = None;
    actor.step_solved_delta = 0;
    actor.step_event_solves_delta = 0;
    actor.step_bones_delta = 0;
    actor.step_tracks_delta = 0;
    actor.step_needs_socket = false;
    actor.step_should_solve = false;
    actor.step_critical = false;
    let captured_origin = if actor.player.may_emit_socket_event() {
        if let Some(origin) = &mut actor.event_origin {
            origin.capture(&actor.player);
        } else {
            actor.event_origin = actor.player.event_origin();
        }
        actor.event_origin.is_some()
    } else {
        false
    };
    actor.step_captured_origin = captured_origin;
    let before = root.as_deref().copied();
    actor.step_before_root = before;
    let intent = match actor.player.advance(FixedClock::STEP) {
        Ok(v) => v,
        Err(e) => {
            if let Some(origin) = &mut actor.event_origin {
                origin.clear_history();
            }
            actor.error = Some(e.0);
            actor.step_after_root = before;
            return;
        }
    };
    actor.intent = intent;
    actor.actual = Motion::default();
    if cfg.root_motion
        && let Some(root) = root.as_mut()
        && intent != Motion::default()
    {
        let start = **root;
        let mut next = start;
        physics
            .0
            .move_root(entity, &mut next, intent, FixedClock::STEP);
        if !next.valid() {
            actor.error = Some("controller returned an invalid pose".into());
            next = start;
        }
        if start != next {
            **root = next;
        }
        let [x, y, z] = start.rotation;
        let orientation = Quat::from_euler(EulerRot::XYZEx, x, y, z);
        let displacement = Vec3::from(next.translation) - Vec3::from(start.translation);
        let [x, y, z] = next.rotation;
        let rotated = orientation.inverse() * Quat::from_euler(EulerRot::XYZEx, x, y, z);
        actor.actual = Motion {
            translation: (orientation.inverse() * displacement).to_array(),
            yaw: rotated.to_euler(EulerRot::YXZ).0,
        };
    }
    actor.step_after_root = root.as_deref().copied();
    let needs_socket = captured_origin
        && actor.player.events.iter().any(|ev| {
            actor.player.program().source.clips[ev.clip].events[ev.notify]
                .socket
                .is_some()
        });
    actor.step_needs_socket = needs_socket;
    if !needs_socket
        && let Some(origin) = &mut actor.event_origin
    {
        origin.clear_history();
    }
}

#[allow(clippy::too_many_arguments)]
fn actor_compute_lod_and_due(
    cfg: &CharacterAnimator,
    actor: &mut RuntimeAnimator,
    visible: Option<&Visibility>,
    bounds: Option<&WorldBounds>,
    lod_policy: Option<&AnimationLodPolicy>,
    hidden_stride: u32,
    tick: u64,
    final_tick: u64,
) -> (bool, bool) {
    let hidden = visible.is_some_and(|v| !v.0);
    let needs_socket = actor.step_needs_socket;
    // Also evaluate the exit tick so a zero visual quota never freezes the
    // last pre-release sample underneath a fading physical pose.
    let critical =
        needs_socket || cfg.critical || actor.ragdoll_active || actor.mixed_pose.is_some();
    let (center, radius) = match (bounds, actor.step_after_root) {
        (Some(b), _) => (b.center, b.radius.max(0.5)),
        (None, Some(p)) => (Vec3::from_array(p.translation), 1.0),
        (None, None) => (Vec3::ZERO, 1.0),
    };
    let decision = match lod_policy {
        Some(policy) => policy.evaluate(center, radius, hidden, critical, needs_socket),
        None => AnimationLodDecision {
            stride: 1,
            max_bone_lod: u8::MAX,
            allow_crowd_share: false,
            screen_height: 1.0,
            in_frustum: true,
        },
    };
    actor.step_decision = decision;
    actor.step_critical = critical;
    actor.max_bone_lod = if critical {
        u8::MAX
    } else {
        decision.max_bone_lod
    };
    actor.crowd_share_allowed =
        decision.allow_crowd_share && !critical && actor.player.can_crowd_share();
    let stride = cfg
        .stride
        .max(decision.stride)
        .max(if hidden { hidden_stride } else { 1 })
        .max(1) as u64;
    let pending_inertial = !hidden && actor.player.has_pending_inertial_transition();
    let due = tick == final_tick
        && (tick.saturating_sub(actor.last_solved_tick) >= stride || pending_inertial);
    (critical, due)
}

#[allow(clippy::too_many_arguments)]
fn actor_solve_and_events_phase(
    instance: WorldInstanceId,
    tick: u64,
    entity: Entity,
    cfg: &CharacterAnimator,
    actor: &mut RuntimeAnimator,
    physics: &CharacterPhysics,
    feet: Option<&FootPlacement>,
    curve_outputs: Option<&mut CurveOutputs>,
) {
    if actor.error.is_some() {
        return;
    }
    let before = actor.step_before_root;
    let after = actor.step_after_root;
    let model = after.map_or(Mat4::IDENTITY, |r| Mat4::from(r.affine()));
    let needs_socket = actor.step_needs_socket;
    if actor.step_should_solve {
        actor.player.set_max_bone_lod(actor.max_bone_lod);
        if let Err(e) = actor.solve(entity, model, physics, feet) {
            if let Some(origin) = &mut actor.event_origin {
                origin.clear_history();
            }
            actor.error = Some(e.0);
            return;
        }
        evaluate_curve_outputs_in_place(actor, curve_outputs);
        actor.last_solved_tick = tick;
        actor.step_solved_delta = 1;
        actor.step_bones_delta = actor.player.globals().len();
        actor.step_tracks_delta = actor.player.sampled_tracks();
    }
    actor.render.record_fixed_step(&actor.player, before, after);
    let mut sampled: Option<(f32, Mat4)> = None;
    for ev in &actor.player.events {
        let notify = &actor.player.program().source.clips[ev.clip].events[ev.notify];
        let socket = if let Some(name) = notify.socket.as_deref()
            && needs_socket
            && let Some(origin) = actor.event_origin.as_ref()
        {
            let time = ev.offset.clamp(0., FixedClock::STEP);
            if sampled.is_none_or(|(at, _)| at != time) {
                let result = actor
                    .player
                    .reset_probe(&mut actor.event_probe, origin, time)
                    .and_then(|delta| {
                        let at = match (before, after) {
                            (Some(start), Some(end))
                                if cfg.root_motion && actor.error.is_none() =>
                            {
                                physics.0.root_at(
                                    entity,
                                    start,
                                    end,
                                    delta,
                                    time / FixedClock::STEP,
                                )
                            }
                            _ => model,
                        };
                        let probe = actor.event_probe.as_deref_mut().unwrap();
                        probe.set_max_bone_lod(u8::MAX);
                        probe.solve_on(at, &|p| physics.0.ground(entity, p))?;
                        if let Some(feet) = feet
                            && !probe.has_ground_node()
                        {
                            probe.place_feet(entity, at, physics.0.as_ref(), feet)?;
                        }
                        Ok((time, at))
                    });
                match result {
                    Ok(sample) => {
                        actor.step_event_solves_delta += 1;
                        sampled = Some(sample);
                    }
                    Err(e) => {
                        actor.error = Some(e.0);
                        sampled = None;
                    }
                }
            }
            sampled.and_then(|(_, at)| {
                actor
                    .event_probe
                    .as_deref()
                    .and_then(|probe| probe.socket(name))
                    .map(|m| at * m)
            })
        } else {
            None
        };
        actor.events.push(AnimationEvent {
            world: instance,
            actor: entity,
            tick,
            graph_version: actor.version,
            event: ev.clone(),
            socket,
        });
    }
    if needs_socket {
        if let Some(origin) = &mut actor.event_origin {
            origin.clear_history();
        }
        if let Some(probe) = &mut actor.event_probe {
            probe.clear_shared_history();
        }
    }
}

/// Keep the query cache, but release all ECS borrows between simulation phases.
pub(crate) type CharacterSystems = SystemState<Characters<'static, 'static>>;

#[derive(crate::ecs::system::SystemParam)]
#[allow(clippy::type_complexity)]
pub(crate) struct Characters<'w, 's> {
    frame: Res<'w, FixedFrame>,
    clock: Res<'w, FixedClock>,
    physics: Res<'w, CharacterPhysics>,
    budget: ResMut<'w, AnimationBudget>,
    lod_policy: Option<Res<'w, AnimationLodPolicy>>,
    parallel_cfg: Option<Res<'w, AnimationParallelConfig>>,
    inspection: Option<ResMut<'w, PlayInspection>>,
    commands: Commands<'w, 's>,
    actors: Query<
        'w,
        's,
        (
            Entity,
            &'static CharacterAnimator,
            &'static mut RuntimeAnimator,
            Option<&'static mut Pose>,
            Option<&'static Visibility>,
            Option<&'static FootPlacement>,
            Option<&'static mut CurveOutputs>,
            Option<&'static WorldBounds>,
        ),
    >,
}

impl Characters<'_, '_> {
    pub(crate) fn begin_frame(&mut self, final_tick: u64) {
        if let Some(inspection) = self.inspection.as_deref_mut()
            && inspection.0.as_ref().is_some_and(|r| {
                final_tick > r.until
                    || !self
                        .actors
                        .get(r.entity)
                        .is_ok_and(|(_, _, a, ..)| r.matches(a))
            })
        {
            inspection.0 = None;
        }
        self.budget.solved = 0;
        self.budget.event_solves = 0;
        self.budget.tracks = 0;
        self.budget.bones = 0;
        // Frame-driven samples retain their display-frame timestamp, including
        // frames with no simulation step. Later fixed hooks can submit new poses.
        self.publish_driven(final_tick, true);
    }

    fn publish_driven(&mut self, tick: u64, clear_events: bool) {
        let mut count = self.actors.iter().len();
        self.budget.active = count;
        for (entity, _, mut actor, root, _, _, mut curve_outputs, _) in &mut self.actors {
            if clear_events {
                actor.events.clear();
            }
            if !actor.is_driven() {
                continue;
            }
            count -= 1;
            if actor.playback != Playback::Pending {
                continue;
            }
            let actor = &mut *actor;
            actor.playback = Playback::Held;
            actor.solved += 1;
            actor.last_solved_tick = tick;
            actor
                .render
                .invalidate(&actor.player, root.as_deref().copied());
            apply_solved_curve_outputs(
                entity,
                actor,
                curve_outputs.as_deref_mut(),
                &mut self.commands,
            );
            self.budget.solved += 1;
            self.budget.bones += actor.player.globals().len();
            self.budget.tracks += actor.player.sampled_tracks();
            for ev in &actor.player.events {
                let notify = &actor.player.program().source.clips[ev.clip].events[ev.notify];
                let socket = notify
                    .socket
                    .as_deref()
                    .and_then(|name| actor.player.socket(name))
                    .map(|m| root.as_ref().map_or(m, |r| Mat4::from(r.affine()) * m));
                actor.events.push(AnimationEvent {
                    world: self.frame.instance,
                    actor: entity,
                    graph_version: actor.version,
                    tick,
                    event: ev.clone(),
                    socket,
                });
            }
            if let Some(r) = self
                .inspection
                .as_deref_mut()
                .and_then(|i| i.0.as_mut())
                .filter(|r| r.entity == entity)
            {
                r.capture(actor, tick);
            }
        }
        self.budget.fixed_actors = count;
    }

    fn parallel(&self) -> bool {
        let settings = self.parallel_cfg.as_deref().copied().unwrap_or_default();
        settings.enabled && self.budget.fixed_actors >= settings.min_actors
    }

    pub(crate) fn step(mut self, final_tick: u64) {
        let tick = self.clock.tick;
        self.publish_driven(tick, false);
        let count = self.budget.fixed_actors;
        let use_parallel = self.parallel();
        let mut actors = self.actors;
        let mut commands = self.commands;
        let mut budget = self.budget;
        let hidden_stride = budget.hidden_stride;
        let max_visual_solves = budget.max_visual_solves;
        let budget_cursor = budget.cursor;
        // Only the last step is eligible for ordinary visual solves. Critical
        // poses and event sampling run on every step without using this quota.
        let mut remaining = max_visual_solves;
        let instance_id = self.frame.instance;
        let lod_ref = self.lod_policy.as_deref();
        let physics_ref = &*self.physics;

        if use_parallel {
            if max_visual_solves == usize::MAX {
                // Unlimited visual solve quota: advance + LOD + solve + socket probes
                // run in one embarrassingly parallel pass over all non-driven actors.
                actors.par_iter_mut().for_each(
                    |(entity, cfg, mut actor, mut root, visible, feet, mut curve_outputs, bounds)| {
                        let actor = &mut *actor;
                        if actor.is_driven() {
                            return;
                        }
                        actor_advance_phase(entity, cfg, actor, root.as_deref_mut(), physics_ref);
                        if actor.error.is_some() {
                            return;
                        }
                        let (critical, due) = actor_compute_lod_and_due(
                            cfg,
                            actor,
                            visible,
                            bounds,
                            lod_ref,
                            hidden_stride,
                            tick,
                            final_tick,
                        );
                        actor.step_should_solve = critical || due;
                        actor_solve_and_events_phase(
                            instance_id,
                            tick,
                            entity,
                            cfg,
                            actor,
                            physics_ref,
                            feet,
                            curve_outputs.as_deref_mut(),
                        );
                    },
                );
            } else {
                // Finite quota: parallel advance -> deterministic quota assignment -> parallel solve.
                actors.par_iter_mut().for_each(|(entity, cfg, mut actor, mut root, ..)| {
                    let actor = &mut *actor;
                    if actor.is_driven() {
                        return;
                    }
                    actor_advance_phase(entity, cfg, actor, root.as_deref_mut(), physics_ref);
                });
                for (index, (_, cfg, mut actor, _, visible, _, _, bounds)) in actors
                    .iter_mut()
                    .filter(|(_, _, actor, ..)| !actor.is_driven())
                    .enumerate()
                {
                    let actor = &mut *actor;
                    if actor.error.is_some() {
                        continue;
                    }
                    let (critical, due) = actor_compute_lod_and_due(
                        cfg,
                        actor,
                        visible,
                        bounds,
                        lod_ref,
                        hidden_stride,
                        tick,
                        final_tick,
                    );
                    let eligible = (index + count - budget_cursor.min(count)) % count
                        < max_visual_solves;
                    let should_solve = critical || (due && remaining > 0 && eligible);
                    actor.step_should_solve = should_solve;
                    if should_solve && !critical {
                        remaining = remaining.saturating_sub(1);
                    }
                }
                actors.par_iter_mut().for_each(
                    |(entity, cfg, mut actor, _, _, feet, mut curve_outputs, _)| {
                        let actor = &mut *actor;
                        if actor.is_driven() {
                            return;
                        }
                        actor_solve_and_events_phase(
                            instance_id,
                            tick,
                            entity,
                            cfg,
                            actor,
                            physics_ref,
                            feet,
                            curve_outputs.as_deref_mut(),
                        );
                    },
                );
            }
            for (entity, _, mut actor, ..) in &mut actors {
                let actor = &mut *actor;
                if actor.is_driven() {
                    continue;
                }
                budget.solved += actor.step_solved_delta;
                budget.event_solves += actor.step_event_solves_delta;
                budget.bones += actor.step_bones_delta;
                budget.tracks += actor.step_tracks_delta;
                if let Some(comp) = actor.pending_curve_outputs.take() {
                    commands.entity(entity).insert(comp);
                }
            }
        } else {
            for (
                index,
                (entity, cfg, mut actor, mut root, visible, feet, mut curve_outputs, bounds),
            ) in actors
                .iter_mut()
                .filter(|(_, _, actor, ..)| !actor.is_driven())
                .enumerate()
            {
                let actor = &mut *actor;
                actor_advance_phase(entity, cfg, actor, root.as_deref_mut(), physics_ref);
                if actor.error.is_some() {
                    continue;
                }
                let (critical, due) = actor_compute_lod_and_due(
                    cfg,
                    actor,
                    visible,
                    bounds,
                    lod_ref,
                    hidden_stride,
                    tick,
                    final_tick,
                );
                let eligible =
                    (index + count - budget_cursor.min(count)) % count < max_visual_solves;
                let should_solve = critical || (due && remaining > 0 && eligible);
                actor.step_should_solve = should_solve;
                if should_solve && !critical {
                    remaining = remaining.saturating_sub(1);
                }
                actor_solve_and_events_phase(
                    instance_id,
                    tick,
                    entity,
                    cfg,
                    actor,
                    physics_ref,
                    feet,
                    curve_outputs.as_deref_mut(),
                );
                budget.solved += actor.step_solved_delta;
                budget.event_solves += actor.step_event_solves_delta;
                budget.bones += actor.step_bones_delta;
                budget.tracks += actor.step_tracks_delta;
                if let Some(comp) = actor.pending_curve_outputs.take() {
                    commands.entity(entity).insert(comp);
                }
            }
        }
        if let Some(r) = self.inspection.as_deref_mut().and_then(|i| i.0.as_mut())
            && let Ok((_, _, actor, ..)) = actors.get(r.entity)
            && r.matches(actor)
            && !actor.is_driven()
            && actor.error.is_none()
        {
            r.capture(actor, tick);
        }
        if tick == final_tick && count > 0 {
            budget.cursor = (budget.cursor + budget.max_visual_solves.min(count)) % count;
        }
    }

    pub(crate) fn finish_frame(mut self) {
        let interpolated = self.clock.is_interpolated();
        let alpha = self.clock.render_alpha();
        let update = |actor: &mut RuntimeAnimator, root: Option<Pose>| {
            if actor.is_driven() {
                return;
            }
            if let Err(e) =
                actor
                    .render
                    .update_render_pose(&actor.player, root, interpolated, alpha)
            {
                actor.error = Some(e.0);
            }
        };
        if self.parallel() {
            self.actors
                .par_iter_mut()
                .for_each(|(_, _, mut actor, root, ..)| {
                    update(&mut actor, root.as_deref().copied());
                });
        } else {
            for (_, _, mut actor, root, ..) in &mut self.actors {
                update(&mut actor, root.as_deref().copied());
            }
        }
    }
}

pub(crate) fn attach_sockets(
    frame: Res<FixedFrame>,
    actors: Query<&RuntimeAnimator>,
    activity: Activity,
    mut parts: Query<(Entity, &Parent, &SocketBinding, &mut Pose)>,
) {
    if !frame.playing {
        return;
    }
    for (entity, parent, cfg, mut root) in &mut parts {
        if !activity.active(entity) {
            continue;
        }
        let Ok(actor) = actors.get(parent.parent()) else {
            continue;
        };
        let Some(m) = actor.render_socket(&cfg.socket) else {
            continue;
        };
        let (scale, q, translation) = m.to_scale_rotation_translation();
        let (x, y, z) = q.to_euler(EulerRot::XYZEx);
        let next = Pose {
            translation: translation.into(),
            rotation: [x, y, z],
            scale: scale.into(),
        };
        if next.valid() && *root != next {
            *root = next;
        }
    }
}

pub fn inspect_world(ecs: &mut EcsWorld) -> serde_json::Value {
    inspect_actor(ecs, None)
}

pub fn inspect_actor(ecs: &mut EcsWorld, focus: Option<&str>) -> serde_json::Value {
    let budget = ecs.get_resource::<AnimationBudget>().map(|b| {
        serde_json::json!({
            "max_visual_solves": (b.max_visual_solves != usize::MAX).then_some(b.max_visual_solves),
            "hidden_stride": b.hidden_stride, "active": b.active, "solved": b.solved,
            "event_solves": b.event_solves, "bones": b.bones, "tracks": b.tracks,
        })
    });
    let tick = ecs
        .get_resource::<FixedClock>()
        .map_or(0, |clock| clock.tick);
    let mut previous = ecs
        .get_resource_mut::<PlayInspection>()
        .and_then(|mut state| state.0.take());
    let mut next = None;
    let mut q = ecs.query::<(
        Entity,
        Option<&Name>,
        &CharacterAnimator,
        Option<&RuntimeAnimator>,
        Option<&AnimationDiagnostic>,
    )>();
    let mut result = Vec::new();
    for (e, name, cfg, actor, error) in q.iter(ecs) {
        let id = e.to_bits().to_string();
        let selected = focus.map_or(result.is_empty(), |focus| focus == id);
        let mut item = serde_json::json!({
            "entity": id, "name": name.map_or("", |n| n.0.as_str()),
            "graph":cfg.graph, "error":error.map(|d|&d.0), "snapshot": null
        });
        if selected {
            item["budget"] = budget.clone().unwrap_or_default();
        }
        if let Some(actor) = actor {
            let history = previous
                .take_if(|r| r.entity == e && r.matches(actor))
                .map(|r| r.frames)
                .unwrap_or_default();
            item["history"] = serde_json::Value::Array(history);
            if selected {
                next = Some(Recording {
                    entity: e,
                    binding: Arc::downgrade(&actor.player.bindings),
                    until: tick.saturating_add(24),
                    frames: Vec::new(),
                });
            }
            if selected || focus.is_none() {
                item["snapshot"] = actor.snapshot(tick, false);
            }
        }
        result.push(item);
    }
    if next.is_some() {
        ecs.insert_resource(PlayInspection(next));
    }
    serde_json::Value::Array(result)
}

/// Cache the *displayed* mesh's joint mapping, not the requested LOD's mapping.
#[derive(Component)]
pub(crate) struct BoundSkin {
    source: Weak<Bindings>,
    mesh: AssetUid,
    version: u64,
    skin: usize,
    joints: Option<Vec<usize>>,
    revision: (u64, u64, u64, u64),
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn commit_palettes(
    store: Res<AssetStore>,
    actors: Query<&RuntimeAnimator>,
    activity: Activity,
    lod_policy: Option<Res<AnimationLodPolicy>>,
    mut crowd_pool: Option<ResMut<CrowdPosePool>>,
    parallel_cfg: Option<Res<AnimationParallelConfig>>,
    mut draws: Query<
        (
            Entity,
            Option<&Parent>,
            Option<&SkinPart>,
            Option<&mut MeshBinding>,
            Option<&mut BoundSkin>,
            Option<&mut SkinPose>,
            Option<&mut MorphWeights>,
        ),
        Or<(
            With<RuntimeAnimator>,
            With<SkinPart>,
            With<BoundSkin>,
            With<MorphWeights>,
        )>,
    >,
    mut commands: Commands,
) {
    if let Some(pool) = crowd_pool.as_deref_mut() {
        pool.begin_frame();
    }
    let phase_buckets = lod_policy
        .as_deref()
        .map_or(16, |p| p.crowd_phase_buckets.max(1));
    let parallel_settings = parallel_cfg.as_deref().copied().unwrap_or_default();
    let draw_count = draws.iter().len();
    let use_parallel = parallel_settings.enabled && draw_count >= parallel_settings.min_actors;

    // Check if we can run the steady-state parallel palette update when no actor needs
    // structural changes, morph updates, OR crowd pooling on this frame.
    let mut all_steady_non_crowd = use_parallel;
    if all_steady_non_crowd {
        for (e, parent, part, binding, cached, pose, morph) in &draws {
            if morph.is_some() {
                all_steady_non_crowd = false;
                break;
            }
            let actor = if activity.active(e) {
                actors.get(e).ok().or_else(|| {
                    let source = parent?.parent();
                    (part.is_some() && activity.active(source))
                        .then(|| actors.get(source).ok())
                        .flatten()
                })
            } else {
                None
            };
            let Some(actor) = actor else {
                if cached.is_some() {
                    all_steady_non_crowd = false;
                    break;
                }
                continue;
            };
            if actor.crowd_share_allowed {
                all_steady_non_crowd = false;
                break;
            }
            let Some((uid, version, mesh)) = binding
                .and_then(|b| b.mesh_uid())
                .and_then(|uid| store.get_mesh_by_uid(uid).map(|(v, m)| (uid, v, m)))
                .filter(|(_, _, m)| m.binding.is_some())
            else {
                if cached.is_some() {
                    all_steady_non_crowd = false;
                    break;
                }
                continue;
            };
            if mesh.morph_targets.is_some() {
                all_steady_non_crowd = false;
                break;
            }
            let skin = part.map_or(0, |s| s.skin as usize);
            let key = Arc::downgrade(&actor.player.bindings);
            let valid = cached.is_some_and(|m| {
                m.mesh == uid && m.version == version && m.skin == skin && m.source.ptr_eq(&key)
            });
            if !valid || pose.is_none() {
                all_steady_non_crowd = false;
                break;
            }
        }
    }
    if all_steady_non_crowd {
        let store_ref = &*store;
        let actors_ref = &actors;
        draws
            .par_iter_mut()
            .for_each(|(e, parent, part, mut binding, mut cached, mut pose, _)| {
                if !activity.active(e) {
                    return;
                }
                let actor = actors_ref.get(e).ok().or_else(|| {
                    let source = parent?.parent();
                    (part.is_some() && activity.active(source))
                        .then(|| actors_ref.get(source).ok())
                        .flatten()
                });
                let Some(actor) = actor else { return };
                let Some(b) = binding.as_deref_mut() else {
                    return;
                };
                let Some(uid) = b.mesh_uid() else { return };
                let Some((_, mesh)) = store_ref.get_mesh_by_uid(uid) else {
                    return;
                };
                let Some(mesh_binding) = mesh.binding.as_ref() else {
                    return;
                };
                let Some(entry) = cached.as_deref_mut() else {
                    return;
                };
                let revision = actor.render_revision();
                if revision == entry.revision && b.1.is_some() {
                    return;
                }
                entry.revision = revision;
                let Some(mapping) = entry.joints.as_ref() else {
                    return;
                };
                let skin = part.map_or(0, |s| s.skin as usize);
                let globals = actor.render_globals();
                let palette: Arc<[Mat4]> = mapping
                    .iter()
                    .zip(&mesh_binding.rig.skins[skin].inverse)
                    .map(|(&j, inv)| globals[j] * Mat4::from_cols_array(inv))
                    .collect();
                let skin_pose = SkinPose(palette);
                if let Some(existing) = pose.as_deref_mut() {
                    if *existing != skin_pose {
                        *existing = skin_pose;
                    }
                    let shared = SkinPose::clone(existing);
                    if b.1
                        .as_ref()
                        .is_none_or(|cur| !Arc::ptr_eq(&cur.0, &shared.0))
                    {
                        b.1 = Some(shared);
                    }
                }
            });
        return;
    }

    for (e, parent, part, mut binding, mut cached, pose, morph) in &mut draws {
        // Streaming can deactivate either side after character simulation.
        let actor = if activity.active(e) {
            actors.get(e).ok().or_else(|| {
                let source = parent?.parent();
                (part.is_some() && activity.active(source))
                    .then(|| actors.get(source).ok())
                    .flatten()
            })
        } else {
            None
        };
        let Some(actor) = actor else {
            if cached.is_some() || morph.is_some() {
                commands
                    .entity(e)
                    .remove::<(BoundSkin, SkinPose, MorphWeights)>();
                if let Some(b) = binding.as_mut() {
                    b.1 = None;
                }
            }
            continue;
        };
        let displayed = binding
            .as_ref()
            .and_then(|b| b.mesh_uid())
            .and_then(|uid| store.get_mesh_by_uid(uid).map(|(v, m)| (uid, v, m)));
        let Some((uid, version, mesh)) =
            displayed.filter(|(_, _, m)| m.binding.is_some() || m.morph_targets.is_some())
        else {
            if cached.is_some() || morph.is_some() {
                commands
                    .entity(e)
                    .remove::<(BoundSkin, SkinPose, MorphWeights)>();
                if let Some(b) = binding.as_mut() {
                    b.1 = None;
                }
            }
            continue;
        };

        // Always synchronize morph weights by target name for the currently displayed mesh LOD.
        let next_morph = mesh
            .morph_targets
            .as_ref()
            .and_then(|targets| actor.player.resolve_morphs(targets));
        match (morph, next_morph) {
            (Some(mut existing), Some(next)) => {
                if *existing != next {
                    *existing = next;
                }
            }
            (None, Some(next)) => {
                commands.entity(e).insert(next);
            }
            (Some(_), None) => {
                commands.entity(e).remove::<MorphWeights>();
            }
            (None, None) => {}
        }

        let Some(mesh_binding) = mesh.binding.as_ref() else {
            if cached.is_some() {
                commands.entity(e).remove::<(BoundSkin, SkinPose)>();
                if let Some(b) = binding.as_mut() {
                    b.1 = None;
                }
            }
            continue;
        };
        let b = binding.as_mut().unwrap();
        let rig = &mesh_binding.rig;
        let skin = part.map_or(0, |s| s.skin as usize);
        let player = &actor.player;
        let key = Arc::downgrade(&player.bindings);
        let revision = actor.render_revision();
        let use_crowd = actor.crowd_share_allowed && crowd_pool.is_some();
        let valid = cached.as_ref().is_some_and(|m| {
            m.mesh == uid && m.version == version && m.skin == skin && m.source.ptr_eq(&key)
        });
        let mut new_mapping = Vec::new();
        let mapping = if valid {
            let entry = cached.as_deref_mut().unwrap();
            if !use_crowd && revision == entry.revision && pose.is_some() && b.1.is_some() {
                continue;
            }
            entry.revision = revision;
            let Some(joints) = entry.joints.as_ref() else {
                continue;
            };
            joints
        } else {
            match player.skeleton().remap(rig, skin) {
                Ok(joints) => new_mapping = joints,
                Err(err) => {
                    if b.1.is_some() {
                        b.1 = None;
                    }
                    if pose.is_some() {
                        commands.entity(e).remove::<SkinPose>();
                    }
                    // Remember a rejected revision so a bad LOD reports once.
                    commands.entity(e).insert(BoundSkin {
                        source: key,
                        mesh: uid,
                        version,
                        skin,
                        joints: None,
                        revision,
                    });
                    log::warn!("animation skin mismatch on {e:?}: {err}");
                    continue;
                }
            }
            &new_mapping
        };
        let globals = actor.render_globals();
        let palette: Arc<[Mat4]> = if use_crowd
            && let Some(pool) = crowd_pool.as_deref_mut()
        {
            let crowd_key = CrowdPoseKey {
                graph: player.program().source.uid,
                mesh: uid,
                skin,
                state_hash: player.crowd_state_hash(),
                phase_bucket: CrowdPosePool::quantize_phase(player.crowd_phase(), phase_buckets),
                max_bone_lod: actor.max_bone_lod,
            };
            pool.get_or_insert(crowd_key, || {
                mapping
                    .iter()
                    .zip(&rig.skins[skin].inverse)
                    .map(|(&j, inv)| globals[j] * Mat4::from_cols_array(inv))
                    .collect()
            })
        } else {
            mapping
                .iter()
                .zip(&rig.skins[skin].inverse)
                .map(|(&j, inv)| globals[j] * Mat4::from_cols_array(inv))
                .collect()
        };
        let skin_pose = SkinPose(palette);
        let shared = match pose {
            Some(mut existing) => {
                if !Arc::ptr_eq(&existing.0, &skin_pose.0) && *existing != skin_pose
                    || (use_crowd && !Arc::ptr_eq(&existing.0, &skin_pose.0))
                {
                    *existing = skin_pose;
                }
                SkinPose::clone(&existing)
            }
            None => {
                commands.entity(e).insert(skin_pose.clone());
                skin_pose
            }
        };
        if b.1
            .as_ref()
            .is_none_or(|cur| !Arc::ptr_eq(&cur.0, &shared.0))
        {
            b.1 = Some(shared);
        }
        if !valid {
            commands.entity(e).insert(BoundSkin {
                source: key,
                mesh: uid,
                version,
                skin,
                joints: Some(new_mapping),
                revision,
            });
        }
    }
}
