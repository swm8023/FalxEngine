//! Read-only, single-subscriber Hierarchy feed. Observe structural writes
//! directly, including despawns between two paused editor polls.
use super::*;
use falx_runtime::{
    application::{Application, WorldCommand},
    ecs::{
        Changed, Entity, Or, Query, ResMut, Resource, With,
        prelude::{Add, Insert, On, Remove},
        system::SystemId,
    },
    fileloader::ecs_asset::PersistentId,
    foundation::WorldId,
    scene::{Cell, CellMembership, Children, Lightmap, Parent, PlanarReflection, World, hierarchy},
};
use serde::Deserialize;
use std::collections::BTreeSet;

#[derive(Debug, Serialize)]
pub struct HierarchyRow {
    pub entity: String,
    pub path: Option<Vec<u32>>,
    pub parent: Option<String>,
    pub source_parent: Option<u32>,
    pub name: String,
    pub order: u32,
    pub visible: bool,
    pub level: bool,
}
fn key(e: Entity) -> String {
    e.to_bits().to_string()
}
fn project(
    w: &World,
    e: Entity,
    slots: &mut std::collections::HashMap<Entity, u32>,
) -> Option<HierarchyRow> {
    if w.ecs.get::<Cell>(e).is_some() {
        return None;
    }
    let name = w.ecs.get::<Name>(e);
    let id = w.ecs.get::<PersistentId>(e);
    if name.is_none() && id.is_none() && w.ecs.get::<Pose>(e).is_none() {
        return None;
    }
    let parent = hierarchy::parent(&w.ecs, e);
    let source = w.ecs.get::<Hierarchy>(e);
    let order = if let Some(h) = source {
        h.order
    } else if let Some(p) = parent {
        // Materialize ranks at most once per affected sibling group per page.
        // A Play World has no source order column.
        if !slots.contains_key(&e) {
            slots.extend(
                hierarchy::children(&w.ecs, p)
                    .iter()
                    .enumerate()
                    .map(|(i, &child)| (child, i as u32)),
            );
        }
        slots.get(&e).copied().unwrap_or_default()
    } else {
        e.index_u32()
    };
    Some(HierarchyRow {
        entity: key(e),
        path: w.instance_path(e).or_else(|| id.map(|i| vec![i.0])),
        parent: parent.map(key),
        source_parent: source.and_then(|h| h.parent),
        name: name.map(|n| n.0.clone()).unwrap_or_default(),
        visible: w.ecs.get::<Visibility>(e).is_none_or(|v| v.0),
        level: w.ecs.get::<falx_runtime::scene::Level>(e).is_some(),
        order,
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub deleted: Vec<u32>,
}
#[derive(Default, Resource)]
struct Feed {
    changed: BTreeSet<Entity>,
    observers: Vec<Entity>,
    in_place: Option<SystemId>,
    cursor: Option<Cursor>,
}
type Structural = (
    Name,
    Hierarchy,
    Parent,
    PersistentId,
    CellMembership,
    Visibility,
    falx_runtime::scene::Level,
    Lightmap,
    PlanarReflection,
);
fn created(ev: On<Add<Pose>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}
fn inserted(ev: On<Insert<Structural>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}
fn removed(ev: On<Remove<(Structural, Pose)>>, mut feed: ResMut<Feed>) {
    feed.changed.insert(ev.entity);
}

// Structural observers cannot see an in-place write through Mut<T>. Use an
// independent change cursor, only while the tree is subscribed.
fn collect_edits(
    changed: Query<
        Entity,
        Or<(
            Changed<Name>,
            Changed<Hierarchy>,
            Changed<Visibility>,
            Changed<Lightmap>,
            Changed<PlanarReflection>,
        )>,
    >,
    reordered: Query<&Children, Changed<Children>>,
    authored: Query<(), With<Hierarchy>>,
    mut feed: ResMut<Feed>,
) {
    feed.changed.extend(changed.iter());
    for siblings in &reordered {
        feed.changed
            .extend(siblings.iter().copied().filter(|&e| !authored.contains(e)));
    }
}

/// Explicit notification after a synchronous editor command.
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
                if let Some(id) = feed.in_place {
                    let _ = w.ecs.unregister_system(id);
                }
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
            let id = w.ecs.register_system(collect_edits);
            let mut feed = w.ecs.resource_mut::<Feed>();
            feed.observers = ids;
            feed.in_place = Some(id);
        }
        if let Some(id) = w.ecs.resource::<Feed>().in_place {
            w.ecs
                .run_system(id)
                .map_err(|e| Error(format!("hierarchy changes: {e}")))?;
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
            let mut q = w
                .ecs
                .query_filtered::<Entity, Or<(With<Name>, With<PersistentId>, With<Pose>)>>();
            changed.extend(q.iter(&w.ecs));
        }
        let mut page = HierarchyPage {
            cursor,
            snapshot,
            rows: vec![],
            removed: vec![],
            deleted: vec![],
        };
        let mut slots = std::collections::HashMap::new();
        for e in changed {
            if let Some(row) = project(w, e, &mut slots) {
                page.rows.push(row);
            } else if !snapshot {
                page.removed.push(key(e));
            }
        }
        Ok(Some(page))
    }
}

fn renderer_view(w: &World, e: Entity) -> Result<Option<Value>> {
    use falx_runtime::scene::{
        MeshDescriptors, MeshRenderer,
        streaming::lod_cut::{
            InstanceMaterialOverrides, Lod, LodState, MeshBinding, rules::LodRuleTable,
        },
    };
    let Some(mr) = w.ecs.get::<MeshRenderer>(e) else {
        return Ok(None);
    };
    let table = w.ecs.resource::<MeshDescriptors>();
    let model = table
        .get(mr.handle())
        .ok_or_else(|| Error("retired Mesh descriptor".into()))?;
    let config = mr.project(table)?;
    let node = w.ecs.get::<LodState>(e);
    let binding = w.ecs.get::<MeshBinding>(e);
    let game = w
        .ecs
        .get::<InstanceMaterialOverrides>(e)
        .map_or(&[][..], |v| &v.0);
    let effective = w.ecs.get::<Lod>(e);
    let rule = effective.and_then(|p| w.ecs.get_resource::<LodRuleTable>()?.get(p.rule_index()));
    let authored = w.ecs.get::<falx_runtime::scene::LodSpec>(e);
    let mut tiers = Vec::with_capacity(model.levels.len());
    for i in 0..model.levels.len() {
        let draw = table.resolve(mr, i as u8, game)?;
        let ranges = draw
            .ranges
            .iter()
            .map(|r| {
                json!({
                    "slot":r.slot,"material":r.material,"source":format!("{:?}",r.source)
                })
            })
            .collect::<Vec<_>>();
        let threshold = rule
            .and_then(|r| r.threshold(i))
            .or_else(|| authored?.levels.get(i).map(|l| l.threshold))
            .or_else(|| model.lod.thresholds.get(i).copied());
        tiers.push(
            json!({"lod":i, "geometry":draw.geometry, "threshold":threshold,"ranges":ranges}),
        );
    }
    let actual = binding.and_then(MeshBinding::mesh_uid);
    let active = if node.is_none() {
        actual.map(|_| 0)
    } else {
        node.and_then(|n| n.active_lod())
    };
    Ok(Some(json!({
        "model":model,
        "component":falx_runtime::fileloader::ecs_asset::encode(&config)?,
        "tiers":tiers,
        "target_lod":node.map_or(Some(0),|n|n.target_lod()),
        "active_lod":active,
        "prefetch_lod":node.and_then(LodState::prefetch),
        "range":effective.map(Lod::max_range).filter(|v|v.is_finite() && *v != f32::MAX),
        "multiplier":effective.map(Lod::distance_scale),
        "bound_geometry":actual,
        "bound_materials":binding.map(MeshBinding::materials),
        "visible":binding.is_some_and(MeshBinding::is_visible)
    })))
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
    let row =
        project(w, e, &mut Default::default()).ok_or_else(|| Error("entity left World".into()))?;
    let owner = row
        .path
        .as_ref()
        .and_then(|path| path.split_last())
        .and_then(|(_, prefix)| {
            if prefix.is_empty() {
                Some(w.root_scene_uid())
            } else {
                w.resolve_instance_path(prefix)
                    .and_then(|host| w.ecs.get::<falx_runtime::scene::Level>(host))
                    .map(|level| level.scene)
            }
        });
    let components =
        if w.id != falx_runtime::gameplay::WORLD_PLAY && w.ecs.get::<PersistentId>(e).is_some() {
            Some(Record::capture(&w.ecs, e)?.components)
        } else {
            None
        };
    Ok(json!({
        "row":row,
        "source_map":owner,
        "components":components,
        "transform":w.ecs.get::<Pose>(e),
        "physics_wire":super::physics_debug::wire_key(w, e),
        "visible":w.ecs.get::<Visibility>(e).map(|v|v.0),
        "mesh_renderer":renderer_view(w,e)?
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hierarchy_play_projects_sibling_order_without_source_components() {
        let mut app = Application::default();
        let world = falx_runtime::gameplay::WORLD_PLAY;
        let mut w = World::new(world);
        let root = w.ecs.spawn(Name("root".into())).id();
        let a = w.ecs.spawn((Name("a".into()), Parent(root))).id();
        let b = w.ecs.spawn((Name("b".into()), Parent(root))).id();
        app.worlds.insert(world, w);
        let poll = |app: &mut Application, since| {
            app.dispatch(PollHierarchy {
                world,
                since,
                version: "play".into(),
                subscribe: true,
            })
            .unwrap()
            .unwrap()
        };
        let first = poll(&mut app, None);
        assert_eq!(
            first
                .rows
                .iter()
                .find(|r| r.entity == key(b))
                .unwrap()
                .order,
            1
        );
        let w = app.worlds.get_mut(&world).unwrap();
        w.ecs.entity_mut(root).insert_child(0, b);
        let delta = poll(&mut app, Some(first.cursor));
        assert_eq!(delta.rows.len(), 2);
        for (child, slot) in [(a, 1), (b, 0)] {
            let row = delta.rows.iter().find(|r| r.entity == key(child)).unwrap();
            assert_eq!(row.order, slot);
            assert_eq!(row.parent, Some(key(root)));
        }
    }

    #[test]
    fn attachment_edits_notify_only_the_receiver() {
        use falx_runtime::fileloader::uid::AssetUid;
        let mut app = Application::default();
        let world = falx_runtime::gameplay::WORLD_PLAY;
        let mut w = World::new(world);
        w.ecs.spawn(Name("other".into()));
        let receiver = w.ecs.spawn(Name("wall".into())).id();
        app.worlds.insert(world, w);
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
        let mut cursor = poll(&mut app, None).cursor;
        let mut check = |edit: fn(&mut falx_runtime::ecs::world::EntityWorldMut<'_>)| {
            edit(&mut app.worlds.get_mut(&world).unwrap().ecs.entity_mut(receiver));
            let page = poll(&mut app, Some(cursor.clone()));
            assert!(!page.snapshot);
            assert_eq!(page.rows.len(), 1);
            assert_eq!(page.rows[0].entity, key(receiver));
            cursor = page.cursor;
        };
        check(|e| {
            e.insert(Lightmap {
                texture: AssetUid::deterministic("test", "chart"),
                uv_transform: [1., 1., 0., 0.],
                scale: 1.,
                dual_state: false,
                baked_model: None,
            });
        });
        check(|e| {
            e.insert(PlanarReflection {
                plane: [0., 1., 0., 0.],
            });
        });
        check(|e| e.get_mut::<Lightmap>().unwrap().scale = 2.);
        check(|e| e.get_mut::<PlanarReflection>().unwrap().plane[3] = -0.5);
        check(|e| {
            e.remove::<Lightmap>();
        });
        check(|e| {
            e.remove::<PlanarReflection>();
        });
        assert!(poll(&mut app, Some(cursor)).rows.is_empty());
    }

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
        let w = app.worlds.get_mut(&world).unwrap();
        w.ecs.entity_mut(child).insert(Hierarchy {
            parent: None,
            order: 1,
        });
        let initial_order = poll(&mut app, Some(renamed.cursor));
        let w = app.worlds.get_mut(&world).unwrap();
        w.ecs.get_mut::<Name>(child).unwrap().0 = "in-place".into();
        w.ecs.get_mut::<Hierarchy>(child).unwrap().order = 17;
        let updated = poll(&mut app, Some(initial_order.cursor));
        assert_eq!(updated.rows.len(), 1);
        assert_eq!(updated.rows[0].name, "in-place");
        assert_eq!(updated.rows[0].order, 17);
        app.worlds.get_mut(&world).unwrap().ecs.despawn(child);
        let gone = poll(&mut app, Some(updated.cursor));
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
