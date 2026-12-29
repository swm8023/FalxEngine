//! Editor-to-World commands. Addresses follow a placement, not an ECS handle or a Cell.
//! The structural system consumes these before deciding what to unload.
use crate::{
    application::{Application, WorldCommand},
    ecs::{Resource, WorldInstanceId},
    fileloader::uid::AssetUid,
    foundation::{WorldId, collections::HashMap},
    scene::World,
};

/// The path uses World::instance_path order, including the entity as its last item.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct EditAddress {
    pub map: AssetUid,
    pub path: Vec<u32>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResidenceAction {
    /// Also advances the change number when an already detached object is edited.
    Detach,
    Delete,
    /// Cancel, undo to the clean baseline, or discard local changes.
    Restore,
    /// Issued only for the confirmed Cooked Map. None commits a deletion.
    Saved {
        cell: Option<AssetUid>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidenceEdit {
    pub world: WorldId,
    pub instance: WorldInstanceId,
    pub address: EditAddress,
    /// Monotonic editor change number. A save echoes the frozen number.
    pub change: u64,
    pub action: ResidenceAction,
}

#[derive(Default, Resource)]
struct EditInbox {
    // Only dirty addresses survive a structural commit. Never retain Record data.
    dirty: HashMap<EditAddress, (u64, bool)>,
    pending: Vec<ResidenceEdit>,
}

impl WorldCommand for ResidenceEdit {
    /// Acceptance means queued for structural commit. A late receipt is a no-op.
    type Reply = bool;

    fn apply(self, app: &mut Application) -> bool {
        let Some(world) = app.worlds.get_mut(&self.world) else {
            return false;
        };
        if self.world == crate::gameplay::WORLD_PLAY
            || self.instance != world.instance_id
            || self.address.map.is_nil()
            || self.address.path.is_empty()
            || self.address.path.contains(&0)
            || self.change == 0
            || (self.address.path.len() == 1 && world.root_scene_uid() != self.address.map)
        {
            return false;
        }
        let mut inbox = world.ecs.get_resource_or_init::<EditInbox>();
        let current = inbox.dirty.get(&self.address).copied();
        match self.action {
            ResidenceAction::Detach | ResidenceAction::Delete => {
                let next = (self.change, self.action == ResidenceAction::Delete);
                if current == Some(next) {
                    return true;
                }
                if current.is_some_and(|(n, _)| n >= self.change) {
                    return false;
                }
                inbox.dirty.insert(self.address.clone(), next);
            }
            ResidenceAction::Restore | ResidenceAction::Saved { .. } => {
                let Some((n, deleted)) = current else {
                    return false;
                };
                if n != self.change {
                    return false;
                }
                if let ResidenceAction::Saved { cell } = self.action
                    && (deleted != cell.is_none() || cell.is_some_and(|id| id.is_nil()))
                {
                    return false;
                }
                inbox.dirty.remove(&self.address);
            }
        }
        inbox.pending.push(self);
        true
    }
}

impl World {
    /// A return command consumes the pending token when queued. If structural
    /// validation rejects the return, the same change must remain retryable.
    pub(super) fn retry_residence_change(&mut self, edit: &ResidenceEdit, deleted: bool) {
        self.ecs
            .resource_mut::<EditInbox>()
            .dirty
            .entry(edit.address.clone())
            .or_insert((edit.change, deleted));
    }

    /// Drain exactly once per structural commit, before any Level or Cell evictions.
    /// Re-editing after a receipt but before the commit supersedes the queued return.
    pub fn take_residence_edits(&mut self) -> Vec<ResidenceEdit> {
        let Some(mut inbox) = self.ecs.get_resource_mut::<EditInbox>() else {
            return Vec::new();
        };
        if inbox.pending.is_empty() {
            return Vec::new();
        }
        let edits = std::mem::take(&mut inbox.pending);
        // The editor already applied component changes to the live Entity. Undoing a
        // creation removes that Entity, so a superseded undo must never run before
        // the later creation's detach. Keep the order across different addresses.
        let mut resumed = HashMap::new();
        for (index, edit) in edits.iter().enumerate() {
            match edit.action {
                ResidenceAction::Restore => {
                    resumed.entry(edit.address.clone()).or_insert(0);
                }
                ResidenceAction::Detach | ResidenceAction::Delete => {
                    if let Some(first) = resumed.get_mut(&edit.address) {
                        *first = index;
                    }
                }
                ResidenceAction::Saved { .. } => {}
            }
        }
        edits
            .into_iter()
            .enumerate()
            .filter_map(|(index, edit)| {
                if resumed
                    .get(&edit.address)
                    .is_some_and(|&first| index < first)
                {
                    return None;
                }
                if matches!(
                    edit.action,
                    ResidenceAction::Saved { .. } | ResidenceAction::Restore
                ) && inbox.dirty.contains_key(&edit.address)
                {
                    return None;
                }
                Some(edit)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_receipts_follow_world_placement_and_change() {
        let id = WorldId(8);
        let map = AssetUid::generate(8, 1);
        let mut app = Application::default();
        let mut world = World::new(id);
        world.set_root_scene_uid(map);
        let instance = world.instance_id;
        app.worlds.insert(id, world);
        let cmd = |parent, change, action| ResidenceEdit {
            world: id,
            instance,
            address: EditAddress {
                map,
                path: vec![parent, 7],
            },
            change,
            action,
        };
        use ResidenceAction::*;
        let saved = Saved {
            cell: Some(AssetUid::generate(8, 2)),
        };
        let drain = |app: &mut Application| app.worlds.get_mut(&id).unwrap().take_residence_edits();
        assert!(app.dispatch(cmd(1, 1, Detach)));
        assert!(app.dispatch(cmd(1, 1, Detach)));
        assert!(app.dispatch(cmd(2, 1, Delete)));
        assert_eq!(drain(&mut app), [cmd(1, 1, Detach), cmd(2, 1, Delete)]);
        assert!(app.dispatch(cmd(1, 2, Detach)));
        assert!(!app.dispatch(cmd(1, 1, saved)));
        assert!(!app.dispatch(cmd(2, 1, saved)));
        assert!(app.dispatch(cmd(2, 1, Saved { cell: None })));
        assert!(app.dispatch(cmd(1, 2, saved)));
        assert!(app.dispatch(cmd(1, 3, Detach)));
        assert_eq!(
            drain(&mut app),
            [
                cmd(1, 2, Detach),
                cmd(2, 1, Saved { cell: None }),
                cmd(1, 3, Detach)
            ]
        );
        assert!(app.dispatch(cmd(1, 3, Restore)));
        assert!(!app.dispatch(cmd(1, 3, saved)));
        assert_eq!(drain(&mut app), [cmd(1, 3, Restore)]);
        assert!(drain(&mut app).is_empty());
        assert!(app.dispatch(cmd(1, 4, Detach)));
        assert!(app.dispatch(cmd(1, 4, saved)));
        assert_eq!(drain(&mut app), [cmd(1, 4, Detach), cmd(1, 4, saved)]);
        app.worlds.insert(id, World::new(id));
        assert!(!app.dispatch(cmd(1, 4, Detach)));
        assert!(!app.worlds[&id].ecs.contains_resource::<EditInbox>());
    }
}
