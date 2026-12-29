//! Scene ownership, fixed-step simulation and mesh attachment systems.
use super::{CharacterPhysics, Event, FootPlacement, Motion, Player, player::Bindings};
use crate::{
    application::SimulationTime,
    ecs::{
        Commands, Component, EcsWorld, Entity, Or, Query, Res, ResMut, Resource, With,
        WorldInstanceId, system::Local,
    },
    fileloader::{
        ecs_asset::FalxComponent,
        uid::{AssetUid, ResourceKind},
    },
    foundation::{Error, Result, Transform},
    render::skinning::SkinPose,
    scene::{
        AssetStore, LocalTransform, Name, Parent, Visibility,
        streaming::{demand::Activity, lod_cut::MeshBinding},
    },
};
use glam::{EulerRot, Mat4, Vec3};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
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
}

#[derive(Component, FalxComponent, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[falx(
    key = "falx.socket_binding",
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

#[derive(Resource)]
pub(crate) struct CharacterFrame {
    pub instance: WorldInstanceId,
    pub playing: bool,
}

#[derive(Resource, Default)]
pub struct AnimationClock {
    pub tick: u64,
    remainder: f64,
}

impl AnimationClock {
    pub const STEP: f32 = 1. / 60.;
    fn consume(&mut self, dt: f32) -> u64 {
        if !dt.is_finite() || dt <= 0. {
            return 0;
        }
        self.remainder += f64::from(dt);
        let count = (self.remainder * 60. + 1e-7).floor();
        self.remainder = (self.remainder - count / 60.).max(0.);
        // Cap catch-up after suspension. Never emit an unlimited burst of events.
        let count = (count as u64).min(8);
        self.tick += count;
        count
    }
}

#[derive(Resource)]
pub struct AnimationBudget {
    pub max_visual_solves: usize,
    pub hidden_stride: u32,
    pub active: usize,
    pub solved: usize,
    pub tracks: usize,
    pub bones: usize,
    cursor: usize,
}

impl Default for AnimationBudget {
    fn default() -> Self {
        Self {
            max_visual_solves: usize::MAX,
            hidden_stride: 6,
            active: 0,
            solved: 0,
            tracks: 0,
            bones: 0,
            cursor: 0,
        }
    }
}

pub(crate) fn init(ecs: &mut EcsWorld) {
    ecs.init_resource::<AnimationClock>();
    ecs.init_resource::<AnimationBudget>();
    ecs.init_resource::<CharacterPhysics>();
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

/// Event ownership follows the entity generation and its bound asset revisions.
/// Gameplay consumes these after the fixed-step batch, before the next update.
#[derive(Component)]
pub struct RuntimeAnimator {
    pub player: Player,
    pub events: Vec<AnimationEvent>,
    pub intent: Motion,
    pub actual: Motion,
    pub solved: u64,
    pub last_solved_tick: u64,
    pub error: Option<String>,
    version: u64,
    dependencies: Vec<(AssetUid, ResourceKind, u64)>,
}

impl RuntimeAnimator {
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
        self.player.solve()?;
        if let Some(feet) = feet {
            self.player
                .place_feet(entity, model, physics.0.as_ref(), feet)?;
        }
        self.solved += 1;
        Ok(())
    }

    fn snapshot(&self) -> serde_json::Value {
        let mut v = self.player.snapshot();
        v["version"] = self.version.into();
        v["solved"] = self.solved.into();
        v["error"] = serde_json::json!(self.error);
        v["intent"] = serde_json::json!(self.intent);
        v["actual"] = serde_json::json!(self.actual);
        v["last_solved_tick"] = self.last_solved_tick.into();
        v["events"] = serde_json::Value::Array(
            self.events
                .iter()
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
                    .remove::<(RuntimeAnimator, AnimationDiagnostic)>();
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
        let deps = program
            .assets()
            .map(|(uid, kind)| store.resident_version(kind, uid).map(|v| (uid, kind, v)))
            .collect::<Option<Vec<_>>>();
        let Some(deps) = deps else { continue };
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
            Ok(RuntimeAnimator {
                player,
                events: Vec::new(),
                intent: Motion::default(),
                actual: Motion::default(),
                solved: 1,
                last_solved_tick: 0,
                error: None,
                version,
                dependencies: key.2,
            })
        };
        match make() {
            Ok(bound) => {
                commands
                    .entity(entity)
                    .remove::<AnimationDiagnostic>()
                    .insert(bound);
            }
            Err(e) if error.is_none_or(|d| d.0 != e.0) => {
                commands.entity(entity).insert(AnimationDiagnostic(e.0));
            }
            Err(_) => {}
        }
    }
}

#[allow(clippy::type_complexity, clippy::too_many_arguments)]
pub(crate) fn step_characters(
    frame: Res<CharacterFrame>,
    time: Res<SimulationTime>,
    mut clock: ResMut<AnimationClock>,
    physics: Res<CharacterPhysics>,
    mut budget: ResMut<AnimationBudget>,
    mut actors: Query<(
        Entity,
        &CharacterAnimator,
        &mut RuntimeAnimator,
        Option<&mut LocalTransform>,
        Option<&Visibility>,
        Option<&FootPlacement>,
    )>,
) {
    let steps = if frame.playing {
        clock.consume(time.0)
    } else {
        0
    };
    let count = actors.iter().len();
    budget.active = count;
    budget.solved = 0;
    budget.tracks = 0;
    budget.bones = 0;
    let mut remaining = budget.max_visual_solves;
    for (_, _, mut actor, ..) in &mut actors {
        actor.events.clear();
    }
    for tick in (clock.tick - steps + 1)..=clock.tick {
        for (index, (entity, cfg, mut actor, mut root, visible, feet)) in
            actors.iter_mut().enumerate()
        {
            let actor = &mut *actor;
            actor.error = None;
            let intent = match actor.player.advance(AnimationClock::STEP) {
                Ok(v) => v,
                Err(e) => {
                    actor.error = Some(e.0);
                    continue;
                }
            };
            actor.intent = intent;
            actor.actual = Motion::default();
            if cfg.root_motion
                && let Some(root) = root.as_mut()
                && intent != Motion::default()
            {
                let start = root.0;
                let mut next = start;
                physics
                    .0
                    .move_root(entity, &mut next, intent, AnimationClock::STEP);
                if !next.valid() {
                    actor.error = Some("controller returned an invalid pose".into());
                    next = start;
                }
                if start != next {
                    root.0 = next;
                }
                let [x, y, z] = start.rotation;
                let orientation = glam::Quat::from_euler(EulerRot::XYZEx, x, y, z);
                let displacement = Vec3::from(next.translation) - Vec3::from(start.translation);
                let [x, y, z] = next.rotation;
                let rotated =
                    orientation.inverse() * glam::Quat::from_euler(EulerRot::XYZEx, x, y, z);
                actor.actual = Motion {
                    translation: (orientation.inverse() * displacement).to_array(),
                    yaw: rotated.to_euler(EulerRot::YXZ).0,
                };
            }
            let model = root.as_ref().map_or(Mat4::IDENTITY, |r| r.0.matrices().0);
            let needs_socket = actor.player.events.iter().any(|ev| {
                actor.player.program().source.clips[ev.clip].events[ev.notify]
                    .socket
                    .is_some()
            });
            let hidden = visible.is_some_and(|v| !v.0);
            let stride = cfg
                .stride
                .max(if hidden { budget.hidden_stride } else { 1 })
                .max(1) as u64;
            // An actor deferred by the budget stays due. Otherwise a rotating
            // budget window and an even stride can starve the same actors forever.
            let due = tick == clock.tick && tick.saturating_sub(actor.last_solved_tick) >= stride;
            let critical = needs_socket || cfg.critical;
            let eligible =
                (index + count - budget.cursor.min(count)) % count < budget.max_visual_solves;
            if critical || (due && remaining > 0 && eligible) {
                if let Err(e) = actor.solve(entity, model, &physics, feet) {
                    actor.error = Some(e.0);
                    continue;
                }
                if !critical {
                    remaining = remaining.saturating_sub(1);
                }
                actor.last_solved_tick = tick;
                budget.solved += 1;
                budget.bones += actor.player.globals().len();
                budget.tracks += actor.player.sampled_tracks();
            }
            for ev in &actor.player.events {
                let notify = &actor.player.program().source.clips[ev.clip].events[ev.notify];
                let socket = notify
                    .socket
                    .as_deref()
                    .and_then(|s| actor.player.socket(s))
                    .map(|m| model * m);
                actor.events.push(AnimationEvent {
                    world: frame.instance,
                    actor: entity,
                    tick,
                    graph_version: actor.version,
                    event: ev.clone(),
                    socket,
                });
            }
        }
    }
    if steps > 0 && count > 0 {
        budget.cursor = (budget.cursor + budget.max_visual_solves.min(count)) % count;
    }
}

pub(crate) fn attach_sockets(
    frame: Res<CharacterFrame>,
    actors: Query<&RuntimeAnimator>,
    mut parts: Query<(&Parent, &SocketBinding, &mut LocalTransform)>,
) {
    if !frame.playing {
        return;
    }
    for (parent, cfg, mut root) in &mut parts {
        let Ok(actor) = actors.get(parent.parent()) else {
            continue;
        };
        let Some(m) = actor.player.socket(&cfg.socket) else {
            continue;
        };
        let (scale, q, translation) = m.to_scale_rotation_translation();
        let (x, y, z) = q.to_euler(EulerRot::XYZEx);
        let next = Transform {
            translation: translation.into(),
            rotation: [x, y, z],
            scale: scale.into(),
        };
        if next.valid() && root.0 != next {
            root.0 = next;
        }
    }
}

pub fn inspect_world(ecs: &mut EcsWorld) -> serde_json::Value {
    let mut q = ecs.query::<(
        Entity,
        Option<&Name>,
        &CharacterAnimator,
        Option<&RuntimeAnimator>,
        Option<&AnimationDiagnostic>,
    )>();
    serde_json::Value::Array(q.iter(ecs).map(|(e,name,cfg,a,error)| serde_json::json!({
        "entity": e.to_bits().to_string(), "name": name.map_or("", |n| n.0.as_str()),
        "graph":cfg.graph, "error":error.map(|d|&d.0), "snapshot":a.map(RuntimeAnimator::snapshot)
    })).collect())
}

/// Cache the *displayed* mesh's joint mapping, not the requested LOD's mapping.
#[derive(Component)]
pub(crate) struct BoundSkin {
    source: Weak<Bindings>,
    mesh: AssetUid,
    version: u64,
    skin: usize,
    joints: Option<Vec<usize>>,
    solved: u64,
}

#[allow(clippy::type_complexity)]
pub(crate) fn commit_palettes(
    store: Res<AssetStore>,
    actors: Query<&RuntimeAnimator>,
    mut draws: Query<
        (
            Entity,
            Option<&Parent>,
            Option<&SkinPart>,
            Option<&mut MeshBinding>,
            Option<&mut BoundSkin>,
            Option<&SkinPose>,
        ),
        Or<(With<RuntimeAnimator>, With<SkinPart>, With<BoundSkin>)>,
    >,
    mut commands: Commands,
) {
    for (e, parent, part, mut binding, mut cached, pose) in &mut draws {
        let actor = actors
            .get(e)
            .ok()
            .or_else(|| part.and_then(|_| actors.get(parent?.parent()).ok()));
        let Some(actor) = actor else {
            if cached.is_some() {
                commands.entity(e).remove::<(BoundSkin, SkinPose)>();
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
        let Some((uid, version, mesh)) = displayed.filter(|(_, _, m)| m.binding.is_some()) else {
            if cached.is_some() {
                commands.entity(e).remove::<(BoundSkin, SkinPose)>();
                if let Some(b) = binding.as_mut() {
                    b.1 = None;
                }
            }
            continue;
        };
        let b = binding.as_mut().unwrap();
        let rig = &mesh.binding.as_ref().unwrap().rig;
        let skin = part.map_or(0, |s| s.skin as usize);
        let player = &actor.player;
        let key = Arc::downgrade(&player.bindings);
        let valid = cached.as_ref().is_some_and(|m| {
            m.mesh == uid && m.version == version && m.skin == skin && m.source.ptr_eq(&key)
        });
        let mut new_mapping = Vec::new();
        let mapping = if valid {
            let entry = cached.as_deref_mut().unwrap();
            if actor.solved == entry.solved && pose.is_some() && b.1.is_some() {
                continue;
            }
            entry.solved = actor.solved;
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
                        solved: actor.solved,
                    });
                    log::warn!("animation skin mismatch on {e:?}: {err}");
                    continue;
                }
            }
            &new_mapping
        };
        let palette: Arc<[Mat4]> = mapping
            .iter()
            .zip(&rig.skins[skin].inverse)
            .map(|(&j, inv)| player.globals()[j] * Mat4::from_cols_array(inv))
            .collect();
        let skin_pose = SkinPose(palette);
        if b.1.as_ref() != Some(&skin_pose) {
            b.1 = Some(skin_pose.clone());
        }
        if pose != Some(&skin_pose) {
            commands.entity(e).insert(skin_pose);
        }
        if !valid {
            commands.entity(e).insert(BoundSkin {
                source: key,
                mesh: uid,
                version,
                skin,
                joints: Some(new_mapping),
                solved: actor.solved,
            });
        }
    }
}
