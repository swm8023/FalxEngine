//! Read-only, single-subscriber Hierarchy feed. Observe structural writes
//! directly, including despawns between two paused editor polls.
use super::*;
use falx_runtime::{
    application::{Application, WorldCommand},
    ecs::{
        Entity, Or, ResMut, Resource, With,
        prelude::{Add, Insert, On, Remove},
    },
    fileloader::ecs_asset::PersistentId,
    foundation::WorldId,
    scene::{Cell, CellMembership, Parent, World},
};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Debug, Serialize)]
pub struct HierarchyRow {
    pub entity: String,
    pub path: Option<Vec<u32>>,
    pub parent: Option<String>,
    pub name: String,
    pub order: u32,
}
fn key(e: Entity) -> String {
    e.to_bits().to_string()
}
fn project(w: &World, e: Entity) -> Option<HierarchyRow> {
    if w.ecs.get::<Cell>(e).is_some() {
        return None;
    }
    let name = w.ecs.get::<Name>(e);
    let id = w.ecs.get::<PersistentId>(e);
    if name.is_none() && id.is_none() && w.ecs.get::<LocalTransform>(e).is_none() {
        return None;
    }
    Some(HierarchyRow {
        entity: key(e),
        path: w.instance_path(e).or_else(|| id.map(|i| vec![i.0])),
        parent: w.ecs.get::<Parent>(e).map(|p| key(p.parent())),
        name: name.map(|n| n.0.clone()).unwrap_or_default(),
        order: w.ecs.get::<Hierarchy>(e).map_or(0, |h| h.order),
    })
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
pub struct Cursor {
    pub world: u32,
    pub instance: u64,
    pub version: String,
    pub sequence: u64,
}

#[derive(Debug, Serialize)]
pub struct HierarchyPage {
    pub cursor: Cursor,
    pub snapshot: bool,
    pub rows: Vec<HierarchyRow>,
    pub removed: Vec<String>,
}
#[derive(Default, Resource)]
struct Feed {
    changed: BTreeSet<Entity>,
    observers: Vec<Entity>,
    cursor: Option<Cursor>,
}
type Structural = (Name, Hierarchy, Parent, PersistentId, CellMembership);
fn created(ev: On<Add<LocalTransform>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}
fn inserted(ev: On<Insert<Structural>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}
fn removed(ev: On<Remove<(Structural, LocalTransform)>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}

/// For systems which mutate an existing name/order in place without an insert.
pub fn invalidate(ecs: &mut falx_runtime::ecs::EcsWorld, entity: Entity) {
    if let Some(mut f) = ecs.get_resource_mut::<Feed>() {
        f.changed.insert(entity);
    }
}

pub struct PollHierarchy {
    pub world: WorldId,
    pub version: String,
    pub since: Option<Cursor>,
    pub subscribe: bool,
}
impl WorldCommand for PollHierarchy {
    type Reply = Result<Option<HierarchyPage>>;
    fn apply(self, app: &mut Application) -> Self::Reply {
        let w = app
            .worlds
            .get_mut(&self.world)
            .ok_or_else(|| Error("world closed".into()))?;
        if !self.subscribe {
            if let Some(feed) = w.ecs.remove_resource::<Feed>() {
                for id in feed.observers {
                    w.ecs.despawn(id);
                }
            }
            return Ok(None);
        }
        if !w.ecs.contains_resource::<Feed>() {
            w.ecs.init_resource::<Feed>();
            let ids = vec![
                w.ecs.add_observer(created).flush(),
                w.ecs.add_observer(inserted).flush(),
                w.ecs.add_observer(removed).flush(),
            ];
            w.ecs.resource_mut::<Feed>().observers = ids;
        }
        let mut feed = w.ecs.resource_mut::<Feed>();
        let snapshot = self.since.is_none()
            || self.since != feed.cursor
            || self
                .since
                .as_ref()
                .is_some_and(|c| c.version != self.version);
        let mut changed = std::mem::take(&mut feed.changed);
        let cursor = Cursor {
            world: self.world.0,
            instance: w.instance_id.0,
            version: self.version,
            sequence: feed.cursor.as_ref().map_or(0, |c| c.sequence)
                + u64::from(snapshot || !changed.is_empty()),
        };
        feed.cursor = Some(cursor.clone());
        if snapshot {
            changed.clear();
            let mut q=w.ecs.query_filtered::<Entity,Or<(With<Name>,With<PersistentId>,With<LocalTransform>)>>();
            changed.extend(q.iter(&w.ecs));
        }
        let mut page = HierarchyPage {
            cursor,
            snapshot,
            rows: vec![],
            removed: vec![],
        };
        for e in changed {
            if let Some(row) = project(w, e) {
                page.rows.push(row);
            } else if !snapshot {
                page.removed.push(key(e));
            }
        }
        Ok(Some(page))
    }
}

/// A selection never pins a Cell or fetches a Mesh.
pub fn selected(w: &World, cursor: &Cursor, entity: &str) -> Result<Value> {
    ensure(
        w.id.0 == cursor.world
            && w.instance_id.0 == cursor.instance
            && w.ecs.get_resource::<Feed>().and_then(|f| f.cursor.as_ref()) == Some(cursor),
        "stale selection",
    )?;
    let e = entity
        .parse::<u64>()
        .ok()
        .and_then(Entity::try_from_bits)
        .ok_or_else(|| Error("invalid entity".into()))?;
    let row = project(w, e).ok_or_else(|| Error("entity left World".into()))?;
    Ok(
        json!({"row":row,"transform":w.ecs.get::<LocalTransform>(e),"visible":w.ecs.get::<Visibility>(e).map(|v|v.0)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn subscribe_delta_gap_and_unsubscribe() {
        let mut app = Application::default();
        let world = falx_runtime::gameplay::WORLD_PLAY;
        app.worlds.insert(world, World::new(world));
        let poll = |app: &mut Application, since| {
            app.dispatch(PollHierarchy {
                world,
                since,
                version: "map".into(),
                subscribe: true,
            })
            .unwrap()
            .unwrap()
        };
        let initial = poll(&mut app, None);
        assert!(initial.snapshot);
        let w = app.worlds.get_mut(&world).unwrap();
        let parent = w.ecs.spawn(Name("building".into())).id();
        let child = w.ecs.spawn(Name("window".into())).id();
        let created = poll(&mut app, Some(initial.cursor.clone()));
        assert_eq!(created.rows.len(), 2);
        let w = app.worlds.get_mut(&world).unwrap();
        w.ecs.entity_mut(child).insert(Name("door".into()));
        w.set_parent(child, parent).unwrap();
        let renamed = poll(&mut app, Some(created.cursor));
        assert!(!renamed.snapshot);
        assert_eq!(renamed.rows.len(), 1);
        assert_eq!(renamed.rows[0].parent, Some(key(parent)));
        assert_eq!(renamed.rows[0].name, "door");
        assert!(selected(&app.worlds[&world], &renamed.cursor, &key(child)).is_ok());
        app.worlds.get_mut(&world).unwrap().ecs.despawn(child);
        let gone = poll(&mut app, Some(renamed.cursor));
        assert_eq!(gone.removed, [key(child)]);
        let reset = poll(&mut app, Some(initial.cursor));
        assert!(reset.snapshot);
        assert_eq!(reset.rows.len(), 1);
        let empty = poll(&mut app, Some(reset.cursor.clone()));
        assert!(empty.rows.is_empty() && empty.cursor == reset.cursor);
        app.dispatch(PollHierarchy {
            world,
            since: None,
            version: String::new(),
            subscribe: false,
        })
        .unwrap();
        assert!(!app.worlds[&world].ecs.contains_resource::<Feed>());
    }
}
