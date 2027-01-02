use super::*;
use std::{collections::BTreeSet, sync::Mutex};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhysicsEventPhase {
    Enter,
    Stay,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PhysicsEvent {
    pub world: WorldInstanceId,
    pub tick: u64,
    pub a: Entity,
    pub b: Entity,
    pub phase: PhysicsEventPhase,
    /// Trigger pairs have no contact geometry or impulse.
    pub sensor: bool,
    pub point: Vec3,
    /// World-space normal pointing from a towards b.
    pub normal: Vec3,
    pub impulse: f32,
}

type Key = (Entity, Entity, bool);

/// A fast CCD body may cross a trigger entirely between two sampled poses.
/// Rapier emits a start and a stop even though neither snapshot overlaps.
#[derive(Default)]
pub(super) struct SensorStarts(Mutex<BTreeSet<Key>>);

impl rp::EventHandler for SensorStarts {
    fn handle_collision_event(
        &self,
        _: &rp::RigidBodySet,
        colliders: &rp::ColliderSet,
        event: rp::CollisionEvent,
        _: Option<&rp::ContactPair>,
    ) {
        if event.started() && event.sensor() {
            let a = owner(&colliders[event.collider1()]);
            let b = owner(&colliders[event.collider2()]);
            self.0
                .lock()
                .expect("sensor edges")
                .insert((a.min(b), a.max(b), true));
        }
    }

    fn handle_contact_force_event(
        &self,
        _: f32,
        _: &rp::RigidBodySet,
        _: &rp::ColliderSet,
        _: &rp::ContactPair,
        _: f32,
    ) {
    }

    fn handle_soft_body_tear_event(&self, _: &rp::SoftBodySet, _: &rp::SoftBodyTearEvent) {}
}

#[derive(Default)]
pub(super) struct Pairs {
    current: BTreeMap<Key, PhysicsEvent>,
    ended: Vec<PhysicsEvent>,
}

impl Pairs {
    /// Remember exits even when a streamed object returns before the next step.
    pub(super) fn retire_missing(
        &mut self,
        objects: &BTreeMap<Entity, Object>,
        stats: &mut PhysicsStats,
    ) {
        let collider = |e| objects.get(&e).and_then(|obj| obj.spec.collider);
        self.current.retain(|&(a, b, sensor), event| {
            let keep = collider(a).zip(collider(b)).is_some_and(|(a, b)| {
                (a.sensor || b.sensor) == sensor
                    && query::groups(a.layer, a.mask).test(query::groups(b.layer, b.mask))
            });
            if !keep {
                self.ended.push(*event);
                if event.sensor {
                    stats.intersections -= 1;
                } else {
                    stats.contacts -= 1;
                }
            }
            keep
        });
    }
}

impl Simulation {
    pub(super) fn publish_events(
        &mut self,
        tick: u64,
        out: &mut Vec<PhysicsEvent>,
        sensors: SensorStarts,
    ) {
        out.clear();
        let previous = &mut self.pairs.current;
        let mut next = BTreeMap::new();
        let mut record =
            |a: Entity, b: Entity, sensor: bool, point: Vec3, normal: Vec3, impulse| {
                let (a, b, normal) = if a <= b {
                    (a, b, normal)
                } else {
                    (b, a, -normal)
                };
                let key = (a, b, sensor);
                let phase = if previous.remove(&key).is_some() {
                    PhysicsEventPhase::Stay
                } else {
                    PhysicsEventPhase::Enter
                };
                next.insert(
                    key,
                    PhysicsEvent {
                        world: self.world,
                        tick,
                        a,
                        b,
                        phase,
                        sensor,
                        point,
                        normal,
                        impulse,
                    },
                );
            };
        for (_, a, _, b, intersecting) in self.sim.intersection_pairs() {
            if intersecting {
                record(owner(a), owner(b), true, Vec3::ZERO, Vec3::ZERO, 0.);
            }
        }
        for pair in self
            .sim
            .contact_pairs()
            .filter(|p| p.has_any_active_contact())
        {
            let Some((manifold, contact)) = pair
                .solver_manifolds()
                .iter()
                .flat_map(|m| m.data.solver_contacts.iter().map(move |c| (&m.data, c)))
                .min_by(|(_, a), (_, b)| a.dist.total_cmp(&b.dist))
            else {
                continue;
            };
            let (p1, p2) = manifold.solver_contact_world_points(contact, &self.sim.bodies);
            record(
                owner(&self.sim.colliders[pair.collider1]),
                owner(&self.sim.colliders[pair.collider2]),
                false,
                (p1 + p2) * 0.5,
                manifold.normal,
                pair.total_impulse_magnitude(),
            );
        }
        for old in self.pairs.ended.drain(..).chain(previous.values().copied()) {
            out.push(PhysicsEvent {
                tick,
                phase: PhysicsEventPhase::Exit,
                impulse: 0.,
                ..old
            });
        }
        for key @ (a, b, _) in sensors.0.into_inner().expect("sensor edges") {
            if !previous.contains_key(&key) && !next.contains_key(&key) {
                for phase in [PhysicsEventPhase::Enter, PhysicsEventPhase::Exit] {
                    out.push(PhysicsEvent {
                        world: self.world,
                        tick,
                        a,
                        b,
                        phase,
                        sensor: true,
                        point: Vec3::ZERO,
                        normal: Vec3::ZERO,
                        impulse: 0.,
                    });
                }
            }
        }
        self.stats.intersections = next.values().filter(|event| event.sensor).count();
        self.stats.contacts = next.len() - self.stats.intersections;
        out.extend(next.values().copied());
        self.stats.events = out.len();
        *previous = next;
    }
}
