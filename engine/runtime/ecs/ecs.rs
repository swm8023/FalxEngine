use crate::foundation::{Result, ensure};
use std::{
    any::{Any, TypeId},
    collections::HashMap,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Entity {
    pub index: u32,
    pub generation: u32,
    owner: u32,
}

trait Storage: Any + Send {
    fn remove(&mut self, entity: Entity);
    fn as_any(&self) -> &dyn Any;
    fn as_any_mut(&mut self) -> &mut dyn Any;
}

struct SparseSet<T> {
    sparse: Vec<Option<usize>>,
    entities: Vec<Entity>,
    values: Vec<T>,
    ticks: Vec<u64>,
    removed: Vec<Entity>,
}

impl<T> Default for SparseSet<T> {
    fn default() -> Self {
        Self {
            sparse: Vec::new(),
            entities: Vec::new(),
            values: Vec::new(),
            ticks: Vec::new(),
            removed: Vec::new(),
        }
    }
}

impl<T> SparseSet<T> {
    fn position(&self, e: Entity) -> Option<usize> {
        let p = *self.sparse.get(e.index as usize)?.as_ref()?;
        (self.entities[p] == e).then_some(p)
    }

    fn remove_value(&mut self, e: Entity) -> bool {
        if let Some(p) = self.position(e) {
            self.sparse[e.index as usize] = None;
            self.entities.swap_remove(p);
            self.values.swap_remove(p);
            self.ticks.swap_remove(p);
            if p < self.entities.len() {
                self.sparse[self.entities[p].index as usize] = Some(p);
            }
            self.removed.push(e);
            true
        } else {
            false
        }
    }
}

impl<T: Send + 'static> Storage for SparseSet<T> {
    fn remove(&mut self, e: Entity) {
        self.remove_value(e);
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

pub struct Ecs {
    owner: u32,
    tick: u64,
    generations: Vec<u32>,
    alive: Vec<bool>,
    free: Vec<u32>,
    stores: HashMap<TypeId, Box<dyn Storage>>,
}

impl Default for Ecs {
    fn default() -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(1);
        let owner = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_add(1))
            .expect("ECS storage identifiers exhausted");
        Self {
            owner,
            tick: 1,
            generations: Vec::new(),
            alive: Vec::new(),
            free: Vec::new(),
            stores: HashMap::new(),
        }
    }
}

impl Ecs {
    pub fn tick(&self) -> u64 {
        self.tick
    }

    pub fn advance_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1).max(1);
        self.tick
    }

    pub fn spawn(&mut self) -> Entity {
        let index = self.free.pop().unwrap_or_else(|| {
            let index = self.generations.len() as u32;
            self.generations.push(0);
            self.alive.push(false);
            index
        });
        self.alive[index as usize] = true;
        Entity {
            index,
            generation: self.generations[index as usize],
            owner: self.owner,
        }
    }

    pub fn contains(&self, e: Entity) -> bool {
        e.owner == self.owner
            && self.alive.get(e.index as usize) == Some(&true)
            && self.generations.get(e.index as usize) == Some(&e.generation)
    }

    pub fn despawn(&mut self, e: Entity) -> Result<()> {
        ensure(self.contains(e), "stale or foreign entity")?;
        for store in self.stores.values_mut() {
            store.remove(e);
        }
        self.alive[e.index as usize] = false;
        // Retire a slot when its generation is exhausted, preserving stale-handle safety.
        if let Some(next) = self.generations[e.index as usize].checked_add(1) {
            self.generations[e.index as usize] = next;
            self.free.push(e.index);
        }
        Ok(())
    }

    pub fn insert<T: Send + 'static>(&mut self, e: Entity, value: T) -> Result<()> {
        ensure(self.contains(e), "stale or foreign entity")?;
        let tick = self.tick;
        let store = self
            .stores
            .entry(TypeId::of::<T>())
            .or_insert_with(|| Box::new(SparseSet::<T>::default()))
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()
            .expect("component type");
        if let Some(p) = store.position(e) {
            store.values[p] = value;
            store.ticks[p] = tick;
        } else {
            if store.sparse.len() <= e.index as usize {
                store.sparse.resize(e.index as usize + 1, None);
            }
            store.sparse[e.index as usize] = Some(store.values.len());
            store.entities.push(e);
            store.values.push(value);
            store.ticks.push(tick);
        }
        Ok(())
    }

    pub fn remove_component<T: Send + 'static>(&mut self, e: Entity) -> bool {
        let Some(s) = self
            .stores
            .get_mut(&TypeId::of::<T>())
            .and_then(|s| s.as_any_mut().downcast_mut::<SparseSet<T>>())
        else {
            return false;
        };
        s.remove_value(e)
    }

    fn store<T: Send + 'static>(&self) -> Option<&SparseSet<T>> {
        self.stores.get(&TypeId::of::<T>())?.as_any().downcast_ref()
    }

    pub fn get<T: Send + 'static>(&self, e: Entity) -> Option<&T> {
        let s = self.store::<T>()?;
        s.position(e).map(|p| &s.values[p])
    }

    pub fn component_tick<T: Send + 'static>(&self, e: Entity) -> Option<u64> {
        let s = self.store::<T>()?;
        s.position(e).map(|p| s.ticks[p])
    }

    pub fn get_mut<T: Send + 'static>(&mut self, e: Entity) -> Option<&mut T> {
        let tick = self.tick;
        let s = self
            .stores
            .get_mut(&TypeId::of::<T>())?
            .as_any_mut()
            .downcast_mut::<SparseSet<T>>()?;
        let p = s.position(e)?;
        s.ticks[p] = tick;
        Some(&mut s.values[p])
    }

    pub fn query<T: Send + 'static>(&self) -> impl Iterator<Item = (Entity, &T)> {
        self.store::<T>()
            .into_iter()
            .flat_map(|s| s.entities.iter().copied().zip(&s.values))
    }

    pub fn query_changed<T: Send + 'static>(
        &self,
        since_tick: u64,
    ) -> impl Iterator<Item = (Entity, &T)> {
        self.store::<T>().into_iter().flat_map(move |s| {
            s.entities
                .iter()
                .copied()
                .zip(s.values.iter().zip(s.ticks.iter()))
                .filter_map(move |(e, (v, &t))| (t > since_tick).then_some((e, v)))
        })
    }

    pub fn take_removed<T: Send + 'static>(&mut self) -> Vec<Entity> {
        let Some(s) = self
            .stores
            .get_mut(&TypeId::of::<T>())
            .and_then(|s| s.as_any_mut().downcast_mut::<SparseSet<T>>())
        else {
            return Vec::new();
        };
        std::mem::take(&mut s.removed)
    }

    pub fn query2<A: Send + 'static, B: Send + 'static>(
        &self,
    ) -> impl Iterator<Item = (Entity, &A, &B)> {
        self.query::<A>()
            .filter_map(|(e, a)| self.get::<B>(e).map(|b| (e, a, b)))
    }

    pub fn len(&self) -> usize {
        self.alive.iter().filter(|x| **x).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

type System = Box<dyn FnMut(&mut Ecs, f32) + Send>;
#[derive(Default)]
pub struct Schedule {
    systems: Vec<(&'static str, System)>,
}

impl Schedule {
    pub fn add(&mut self, name: &'static str, system: impl FnMut(&mut Ecs, f32) + Send + 'static) {
        self.systems.push((name, Box::new(system)));
    }
    pub fn run(&mut self, ecs: &mut Ecs, dt: f32) {
        for (_, system) in &mut self.systems {
            system(ecs, dt);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletion_reuse_removes_all_components_and_rejects_old_handles() {
        let mut ecs = Ecs::default();
        let old = ecs.spawn();
        let mut foreign = Ecs::default();
        let foreign_entity = foreign.spawn();
        assert!(ecs.insert(foreign_entity, 0_u32).is_err());
        assert_ne!(old, foreign_entity);
        ecs.insert(old, 42_u32).unwrap();
        ecs.insert(old, "old".to_owned()).unwrap();
        ecs.despawn(old).unwrap();
        assert_eq!(ecs.take_removed::<u32>(), vec![old]);
        let new = ecs.spawn();
        assert_eq!(old.index, new.index);
        assert_ne!(old, new);
        assert!(ecs.get::<u32>(old).is_none());
        assert!(ecs.get::<String>(new).is_none());
        assert!(ecs.insert(old, 7_u32).is_err());
        ecs.insert(new, 9_u32).unwrap();
        assert_eq!(ecs.query::<u32>().collect::<Vec<_>>(), vec![(new, &9)]);
    }

    #[test]
    fn sparse_compaction_query_and_schedule_keep_values_consistent() {
        let mut ecs = Ecs::default();
        let entities: Vec<_> = (0..3).map(|_| ecs.spawn()).collect();
        for (i, e) in entities.iter().enumerate() {
            ecs.insert(*e, i as u32).unwrap();
        }
        ecs.insert(entities[2], true).unwrap();
        ecs.despawn(entities[1]).unwrap();
        assert_eq!(*ecs.get::<u32>(entities[2]).unwrap(), 2);
        assert_eq!(ecs.query2::<u32, bool>().count(), 1);
        let mut schedule = Schedule::default();
        schedule.add("increment", |ecs, _| {
            let handles: Vec<_> = ecs.query::<u32>().map(|(e, _)| e).collect();
            for e in handles {
                *ecs.get_mut::<u32>(e).unwrap() += 1;
            }
        });
        schedule.run(&mut ecs, 0.);
        assert_eq!(*ecs.get::<u32>(entities[2]).unwrap(), 3);
    }

    #[test]
    fn automatic_change_ticks_track_insert_and_get_mut_without_manual_flags() {
        let mut ecs = Ecs::default();
        let a = ecs.spawn();
        let b = ecs.spawn();
        ecs.insert(a, 10_u32).unwrap();
        ecs.insert(b, 20_u32).unwrap();
        let sync0 = ecs.tick();
        ecs.advance_tick();
        // Only mutate `b` through get_mut; `a` must not appear in changed query.
        *ecs.get_mut::<u32>(b).unwrap() = 25;
        let changed: Vec<_> = ecs.query_changed::<u32>(sync0).collect();
        assert_eq!(changed, vec![(b, &25)]);
    }
}
