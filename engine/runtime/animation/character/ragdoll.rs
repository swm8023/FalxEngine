//! Runtime-only bone bindings. Bodies and joints remain owned by the scene.
use super::{RuntimeAnimator, copy_locals};
use crate::{
    animation::{BoneModifyMode, BoneOverride, BoneSpace, FixedFrame},
    ecs::{Component, EcsWorld, Entity, Resource, With, WorldInstanceId, query::QueryState},
    foundation::{Error, Result, ensure},
    physics::RigidBody,
    rig,
    scene::{EntityHandle, Pose, World, hierarchy, streaming},
};
use glam::{Mat4, Quat, Vec3};

/// A body-local pivot and orientation for a named bone (or full bone path).
/// The animated bone keeps its scale. Use identity for a body at the joint.
#[derive(Clone, Debug)]
pub struct RagdollBone {
    pub bone: String,
    pub body: EntityHandle,
    pub pivot: Vec3,
    pub rotation: Quat,
    pub weight: f32,
}

impl RagdollBone {
    pub fn new(bone: impl Into<String>, body: EntityHandle) -> Self {
        Self {
            bone: bone.into(),
            body,
            pivot: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            weight: 1.,
        }
    }

    /// Preserve the current pose when enabling an off-centre body, for example
    /// a capsule positioned halfway between an elbow and a wrist.
    pub fn capture(
        world: &World,
        actor: Entity,
        bone: impl Into<String>,
        body: EntityHandle,
    ) -> Result<Self> {
        let mut link = Self::new(bone, body);
        let animator = animator(world, actor)?;
        let index = animator.player.skeleton().resolve(&link.bone)?;
        let basis = hierarchy::live_model(&world.ecs, Some(actor))?;
        let joint = basis * animator.player.globals()[index];
        let model = body_model(&world.ecs, world.instance_id, body)
            .ok_or_else(|| Error("missing or inactive ragdoll body".into()))?;
        link.pivot = inverse(model)?.transform_point3(joint.w_axis.truncate());
        // Match the override solver's rotation chain. Decomposing the scaled
        // joint matrix can introduce a rotation when a parent has uneven scale.
        let locals = animator.player.locals();
        let parent = animator.player.skeleton().parent_rotation(locals, index);
        link.rotation =
            (rotation(model)?.conjugate() * rotation(basis)? * parent * locals[index].rotation)
                .normalize();
        Ok(link)
    }
}

/// Bind to an actor with a live RuntimeAnimator, then insert on that actor.
/// Unmapped bones follow their animated locals. Map every simulated link,
/// including the skeleton root, for a full ragdoll. The scene root and body
/// dynamics stay under the control of their respective controllers.
#[derive(Component, Clone, Debug)]
pub struct Ragdoll {
    actor: EntityHandle,
    bones: Vec<RagdollBone>,
    weight: f32,
    target: f32,
    remaining: f64,
}

fn animator(world: &World, actor: Entity) -> Result<&RuntimeAnimator> {
    world
        .ecs
        .get::<RuntimeAnimator>(actor)
        .ok_or_else(|| Error("ragdoll requires a bound animator".into()))
}

fn inverse(model: Mat4) -> Result<Mat4> {
    model
        .try_inverse()
        .filter(|m| m.is_finite())
        .ok_or_else(|| Error("singular ragdoll transform".into()))
}

fn rotation(model: Mat4) -> Result<Quat> {
    ensure(
        model.is_finite() && model.determinant() != 0.,
        "invalid ragdoll transform",
    )?;
    let q = model.to_scale_rotation_translation().1;
    ensure(
        q.is_finite() && q.length_squared() > 1e-10,
        "invalid ragdoll rotation",
    )?;
    Ok(q.normalize())
}

fn live_body(ecs: &EcsWorld, instance: WorldInstanceId, body: EntityHandle) -> bool {
    body.instance == instance
        && streaming::active(ecs, body.entity)
        && ecs
            .get::<RigidBody>(body.entity)
            .is_some_and(RigidBody::valid)
        && ecs.get::<Pose>(body.entity).is_some_and(Pose::valid)
}

fn body_model(ecs: &EcsWorld, instance: WorldInstanceId, body: EntityHandle) -> Option<Mat4> {
    if !live_body(ecs, instance, body) {
        return None;
    }
    hierarchy::live_model(ecs, Some(body.entity)).ok()
}

impl Ragdoll {
    pub fn bind(
        world: &World,
        actor: Entity,
        bones: impl IntoIterator<Item = RagdollBone>,
    ) -> Result<Self> {
        let skeleton = animator(world, actor)?.player.skeleton();
        let bones: Vec<_> = bones.into_iter().collect();
        ensure(!bones.is_empty(), "empty ragdoll")?;
        ensure(
            streaming::active(&world.ecs, actor),
            "inactive ragdoll actor",
        )?;
        inverse(hierarchy::live_model(&world.ecs, Some(actor))?)?;
        let mut seen = vec![false; skeleton.bone_count()];
        for bone in &bones {
            let i = skeleton.resolve(&bone.bone)?;
            ensure(!seen[i], "duplicate ragdoll bone")?;
            seen[i] = true;
            ensure(
                bone.body.entity != actor
                    && body_model(&world.ecs, world.instance_id, bone.body).is_some(),
                "ragdoll requires a live external rigid body in the same world",
            )?;
            ensure(
                (0.0..=1.0).contains(&bone.weight)
                    && bone.pivot.is_finite()
                    && bone.rotation.is_normalized(),
                "invalid ragdoll pivot, rotation or weight",
            )?;
        }
        Ok(Self {
            actor: world.entity_handle(actor).unwrap(),
            bones,
            weight: 1.,
            target: 1.,
            remaining: 0.,
        })
    }

    pub fn weight(&self) -> f32 {
        self.weight
    }

    /// Zero releases the whole pose. Removing this component has the same effect.
    pub fn set_weight(&mut self, weight: f32) -> Result<()> {
        self.fade_to(weight, 0.)
    }

    pub fn set_bone_weight(&mut self, bone: &str, weight: f32) -> Result<()> {
        ensure((0.0..=1.0).contains(&weight), "invalid ragdoll weight")?;
        self.bones
            .iter_mut()
            .find(|b| b.bone == bone)
            .ok_or_else(|| Error(format!("unmapped ragdoll bone {bone:?}")))?
            .weight = weight;
        Ok(())
    }

    /// Interpolate the overall weight in simulation seconds. A fade to zero
    /// leaves the live animation and any gameplay bone overrides intact.
    pub fn fade_to(&mut self, weight: f32, seconds: f32) -> Result<()> {
        ensure(
            (0.0..=1.0).contains(&weight) && seconds.is_finite() && seconds >= 0.,
            "invalid ragdoll fade",
        )?;
        self.target = weight;
        self.remaining = f64::from(seconds);
        if seconds == 0. {
            self.weight = weight;
        }
        Ok(())
    }

    fn advance(&mut self, dt: f32) {
        let dt = f64::from(dt);
        if self.remaining <= dt {
            self.weight = self.target;
            self.remaining = 0.;
        } else {
            self.weight += (self.target - self.weight) * (dt / self.remaining) as f32;
            self.remaining -= dt;
        }
    }

    fn owns(&self, ecs: &EcsWorld, actor: Entity) -> bool {
        self.actor.instance == ecs.resource::<FixedFrame>().instance
            && self.actor.entity == actor
            && streaming::active(ecs, actor)
    }

    fn targets(&self, ecs: &EcsWorld, entity: Entity, out: &mut Vec<BoneOverride>) -> Result<()> {
        if self.weight <= 0. || !self.owns(ecs, entity) {
            return Ok(());
        }
        let Some(actor) = ecs.get::<RuntimeAnimator>(entity) else {
            return Ok(());
        };
        let skeleton = actor.player.skeleton();
        // Read live transforms after physics write-back. WorldTransform still
        // represents the previous propagation, especially for a parented body.
        let model = hierarchy::live_model(ecs, Some(entity))?;
        let to_model = inverse(model)?;
        let to_model_rotation = rotation(model)?.conjugate();
        for b in &self.bones {
            let weight = b.weight * self.weight;
            if weight <= 0. {
                continue;
            }
            let Some(body) = body_model(ecs, self.actor.instance, b.body) else {
                continue;
            };
            let bone = skeleton.resolve(&b.bone)?;
            let point = to_model.transform_point3(body.transform_point3(b.pivot));
            let orientation = (to_model_rotation * rotation(body)? * b.rotation).normalize();
            out.push(BoneOverride {
                bone,
                weight,
                translation: Some(point),
                rotation: Some(orientation),
                scale: None,
                space: BoneSpace::Model,
                mode: BoneModifyMode::Replace,
            });
        }
        // The override solver refreshes descendants after each change. Resolve
        // children against the already blended parent even for unordered input.
        out.sort_unstable_by_key(|op| (skeleton.depth[op.bone], op.bone));
        ensure(
            out.windows(2).all(|p| p[0].bone != p[1].bone),
            "duplicate ragdoll bone",
        )
    }
}

/// The alternate buffer holds the unmodified pose while the physical result
/// is published. Restore it before every graph step, seek or gameplay drive.
pub(super) struct MixedPose {
    raw: rig::Pose,
    targets: Vec<BoneOverride>,
    applied: bool,
}

impl RuntimeAnimator {
    pub(super) fn restore_animation(&mut self) {
        if let Some(mix) = &mut self.mixed_pose
            && mix.applied
        {
            self.player.swap_ragdoll_pose(&mut mix.raw);
            mix.applied = false;
        }
    }

    fn blend_bodies(&mut self, targets: &[BoneOverride], root: Option<Pose>) -> Result<()> {
        let resampling = self.mixed_pose.as_ref().is_some_and(|m| m.applied);
        if resampling
            && self
                .mixed_pose
                .as_ref()
                .is_some_and(|m| m.targets == targets)
        {
            return Ok(());
        }
        self.restore_animation();
        if targets.is_empty() {
            if self.mixed_pose.take().is_some() {
                self.render.invalidate(&self.player, root);
                self.render.render_epoch = self.render.render_epoch.wrapping_add(1);
            }
            return Ok(());
        }
        let mix = self.mixed_pose.get_or_insert_with(|| {
            Box::new(MixedPose {
                raw: rig::Pose {
                    local: Vec::new(),
                    global: Vec::new(),
                },
                targets: Vec::new(),
                applied: false,
            })
        });
        let changed_links = !mix
            .targets
            .iter()
            .map(|v| v.bone)
            .eq(targets.iter().map(|v| v.bone));
        mix.raw.local.clear();
        mix.raw.local.extend_from_slice(self.player.locals());
        mix.raw.global.clear();
        mix.raw.global.extend_from_slice(self.player.globals());
        self.player.skeleton().apply_bone_overrides(
            &mut mix.raw.local,
            &mut mix.raw.global,
            targets,
        )?;
        mix.targets.clear();
        mix.targets.extend_from_slice(targets);
        self.player.swap_ragdoll_pose(&mut mix.raw);
        mix.applied = true;
        self.crowd_share_allowed = false;
        if resampling || changed_links || self.is_driven() {
            self.render.invalidate(&self.player, root);
        } else {
            // The animation system already rolled the history for this tick.
            copy_locals(&mut self.render.curr_local, self.player.locals());
            self.render.history_dirty = true;
        }
        self.render.render_epoch = self.render.render_epoch.wrapping_add(1);
        Ok(())
    }
}

#[derive(Resource)]
struct RagdollWork {
    query: QueryState<Entity, (With<RuntimeAnimator>, With<Ragdoll>)>,
    actors: Vec<Entity>,
    targets: Vec<BoneOverride>,
}

// Keep the normal character query and the physics backend lazy. Gameplay can
// attach or remove a binding during either callback, even in a catch-up batch.
fn visit_ragdolls(
    ecs: &mut EcsWorld,
    mut visit: impl FnMut(&mut EcsWorld, Entity, &mut Vec<BoneOverride>),
) {
    if ecs.component_id::<Ragdoll>().is_none() {
        return;
    }
    if !ecs.contains_resource::<RagdollWork>() {
        let query = ecs.query_filtered();
        ecs.insert_resource(RagdollWork {
            query,
            actors: Vec::new(),
            targets: Vec::new(),
        });
    }
    ecs.resource_scope::<RagdollWork, _>(|ecs, mut work| {
        let RagdollWork {
            query,
            actors,
            targets,
        } = &mut *work;
        // A detached actor needs one final visit to restore its animated pose.
        actors.retain(|&e| {
            ecs.get::<Ragdoll>(e).is_none()
                && ecs
                    .get::<RuntimeAnimator>(e)
                    .is_some_and(|a| a.mixed_pose.is_some() || a.ragdoll_active)
        });
        actors.extend(query.iter(ecs));
        for &entity in actors.iter() {
            targets.clear();
            visit(ecs, entity, targets);
        }
    });
}

/// Choose the critical solves before advancing the graph. Suspended or
/// unloaded links neither consume that work nor advance a fade on their own.
pub(crate) fn prepare_ragdolls(ecs: &mut EcsWorld, dt: f32) {
    visit_ragdolls(ecs, |ecs, entity, _| {
        let live = ecs.get::<Ragdoll>(entity).is_some_and(|rig| {
            rig.owns(ecs, entity)
                && rig
                    .bones
                    .iter()
                    .any(|b| b.weight > 0. && live_body(ecs, rig.actor.instance, b.body))
        });
        let active = live && {
            let mut rig = ecs.get_mut::<Ragdoll>(entity).unwrap();
            if rig.remaining > 0. {
                rig.advance(dt);
            }
            rig.weight > 0.
        };
        ecs.get_mut::<RuntimeAnimator>(entity)
            .unwrap()
            .ragdoll_active = active;
    });
}

/// Called after the physics callbacks and once more across the streaming
/// commit boundary. A removed body must stop contributing before extraction.
/// Return whether a displayed pose changed, including release of the last link.
pub(crate) fn update_ragdolls(ecs: &mut EcsWorld, in_play: bool) -> bool {
    let mut changed = false;
    visit_ragdolls(ecs, |ecs, entity, targets| {
        let sample = match ecs.get::<Ragdoll>(entity) {
            Some(rig) if in_play => rig.targets(ecs, entity, targets),
            _ => Ok(()),
        };
        let root = ecs.get::<Pose>(entity).copied();
        let mut actor = ecs.get_mut::<RuntimeAnimator>(entity).unwrap();
        let before = actor.render.render_epoch;
        if let Err(error) = sample.and_then(|()| actor.blend_bodies(targets, root)) {
            actor.error = Some(error.0);
            let _ = actor.blend_bodies(&[], root);
        }
        actor.ragdoll_active = actor.mixed_pose.is_some();
        changed |= before != actor.render.render_epoch;
    });
    changed
}

#[cfg(test)]
mod tests;
